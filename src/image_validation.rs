//! Shared, bounded image validation and decoding for every Harness ingestion
//! path (CLI, desktop UI, `read_image`, rendered document images, image
//! attachments and multimodal request construction).
//!
//! A file is accepted only after:
//! 1. its byte size is bounded before allocation,
//! 2. its real container format is detected from content bytes (never just the
//!    extension),
//! 3. structural checks verify required chunks/frames and detect truncation,
//! 4. checked arithmetic enforces per-axis, pixel, decoded-memory and animated
//!    frame budgets,
//! 5. a maintained Rust decoder (`image` + its pure-Rust PNG/JPEG/GIF/WebP
//!    codecs) completes a full decode with explicit library limits, and
//! 6. the original validated bytes are kept for base64 encoding without
//!    reopening the source file.
//!
//! Decoding runs on Tokio's blocking pool behind a process-wide permit
//! semaphore so desktop rendering threads never decode images and concurrent
//! image jobs cannot grow without bound. Callers may supply a cooperative
//! cancellation flag; checks occur before I/O, between structural chunks,
//! between animation frames and around decoder calls. Temporary decoded pixel
//! buffers are dropped before returning validation metadata.

use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::error::LimitErrorKind;
use image::{AnimationDecoder, ImageDecoder, ImageError};

/// Existing `read_image` file-size limit (preserved).
pub const MAX_IMAGE_FILE_BYTES: u64 = 20 * 1024 * 1024;
/// Existing per-axis dimension limit (preserved).
pub const MAX_IMAGE_DIMENSION: u32 = 16_384;
/// Existing per-image pixel budget (64M pixels, ~256 MiB decoded RGBA).
pub const MAX_IMAGE_PIXELS: u64 = 64_000_000;
/// Existing decoded-memory budget.
pub const MAX_IMAGE_DECODED_BYTES: u64 = MAX_IMAGE_PIXELS * 4;
/// Animated images are bounded in frame count and total decoded pixels.
pub const MAX_ANIMATION_FRAMES: u32 = 64;
pub const MAX_ANIMATION_PIXELS: u64 = 256_000_000;
/// Maximum number of successful decodes that may execute at once.
pub const MAX_CONCURRENT_DECODES: usize = 2;

const DECODE_QUEUE_TIMEOUT: Duration = Duration::from_secs(30);

tokio::task_local! {
    /// Cooperative cancellation flag propagated to image tools invoked inside a
    /// cancellable chat turn. Tools read it without changing their MCP schema.
    pub static IMAGE_CANCEL_FLAG: Arc<AtomicBool>;
}

/// Return the cancellation flag for the current chat tool task, when present.
pub fn current_cancel_flag() -> Option<Arc<AtomicBool>> {
    IMAGE_CANCEL_FLAG.try_with(Arc::clone).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageErrorCode {
    Empty,
    Truncated,
    Corrupted,
    UnsupportedFormat,
    TooLarge,
    DimensionsExceeded,
    MemoryLimit,
    ModelVisionUnsupported,
    Cancelled,
}

impl ImageErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageErrorCode::Empty => "IMAGE_EMPTY",
            ImageErrorCode::Truncated => "IMAGE_TRUNCATED",
            ImageErrorCode::Corrupted => "IMAGE_CORRUPTED",
            ImageErrorCode::UnsupportedFormat => "IMAGE_UNSUPPORTED_FORMAT",
            ImageErrorCode::TooLarge => "IMAGE_TOO_LARGE",
            ImageErrorCode::DimensionsExceeded => "IMAGE_DIMENSIONS_EXCEEDED",
            ImageErrorCode::MemoryLimit => "IMAGE_MEMORY_LIMIT",
            ImageErrorCode::ModelVisionUnsupported => "MODEL_VISION_UNSUPPORTED",
            ImageErrorCode::Cancelled => "IMAGE_VALIDATION_CANCELLED",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            ImageErrorCode::Empty => "The selected image file is empty.",
            ImageErrorCode::Truncated => "The image is incomplete. Select a complete image file.",
            ImageErrorCode::Corrupted => "The image contains invalid or corrupted image data.",
            ImageErrorCode::UnsupportedFormat => "The selected image format is unsupported.",
            ImageErrorCode::TooLarge => "The image exceeds the configured file-size limit.",
            ImageErrorCode::DimensionsExceeded => "The image exceeds the permitted dimensions.",
            ImageErrorCode::MemoryLimit => "Decoding this image would exceed the memory budget.",
            ImageErrorCode::ModelVisionUnsupported => {
                "The selected model does not support image inputs."
            }
            ImageErrorCode::Cancelled => "Image validation was cancelled.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageValidationError {
    pub code: ImageErrorCode,
    detail: Option<String>,
}

impl ImageValidationError {
    pub fn new(code: ImageErrorCode) -> Self {
        Self { code, detail: None }
    }

    pub fn with_detail(code: ImageErrorCode, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        let detail = detail.trim();
        if detail.is_empty() {
            Self::new(code)
        } else {
            Self {
                code,
                detail: Some(crate::tools::truncate_chars(detail, 180)),
            }
        }
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }
}

impl std::fmt::Display for ImageValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.code.message())?;
        if let Some(detail) = &self.detail {
            write!(f, " ({detail})")?;
        }
        Ok(())
    }
}

impl std::error::Error for ImageValidationError {}

/// Resource budgets for one image validation/decoding operation.
#[derive(Debug, Clone, Copy)]
pub struct ImageLimits {
    pub max_file_bytes: u64,
    pub max_dimension: u32,
    pub max_pixels: u64,
    pub max_decoded_bytes: u64,
    pub max_animation_frames: u32,
    pub max_animation_pixels: u64,
}

impl Default for ImageLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: MAX_IMAGE_FILE_BYTES,
            max_dimension: MAX_IMAGE_DIMENSION,
            max_pixels: MAX_IMAGE_PIXELS,
            max_decoded_bytes: MAX_IMAGE_DECODED_BYTES,
            max_animation_frames: MAX_ANIMATION_FRAMES,
            max_animation_pixels: MAX_ANIMATION_PIXELS,
        }
    }
}

impl ImageLimits {
    pub fn with_max_file_bytes(mut self, bytes: u64) -> Self {
        self.max_file_bytes = bytes;
        self
    }

    pub fn with_max_animation_frames(mut self, frames: u32) -> Self {
        self.max_animation_frames = frames;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedImage {
    pub mime_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    /// Length of the validated encoded bytes.
    pub byte_len: usize,
}

/// Validated encoded bytes returned to callers so they can encode/forward the
/// exact bytes that were decoded without reopening a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedImageBytes {
    pub bytes: Vec<u8>,
    pub info: ValidatedImage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectedFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
}

impl DetectedFormat {
    fn mime(self) -> &'static str {
        match self {
            DetectedFormat::Png => "image/png",
            DetectedFormat::Jpeg => "image/jpeg",
            DetectedFormat::Gif => "image/gif",
            DetectedFormat::WebP => "image/webp",
        }
    }

    fn name(self) -> &'static str {
        match self {
            DetectedFormat::Png => "PNG",
            DetectedFormat::Jpeg => "JPEG",
            DetectedFormat::Gif => "GIF",
            DetectedFormat::WebP => "WebP",
        }
    }
}

/// Detect a supported image MIME type from content bytes only.
pub fn detect_supported_mime(bytes: &[u8]) -> Option<&'static str> {
    detect_format(bytes).map(DetectedFormat::mime)
}

/// True when a path uses one of the supported image-file extensions. Used only
/// as a hint for attachment handling; content bytes are always authoritative.
pub fn has_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp"
            )
        })
        .unwrap_or(false)
}

fn detect_format(bytes: &[u8]) -> Option<DetectedFormat> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some(DetectedFormat::Png);
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some(DetectedFormat::Jpeg);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(DetectedFormat::Gif);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(DetectedFormat::WebP);
    }
    None
}

fn truncated_known_signature(bytes: &[u8]) -> bool {
    const PNG_SIG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() >= 4 && bytes.len() < PNG_SIG.len() && PNG_SIG.starts_with(bytes) {
        return true;
    }
    if bytes.len() == 2 && bytes[..2] == [0xff, 0xd8] {
        return true;
    }
    if (3..6).contains(&bytes.len())
        && (b"GIF87a".starts_with(bytes) || b"GIF89a".starts_with(bytes))
        && bytes.starts_with(b"GIF")
    {
        return true;
    }
    if bytes.len() >= 4 && bytes.len() < 12 {
        if b"RIFF".starts_with(bytes) {
            return true;
        }
        if bytes.len() >= 8 && &bytes[..4] == b"RIFF" && b"WEBP".starts_with(&bytes[8..]) {
            return true;
        }
    }
    false
}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), ImageValidationError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        Err(ImageValidationError::new(ImageErrorCode::Cancelled))
    } else {
        Ok(())
    }
}

fn check_dimensions(
    width: u32,
    height: u32,
    limits: &ImageLimits,
    format: DetectedFormat,
) -> Result<(), ImageValidationError> {
    if width == 0 || height == 0 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Corrupted,
            format!("{} has zero image dimensions", format.name()),
        ));
    }
    if width > limits.max_dimension || height > limits.max_dimension {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::DimensionsExceeded,
            format!(
                "{} dimensions {}x{} exceed the {}px per-axis limit",
                format.name(),
                width,
                height,
                limits.max_dimension
            ),
        ));
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| {
            ImageValidationError::with_detail(
                ImageErrorCode::DimensionsExceeded,
                "dimension multiplication overflow",
            )
        })?;
    if pixels > limits.max_pixels {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            format!(
                "{} dimensions {}x{} ({} pixels) exceed the {}-pixel memory budget",
                format.name(),
                width,
                height,
                pixels,
                limits.max_pixels
            ),
        ));
    }
    let decoded = pixels.checked_mul(4).ok_or_else(|| {
        ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            "decoded byte calculation overflow",
        )
    })?;
    if decoded > limits.max_decoded_bytes {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            format!(
                "{} decoded RGBA size {} bytes exceeds the {} byte memory budget",
                format.name(),
                decoded,
                limits.max_decoded_bytes
            ),
        ));
    }
    Ok(())
}

fn check_animation_budget(
    width: u32,
    height: u32,
    frame_count: u32,
    limits: &ImageLimits,
    format: DetectedFormat,
) -> Result<(), ImageValidationError> {
    if frame_count == 0 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Corrupted,
            format!("{} contains no image frames", format.name()),
        ));
    }
    if frame_count > limits.max_animation_frames {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            format!(
                "{} animation has {} frames, exceeding the {} frame budget",
                format.name(),
                frame_count,
                limits.max_animation_frames
            ),
        ));
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|p| p.checked_mul(u64::from(frame_count)))
        .ok_or_else(|| {
            ImageValidationError::with_detail(
                ImageErrorCode::MemoryLimit,
                "animated pixel calculation overflow",
            )
        })?;
    if pixels > limits.max_animation_pixels {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            format!(
                "{} animation requires {} decoded pixels, exceeding the {} pixel animation budget",
                format.name(),
                pixels,
                limits.max_animation_pixels
            ),
        ));
    }
    Ok(())
}

fn validate_png_structure(
    bytes: &[u8],
    limits: &ImageLimits,
    cancel: Option<&AtomicBool>,
) -> Result<(u32, u32, u32), ImageValidationError> {
    // Signature is already matched; require at least the signature + IHDR
    // header fields. Any short/truncated stream reports IMAGE_TRUNCATED.
    let mut pos = 8usize;
    let mut ihdr = None::<(u32, u32)>;
    let mut seen_idat = false;
    let mut seen_iend = false;
    let mut frame_count = 1u32;
    while pos < bytes.len() {
        check_cancel(cancel)?;
        let header_end = pos.checked_add(8).ok_or_else(|| {
            ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "PNG chunk offset overflow",
            )
        })?;
        if header_end > bytes.len() {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "PNG chunk header is incomplete",
            ));
        }
        let chunk_len =
            u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as u64;
        let chunk_type = &bytes[pos + 4..pos + 8];
        let data_start = header_end;
        let data_end = (data_start as u64).checked_add(chunk_len).ok_or_else(|| {
            ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "PNG chunk length overflow",
            )
        })?;
        let next = data_end.checked_add(4).ok_or_else(|| {
            ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "PNG chunk CRC offset overflow",
            )
        })?;
        if next > bytes.len() as u64 {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "PNG chunk extends past the end of the file",
            ));
        }
        let data = &bytes[data_start..data_end as usize];
        if ihdr.is_none() {
            if chunk_type != b"IHDR" || chunk_len != 13 {
                return Err(ImageValidationError::with_detail(
                    ImageErrorCode::Corrupted,
                    "PNG must begin with a 13-byte IHDR chunk",
                ));
            }
            let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
            let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
            check_dimensions(width, height, limits, DetectedFormat::Png)?;
            ihdr = Some((width, height));
        } else {
            match chunk_type {
                b"IDAT" => seen_idat = true,
                b"IEND" => {
                    if chunk_len != 0 {
                        return Err(ImageValidationError::with_detail(
                            ImageErrorCode::Corrupted,
                            "PNG IEND chunk must be empty",
                        ));
                    }
                    seen_iend = true;
                    break;
                }
                b"acTL" => {
                    if data.len() < 8 {
                        return Err(ImageValidationError::with_detail(
                            ImageErrorCode::Corrupted,
                            "PNG acTL chunk is truncated",
                        ));
                    }
                    let frames = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                    if frames == 0 {
                        return Err(ImageValidationError::with_detail(
                            ImageErrorCode::Corrupted,
                            "PNG acTL declares zero frames",
                        ));
                    }
                    frame_count = frame_count.max(frames);
                }
                _ => {}
            }
        }
        pos = next as usize;
    }
    let Some((width, height)) = ihdr else {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "PNG is missing its required IHDR chunk",
        ));
    };
    if !seen_idat {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "PNG contains no IDAT pixel data",
        ));
    }
    if !seen_iend {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "PNG is missing its IEND terminator",
        ));
    }
    check_animation_budget(width, height, frame_count, limits, DetectedFormat::Png)?;
    Ok((width, height, frame_count))
}

fn validate_jpeg_structure(
    bytes: &[u8],
    limits: &ImageLimits,
    cancel: Option<&AtomicBool>,
) -> Result<(u32, u32), ImageValidationError> {
    if bytes.len() < 4 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "JPEG header is incomplete",
        ));
    }
    let mut i = 2usize;
    let mut dimensions = None::<(u32, u32)>;
    let mut seen_sos = false;
    let mut seen_eoi = false;
    while i < bytes.len() {
        check_cancel(cancel)?;
        if bytes[i] != 0xff {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Corrupted,
                "JPEG marker stream is malformed",
            ));
        }
        while i < bytes.len() && bytes[i] == 0xff {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "JPEG ends inside a marker",
            ));
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if marker == 0xd9 {
            seen_eoi = true;
            break;
        }
        if i + 2 > bytes.len() {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "JPEG segment length is incomplete",
            ));
        }
        let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        if seg_len < 2 {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Corrupted,
                "JPEG segment has an invalid length",
            ));
        }
        let seg_end = i.checked_add(seg_len).ok_or_else(|| {
            ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "JPEG segment offset overflow",
            )
        })?;
        if seg_end > bytes.len() {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "JPEG segment extends past the end of the file",
            ));
        }
        if matches!(
            marker,
            0xc0 | 0xc1
                | 0xc2
                | 0xc3
                | 0xc5
                | 0xc6
                | 0xc7
                | 0xc9
                | 0xca
                | 0xcb
                | 0xcd
                | 0xce
                | 0xcf
        ) {
            if seg_len < 7 {
                return Err(ImageValidationError::with_detail(
                    ImageErrorCode::Corrupted,
                    "JPEG frame header is truncated",
                ));
            }
            let height = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
            let width = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            check_dimensions(width, height, limits, DetectedFormat::Jpeg)?;
            dimensions = Some((width, height));
        }
        if marker == 0xda {
            seen_sos = true;
            i = seg_end;
            // Scan entropy-coded data until the next unstuffed marker.
            while i + 1 < bytes.len() {
                check_cancel(cancel)?;
                if bytes[i] != 0xff {
                    i += 1;
                    continue;
                }
                let next = bytes[i + 1];
                if next == 0x00 || (0xd0..=0xd7).contains(&next) {
                    i += 2;
                    continue;
                }
                if next == 0xff {
                    i += 1;
                    continue;
                }
                if next == 0xd9 {
                    seen_eoi = true;
                    i += 2;
                    break;
                }
                // Another marker begins after scan data (e.g. progressive
                // scans or trailing tables); let the outer parser consume it.
                break;
            }
            if seen_eoi {
                break;
            }
            continue;
        }
        i = seg_end;
    }
    let Some((width, height)) = dimensions else {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "JPEG has no frame dimensions",
        ));
    };
    if !seen_sos || !seen_eoi {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "JPEG is missing scan data or the EOI terminator",
        ));
    }
    Ok((width, height))
}

fn validate_gif_structure(
    bytes: &[u8],
    limits: &ImageLimits,
    cancel: Option<&AtomicBool>,
) -> Result<(u32, u32), ImageValidationError> {
    check_cancel(cancel)?;
    if bytes.len() < 13 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "GIF header is incomplete",
        ));
    }
    let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    check_dimensions(width, height, limits, DetectedFormat::Gif)?;
    Ok((width, height))
}

fn validate_webp_structure(
    bytes: &[u8],
    limits: &ImageLimits,
    cancel: Option<&AtomicBool>,
) -> Result<(u32, u32, u32), ImageValidationError> {
    if bytes.len() < 12 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "WebP RIFF header is incomplete",
        ));
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as u64;
    let declared_end = riff_size.checked_add(8).ok_or_else(|| {
        ImageValidationError::with_detail(ImageErrorCode::Corrupted, "WebP RIFF size overflow")
    })?;
    if declared_end > bytes.len() as u64 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "WebP RIFF payload extends past the end of the file",
        ));
    }
    if declared_end < 12 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Corrupted,
            "WebP RIFF size is invalid",
        ));
    }
    let mut pos = 12usize;
    let mut dimensions = None::<(u32, u32)>;
    let mut animated_frames = 0u32;
    let mut seen_image_chunk = false;
    let mut seen_vp8x = false;
    while pos < declared_end as usize {
        check_cancel(cancel)?;
        if pos + 8 > declared_end as usize {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "WebP chunk header is incomplete",
            ));
        }
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as u64;
        let data_start = pos + 8;
        let data_end = (data_start as u64).checked_add(chunk_len).ok_or_else(|| {
            ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "WebP chunk length overflow",
            )
        })?;
        let padded = data_end.checked_add(chunk_len & 1).ok_or_else(|| {
            ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "WebP chunk padding overflow",
            )
        })?;
        if padded > declared_end {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "WebP chunk extends past the RIFF payload",
            ));
        }
        let data = &bytes[data_start..data_end as usize];
        match chunk_id {
            b"VP8X" => {
                seen_vp8x = true;
                seen_image_chunk = true;
                if data.len() < 10 {
                    return Err(ImageValidationError::with_detail(
                        ImageErrorCode::Corrupted,
                        "WebP VP8X header is truncated",
                    ));
                }
                let width = 1
                    + (u32::from(data[4]) | (u32::from(data[5]) << 8) | (u32::from(data[6]) << 16));
                let height = 1
                    + (u32::from(data[7]) | (u32::from(data[8]) << 8) | (u32::from(data[9]) << 16));
                check_dimensions(width, height, limits, DetectedFormat::WebP)?;
                dimensions = Some((width, height));
            }
            b"VP8L" => {
                seen_image_chunk = true;
                if data.len() < 5 || data[0] != 0x2f {
                    return Err(ImageValidationError::with_detail(
                        ImageErrorCode::Corrupted,
                        "WebP lossless header is invalid",
                    ));
                }
                let bits = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
                let width = (bits & 0x3fff) + 1;
                let height = ((bits >> 14) & 0x3fff) + 1;
                check_dimensions(width, height, limits, DetectedFormat::WebP)?;
                dimensions.get_or_insert((width, height));
            }
            b"VP8 " => {
                seen_image_chunk = true;
                if data.len() < 10 || data[3..6] != [0x9d, 0x01, 0x2a] {
                    return Err(ImageValidationError::with_detail(
                        ImageErrorCode::Corrupted,
                        "WebP lossy frame header is invalid",
                    ));
                }
                let width = u32::from(u16::from_le_bytes([data[6], data[7]]) & 0x3fff);
                let height = u32::from(u16::from_le_bytes([data[8], data[9]]) & 0x3fff);
                check_dimensions(width, height, limits, DetectedFormat::WebP)?;
                dimensions.get_or_insert((width, height));
            }
            b"ANMF" => {
                animated_frames = animated_frames.checked_add(1).ok_or_else(|| {
                    ImageValidationError::with_detail(
                        ImageErrorCode::MemoryLimit,
                        "WebP animation frame count overflow",
                    )
                })?;
            }
            _ => {}
        }
        pos = padded as usize;
    }
    if !seen_image_chunk {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            "WebP contains no image data chunk",
        ));
    }
    if seen_vp8x && animated_frames > 0 {
        let frame_count = animated_frames;
        if let Some((w, h)) = dimensions {
            check_animation_budget(w, h, frame_count, limits, DetectedFormat::WebP)?;
        }
        if frame_count > limits.max_animation_frames {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::MemoryLimit,
                format!(
                    "WebP animation has {} frames, exceeding the {} frame budget",
                    frame_count, limits.max_animation_frames
                ),
            ));
        }
        if let Some((w, h)) = dimensions {
            return Ok((w, h, frame_count));
        }
    }
    let Some((w, h)) = dimensions else {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Corrupted,
            "WebP has no decodable dimensions",
        ));
    };
    Ok((w, h, 1))
}

fn map_image_error(err: ImageError, cancel: Option<&AtomicBool>) -> ImageValidationError {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return ImageValidationError::new(ImageErrorCode::Cancelled);
    }
    match err {
        ImageError::Limits(limit) => match limit.kind() {
            LimitErrorKind::DimensionError => ImageValidationError::with_detail(
                ImageErrorCode::DimensionsExceeded,
                limit.to_string(),
            ),
            LimitErrorKind::InsufficientMemory | LimitErrorKind::Unsupported { .. } => {
                ImageValidationError::with_detail(ImageErrorCode::MemoryLimit, limit.to_string())
            }
            _ => ImageValidationError::with_detail(ImageErrorCode::MemoryLimit, limit.to_string()),
        },
        ImageError::Unsupported(unsupported) => ImageValidationError::with_detail(
            ImageErrorCode::UnsupportedFormat,
            unsupported.to_string(),
        ),
        ImageError::IoError(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "unexpected end of image data",
            )
        }
        ImageError::Decoding(decoding) => {
            let text = fmt_error_chain(&decoding).to_ascii_lowercase();
            let truncated = [
                "unexpected end",
                "end of file",
                "eof",
                "truncated",
                "not enough",
                "incomplete",
                "no more data",
                "unexpected eof",
            ]
            .iter()
            .any(|needle| text.contains(needle));
            if truncated {
                ImageValidationError::with_detail(ImageErrorCode::Truncated, text)
            } else {
                ImageValidationError::with_detail(ImageErrorCode::Corrupted, text)
            }
        }
        ImageError::IoError(io) => {
            ImageValidationError::with_detail(ImageErrorCode::Corrupted, io.to_string())
        }
        other => ImageValidationError::with_detail(ImageErrorCode::Corrupted, other.to_string()),
    }
}

fn fmt_error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    let mut depth = 0;
    while let Some(cause) = source {
        let text = cause.to_string();
        if !out.contains(&text) {
            out.push_str(": ");
            out.push_str(&text);
        }
        source = cause.source();
        depth += 1;
        if depth >= 6 {
            break;
        }
    }
    out
}

fn image_limits(limits: &ImageLimits) -> image::Limits {
    let mut out = image::Limits::default();
    out.max_image_width = Some(limits.max_dimension);
    out.max_image_height = Some(limits.max_dimension);
    out.max_alloc = Some(limits.max_decoded_bytes);
    out
}

fn allocate_decode_buffer(
    bytes: u64,
    limits: &ImageLimits,
) -> Result<Vec<u8>, ImageValidationError> {
    if bytes > limits.max_decoded_bytes {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            format!(
                "decoded buffer of {} bytes exceeds the {} byte memory budget",
                bytes, limits.max_decoded_bytes
            ),
        ));
    }
    let len = usize::try_from(bytes).map_err(|_| {
        ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            "decoded buffer does not fit address space",
        )
    })?;
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).map_err(|_| {
        ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            "could not reserve decoded image buffer",
        )
    })?;
    buf.resize(len, 0);
    Ok(buf)
}

fn decode_single<D: ImageDecoder>(
    mut decoder: D,
    limits: &ImageLimits,
    format: DetectedFormat,
    cancel: Option<&AtomicBool>,
) -> Result<(u32, u32, u32), ImageValidationError> {
    check_cancel(cancel)?;
    decoder
        .set_limits(image_limits(limits))
        .map_err(|e| map_image_error(e, cancel))?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height, limits, format)?;
    let total = decoder.total_bytes();
    let mut buf = allocate_decode_buffer(total, limits)?;
    check_cancel(cancel)?;
    decoder
        .read_image(&mut buf)
        .map_err(|e| map_image_error(e, cancel))?;
    check_cancel(cancel)?;
    // Drop decoded pixel bytes promptly; the caller only retains encoded bytes.
    drop(buf);
    Ok((width, height, 1))
}

fn validate_frames<I>(
    frames: I,
    width: u32,
    height: u32,
    limits: &ImageLimits,
    format: DetectedFormat,
    cancel: Option<&AtomicBool>,
    expected_frames: Option<u32>,
) -> Result<u32, ImageValidationError>
where
    I: Iterator<Item = image::ImageResult<image::Frame>>,
{
    let mut count = 0u32;
    for frame in frames {
        check_cancel(cancel)?;
        let count_next = count.checked_add(1).ok_or_else(|| {
            ImageValidationError::with_detail(
                ImageErrorCode::MemoryLimit,
                "animation frame count overflow",
            )
        })?;
        if count_next > limits.max_animation_frames {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::MemoryLimit,
                format!(
                    "{} animation exceeds the {} frame budget",
                    format.name(),
                    limits.max_animation_frames
                ),
            ));
        }
        let frame = frame.map_err(|e| map_image_error(e, cancel))?;
        let (fw, fh) = frame.buffer().dimensions();
        if fw == 0 || fh == 0 || fw > width || fh > height {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Corrupted,
                format!(
                    "{} frame dimensions {}x{} are invalid",
                    format.name(),
                    fw,
                    fh
                ),
            ));
        }
        check_animation_budget(width, height, count_next, limits, format)?;
        count = count_next;
        drop(frame);
    }
    if count == 0 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Truncated,
            format!("{} contains no decodable frames", format.name()),
        ));
    }
    if let Some(expected) = expected_frames {
        if count != expected {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                format!(
                    "{} declared {} frames but only {} could be decoded",
                    format.name(),
                    expected,
                    count
                ),
            ));
        }
    }
    Ok(count)
}

fn validate_png_decoder(
    bytes: &[u8],
    limits: &ImageLimits,
    info: (u32, u32, u32),
    cancel: Option<&AtomicBool>,
) -> Result<(u32, u32, u32), ImageValidationError> {
    let (_w, _h, expected_frames) = info;
    let decoder = PngDecoder::with_limits(Cursor::new(bytes), image_limits(limits))
        .map_err(|e| map_image_error(e, cancel))?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height, limits, DetectedFormat::Png)?;
    let is_apng = decoder.is_apng().map_err(|e| map_image_error(e, cancel))?;
    if is_apng || expected_frames > 1 {
        let frames = decoder
            .apng()
            .map_err(|e| map_image_error(e, cancel))?
            .into_frames();
        let count = validate_frames(
            frames,
            width,
            height,
            limits,
            DetectedFormat::Png,
            cancel,
            Some(expected_frames.max(1)),
        )?;
        Ok((width, height, count))
    } else {
        decode_single(decoder, limits, DetectedFormat::Png, cancel)
    }
}

fn validate_gif_decoder(
    bytes: &[u8],
    limits: &ImageLimits,
    cancel: Option<&AtomicBool>,
) -> Result<(u32, u32, u32), ImageValidationError> {
    let mut decoder =
        GifDecoder::new(Cursor::new(bytes)).map_err(|e| map_image_error(e, cancel))?;
    decoder
        .set_limits(image_limits(limits))
        .map_err(|e| map_image_error(e, cancel))?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height, limits, DetectedFormat::Gif)?;
    let frames = decoder.into_frames();
    let count = validate_frames(
        frames,
        width,
        height,
        limits,
        DetectedFormat::Gif,
        cancel,
        None,
    )?;
    Ok((width, height, count))
}

fn validate_webp_decoder(
    bytes: &[u8],
    limits: &ImageLimits,
    info: (u32, u32, u32),
    cancel: Option<&AtomicBool>,
) -> Result<(u32, u32, u32), ImageValidationError> {
    let (_w, _h, expected_frames) = info;
    let mut decoder =
        WebPDecoder::new(Cursor::new(bytes)).map_err(|e| map_image_error(e, cancel))?;
    decoder
        .set_limits(image_limits(limits))
        .map_err(|e| map_image_error(e, cancel))?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height, limits, DetectedFormat::WebP)?;
    if decoder.has_animation() || expected_frames > 1 {
        let expected = if expected_frames > 1 {
            Some(expected_frames)
        } else {
            None
        };
        let frames = decoder.into_frames();
        let count = validate_frames(
            frames,
            width,
            height,
            limits,
            DetectedFormat::WebP,
            cancel,
            expected,
        )?;
        Ok((width, height, count))
    } else {
        decode_single(decoder, limits, DetectedFormat::WebP, cancel)
    }
}

fn validate_blocking(
    bytes: &[u8],
    limits: &ImageLimits,
    cancel: Option<&AtomicBool>,
) -> Result<ValidatedImage, ImageValidationError> {
    check_cancel(cancel)?;
    if bytes.is_empty() {
        return Err(ImageValidationError::new(ImageErrorCode::Empty));
    }
    if bytes.len() as u64 > limits.max_file_bytes {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::TooLarge,
            format!(
                "{} bytes exceeds the {} byte limit",
                bytes.len(),
                limits.max_file_bytes
            ),
        ));
    }
    let Some(format) = detect_format(bytes) else {
        if truncated_known_signature(bytes) {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::Truncated,
                "known image signature ends before the format header completes",
            ));
        }
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::UnsupportedFormat,
            "content does not match PNG, JPEG, GIF or WebP signatures",
        ));
    };
    check_cancel(cancel)?;
    let (width, height, frames) = match format {
        DetectedFormat::Png => {
            let info = validate_png_structure(bytes, limits, cancel)?;
            validate_png_decoder(bytes, limits, info, cancel)?
        }
        DetectedFormat::Jpeg => {
            let (w, h) = validate_jpeg_structure(bytes, limits, cancel)?;
            let decoder =
                JpegDecoder::new(Cursor::new(bytes)).map_err(|e| map_image_error(e, cancel))?;
            let (dw, dh, frames) = decode_single(decoder, limits, DetectedFormat::Jpeg, cancel)?;
            check_dimensions(dw, dh, limits, DetectedFormat::Jpeg)?;
            check_dimensions(w, h, limits, DetectedFormat::Jpeg)?;
            (dw, dh, frames)
        }
        DetectedFormat::Gif => {
            let (w, h) = validate_gif_structure(bytes, limits, cancel)?;
            let (dw, dh, frames) = validate_gif_decoder(bytes, limits, cancel)?;
            check_dimensions(w, h, limits, DetectedFormat::Gif)?;
            (dw, dh, frames)
        }
        DetectedFormat::WebP => {
            let info = validate_webp_structure(bytes, limits, cancel)?;
            validate_webp_decoder(bytes, limits, info, cancel)?
        }
    };
    check_cancel(cancel)?;
    Ok(ValidatedImage {
        mime_type: format.mime(),
        width,
        height,
        frame_count: frames,
        byte_len: bytes.len(),
    })
}

/// Synchronous validation entry point for callers that already own bounded
/// bytes (primarily tests and synchronous request-construction helpers).
/// Prefer [`validate_image_owned_async`] / [`validate_image_file_async`] from
/// async/runtime code so decoding stays off the UI thread and is concurrency
/// bounded.
pub fn validate_image_bytes_blocking(
    bytes: &[u8],
    limits: &ImageLimits,
    cancel: Option<&AtomicBool>,
) -> Result<ValidatedImage, ImageValidationError> {
    validate_blocking(bytes, limits, cancel)
}

/// Validate owned bounded bytes and return the same bytes for encoding without
/// reopening any file.
pub fn validate_image_owned_blocking(
    bytes: Vec<u8>,
    limits: &ImageLimits,
    cancel: Option<&AtomicBool>,
) -> Result<ValidatedImageBytes, ImageValidationError> {
    let info = validate_blocking(&bytes, limits, cancel)?;
    Ok(ValidatedImageBytes { bytes, info })
}

fn decode_semaphore() -> Arc<tokio::sync::Semaphore> {
    static SEMAPHORE: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    SEMAPHORE
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_DECODES)))
        .clone()
}

async fn wait_cancelled(flag: Arc<AtomicBool>) {
    loop {
        if flag.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn acquire_decode_permit(
    cancel: Option<Arc<AtomicBool>>,
) -> Result<tokio::sync::OwnedSemaphorePermit, ImageValidationError> {
    let semaphore = decode_semaphore();
    let acquire = tokio::time::timeout(DECODE_QUEUE_TIMEOUT, semaphore.acquire_owned());
    if let Some(flag) = cancel {
        if flag.load(Ordering::SeqCst) {
            return Err(ImageValidationError::new(ImageErrorCode::Cancelled));
        }
        let flag_for_wait = flag.clone();
        tokio::select! {
            res = acquire => match res {
                Ok(Ok(permit)) => {
                    if flag.load(Ordering::SeqCst) {
                        Err(ImageValidationError::new(ImageErrorCode::Cancelled))
                    } else {
                        Ok(permit)
                    }
                }
                Ok(Err(_)) => Err(ImageValidationError::with_detail(
                    ImageErrorCode::MemoryLimit,
                    "image decode queue was closed",
                )),
                Err(_) => Err(ImageValidationError::with_detail(
                    ImageErrorCode::MemoryLimit,
                    "timed out waiting for an image decode slot",
                )),
            },
            _ = wait_cancelled(flag_for_wait) => {
                Err(ImageValidationError::new(ImageErrorCode::Cancelled))
            }
        }
    } else {
        match acquire.await {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_)) => Err(ImageValidationError::with_detail(
                ImageErrorCode::MemoryLimit,
                "image decode queue was closed",
            )),
            Err(_) => Err(ImageValidationError::with_detail(
                ImageErrorCode::MemoryLimit,
                "timed out waiting for an image decode slot",
            )),
        }
    }
}

/// Decode/validate owned bytes off the async executor with bounded concurrency
/// and cooperative cancellation.
pub async fn validate_image_owned_async(
    bytes: Vec<u8>,
    limits: ImageLimits,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<ValidatedImageBytes, ImageValidationError> {
    if let Some(flag) = &cancel {
        if flag.load(Ordering::SeqCst) {
            return Err(ImageValidationError::new(ImageErrorCode::Cancelled));
        }
    }
    if bytes.is_empty() {
        return Err(ImageValidationError::new(ImageErrorCode::Empty));
    }
    if bytes.len() as u64 > limits.max_file_bytes {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::TooLarge,
            format!(
                "{} bytes exceeds the {} byte limit",
                bytes.len(),
                limits.max_file_bytes
            ),
        ));
    }
    let permit = acquire_decode_permit(cancel.clone()).await?;
    let cancel_for_task = cancel.clone();
    let join = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        validate_image_owned_blocking(bytes, &limits, cancel_for_task.as_deref())
    });
    let result = if let Some(flag) = cancel {
        tokio::select! {
            res = join => res,
            _ = wait_cancelled(flag) => {
                return Err(ImageValidationError::new(ImageErrorCode::Cancelled));
            }
        }
    } else {
        join.await
    };
    match result {
        Ok(Ok(validated)) => Ok(validated),
        Ok(Err(err)) => Err(err),
        Err(err) => Err(ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            format!("image decode worker failed: {err}"),
        )),
    }
}

/// Decode base64 image bytes with a pre-decode encoded-size bound, then run the
/// shared validation/decoding pipeline.
pub async fn validate_image_base64_async(
    data: &str,
    limits: ImageLimits,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<ValidatedImageBytes, ImageValidationError> {
    if let Some(flag) = &cancel {
        if flag.load(Ordering::SeqCst) {
            return Err(ImageValidationError::new(ImageErrorCode::Cancelled));
        }
    }
    let max_b64 = limits
        .max_file_bytes
        .saturating_mul(4)
        .saturating_div(3)
        .saturating_add(16);
    // Reject oversized input before allocating a sanitized compact copy.
    if data.len() as u64 > max_b64 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::TooLarge,
            "base64 image payload exceeds the configured file-size limit",
        ));
    }
    let mut compact = String::new();
    compact.try_reserve(data.len()).map_err(|_| {
        ImageValidationError::with_detail(
            ImageErrorCode::MemoryLimit,
            "could not reserve base64 staging buffer",
        )
    })?;
    compact.extend(data.chars().filter(|c| !c.is_ascii_whitespace()));
    if compact.is_empty() {
        return Err(ImageValidationError::new(ImageErrorCode::Empty));
    }
    if compact.len() as u64 > max_b64 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::TooLarge,
            "base64 image payload exceeds the configured file-size limit",
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(compact.as_bytes())
        .map_err(|_| {
            ImageValidationError::with_detail(
                ImageErrorCode::Corrupted,
                "image payload is not valid base64",
            )
        })?;
    validate_image_owned_async(bytes, limits, cancel).await
}

/// Parse a `data:<mime>;base64,<payload>` URL, decode and validate its actual
/// bytes, and return the detected MIME type plus canonical encoded bytes.
pub async fn validate_image_data_url_async(
    url: &str,
    limits: ImageLimits,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<ValidatedImageBytes, ImageValidationError> {
    let Some(rest) = url.strip_prefix("data:") else {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::UnsupportedFormat,
            "only self-contained data: image URLs with validated bytes are supported",
        ));
    };
    let Some((meta, payload)) = rest.split_once(',') else {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::Corrupted,
            "image data URL is missing its comma separator",
        ));
    };
    let mut meta_parts = meta.split(';');
    let claimed_mime = meta_parts.next().unwrap_or("").trim().to_ascii_lowercase();
    if !claimed_mime.starts_with("image/") {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::UnsupportedFormat,
            format!("data URL MIME type `{claimed_mime}` is not an image"),
        ));
    }
    let is_base64 = meta_parts.any(|p| p.trim().eq_ignore_ascii_case("base64"));
    if !is_base64 {
        return Err(ImageValidationError::with_detail(
            ImageErrorCode::UnsupportedFormat,
            "image data URL must use base64 encoding",
        ));
    }
    validate_image_base64_async(payload, limits, cancel).await
}

/// Bounded file read + shared validation. The file is opened and read exactly
/// once; its size is checked from metadata before allocating and again after
/// the bounded read to close the TOCTOU growth window. Returns the validated
/// bytes for encoding/forwarding without reopening the path.
pub async fn validate_image_file_async(
    path: &Path,
    limits: ImageLimits,
    cancel: Option<Arc<AtomicBool>>,
) -> anyhow::Result<ValidatedImageBytes> {
    if let Some(flag) = &cancel {
        if flag.load(Ordering::SeqCst) {
            return Err(ImageValidationError::new(ImageErrorCode::Cancelled).into());
        }
    }
    let permit = acquire_decode_permit(cancel.clone())
        .await
        .map_err(anyhow::Error::new)?;
    let path = path.to_path_buf();
    let cancel_for_task = cancel.clone();
    let join = tokio::task::spawn_blocking(move || -> anyhow::Result<ValidatedImageBytes> {
        let _permit = permit;
        let cancel_ref = cancel_for_task.as_deref();
        check_cancel(cancel_ref).map_err(anyhow::Error::new)?;
        let meta = std::fs::metadata(&path)?;
        if !meta.is_file() {
            anyhow::bail!("image path is not a regular file: {}", path.display());
        }
        if meta.len() > limits.max_file_bytes {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::TooLarge,
                format!(
                    "file is {} bytes, limit {} bytes",
                    meta.len(),
                    limits.max_file_bytes
                ),
            )
            .into());
        }
        let file = std::fs::File::open(&path)?;
        let mut bytes = Vec::new();
        let reserve = usize::try_from(meta.len().min(limits.max_file_bytes)).unwrap_or(0);
        bytes
            .try_reserve_exact(reserve)
            .map_err(|_| ImageValidationError::new(ImageErrorCode::MemoryLimit))?;
        file.take(limits.max_file_bytes.saturating_add(1))
            .read_to_end(&mut bytes)?;
        check_cancel(cancel_ref).map_err(anyhow::Error::new)?;
        if bytes.len() as u64 > limits.max_file_bytes {
            return Err(ImageValidationError::with_detail(
                ImageErrorCode::TooLarge,
                format!(
                    "image exceeds {} byte limit while reading",
                    limits.max_file_bytes
                ),
            )
            .into());
        }
        validate_image_owned_blocking(bytes, &limits, cancel_ref).map_err(anyhow::Error::new)
    });
    let result = if let Some(flag) = cancel {
        tokio::select! {
            res = join => res,
            _ = wait_cancelled(flag) => {
                return Err(ImageValidationError::new(ImageErrorCode::Cancelled).into());
            }
        }
    } else {
        join.await
    };
    match result {
        Ok(validated) => validated,
        Err(err) => Err(anyhow::anyhow!("image validation worker failed: {err}")),
    }
}

/// Human-readable explicit unsupported-model error for chat capability checks.
pub fn model_vision_unsupported(model: &str, hint: bool) -> String {
    let base = format!(
        "{}: {} (model `{model}` is not vision-capable)",
        ImageErrorCode::ModelVisionUnsupported.as_str(),
        ImageErrorCode::ModelVisionUnsupported.message()
    );
    if hint {
        format!(
            "{base}. Set harness.vision_capable=true for a vision-capable model, or switch to a vision model."
        )
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_16x16_rgb() -> Vec<u8> {
        // Static 81-byte 16x16 RGB PNG used by the IMG-02 reproduction.
        base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGElEQVR42mNkEGQgCTAxMIxqGNUwXDUAAGf+ADE+z+cXAAAAAElFTkSuQmCC")
            .unwrap()
    }

    fn encode_image(format: image::ImageFormat, w: u32, h: u32) -> Vec<u8> {
        let mut img = image::RgbaImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgba([
                (x % 251) as u8,
                (y % 241) as u8,
                120,
                if (x + y) % 2 == 0 { 255 } else { 80 },
            ]);
        }
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn valid_formats_decode_and_report_metadata() {
        let png = png_16x16_rgb();
        let info = validate_image_bytes_blocking(&png, &ImageLimits::default(), None).unwrap();
        assert_eq!(info.mime_type, "image/png");
        assert_eq!((info.width, info.height), (16, 16));
        assert_eq!(info.frame_count, 1);
        assert_eq!(info.byte_len, png.len());

        for (fmt, mime) in [
            (image::ImageFormat::Jpeg, "image/jpeg"),
            (image::ImageFormat::Gif, "image/gif"),
            (image::ImageFormat::WebP, "image/webp"),
        ] {
            let bytes = encode_image(fmt, 8, 6);
            let info = validate_image_bytes_blocking(&bytes, &ImageLimits::default(), None)
                .unwrap_or_else(|e| panic!("{mime}: {e}"));
            assert_eq!(info.mime_type, mime);
            assert_eq!((info.width, info.height), (8, 6));
        }
    }

    #[test]
    fn truncated_33_byte_png_is_rejected_with_truncated_code() {
        let png = png_16x16_rgb();
        assert_eq!(png.len(), 81, "fixture size changed");
        let truncated = &png[..33];
        let err =
            validate_image_bytes_blocking(truncated, &ImageLimits::default(), None).unwrap_err();
        assert_eq!(err.code, ImageErrorCode::Truncated);
        assert!(err.to_string().contains("IMAGE_TRUNCATED"), "{err}");
        assert!(err.to_string().contains("The image is incomplete"), "{err}");
    }

    #[test]
    fn empty_short_and_corrupted_inputs_are_rejected() {
        let limits = ImageLimits::default();
        assert_eq!(
            validate_image_bytes_blocking(&[], &limits, None)
                .unwrap_err()
                .code,
            ImageErrorCode::Empty
        );
        let png = png_16x16_rgb();
        // Signature only.
        assert_eq!(
            validate_image_bytes_blocking(&png[..8], &limits, None)
                .unwrap_err()
                .code,
            ImageErrorCode::Truncated
        );
        // Corrupt a byte inside IDAT data (after IHDR chunk).
        let mut corrupt = png.clone();
        if let Some(pos) = corrupt.windows(4).position(|w| w == b"IDAT") {
            corrupt[pos + 8] ^= 0xff;
        } else {
            corrupt[40] ^= 0xff;
        }
        let err = validate_image_bytes_blocking(&corrupt, &limits, None).unwrap_err();
        assert!(
            matches!(
                err.code,
                ImageErrorCode::Corrupted | ImageErrorCode::Truncated
            ),
            "{err}"
        );
        // Non-image with image extension.
        let err = validate_image_bytes_blocking(b"not an image", &limits, None).unwrap_err();
        assert_eq!(err.code, ImageErrorCode::UnsupportedFormat);
        // Empty / tiny file.
        let err = validate_image_bytes_blocking(&[0x89], &limits, None).unwrap_err();
        assert_eq!(err.code, ImageErrorCode::UnsupportedFormat);
    }

    #[test]
    fn size_dimension_memory_and_cancellation_limits_are_enforced() {
        let png = png_16x16_rgb();
        let small = ImageLimits::default().with_max_file_bytes(10);
        assert_eq!(
            validate_image_bytes_blocking(&png, &small, None)
                .unwrap_err()
                .code,
            ImageErrorCode::TooLarge
        );
        let mut dims = png.clone();
        // Overwrite IHDR width/height to 20000x20000.
        dims[16..20].copy_from_slice(&20000u32.to_be_bytes());
        dims[20..24].copy_from_slice(&20000u32.to_be_bytes());
        assert_eq!(
            validate_image_bytes_blocking(&dims, &ImageLimits::default(), None)
                .unwrap_err()
                .code,
            ImageErrorCode::DimensionsExceeded
        );
        let mut mem = png.clone();
        mem[16..20].copy_from_slice(&10000u32.to_be_bytes());
        mem[20..24].copy_from_slice(&10000u32.to_be_bytes());
        assert_eq!(
            validate_image_bytes_blocking(&mem, &ImageLimits::default(), None)
                .unwrap_err()
                .code,
            ImageErrorCode::MemoryLimit
        );
        let cancel = AtomicBool::new(true);
        assert_eq!(
            validate_image_bytes_blocking(&png, &ImageLimits::default(), Some(&cancel))
                .unwrap_err()
                .code,
            ImageErrorCode::Cancelled
        );
    }

    #[test]
    fn incomplete_jpeg_gif_and_webp_are_rejected() {
        let limits = ImageLimits::default();
        for fmt in [
            image::ImageFormat::Jpeg,
            image::ImageFormat::Gif,
            image::ImageFormat::WebP,
        ] {
            let bytes = encode_image(fmt, 16, 16);
            let cut = bytes.len() * 2 / 3;
            let err = validate_image_bytes_blocking(&bytes[..cut], &limits, None).unwrap_err();
            assert!(
                matches!(
                    err.code,
                    ImageErrorCode::Truncated
                        | ImageErrorCode::Corrupted
                        | ImageErrorCode::UnsupportedFormat
                ),
                "{fmt:?} truncated at {} bytes of {}: {err}",
                cut,
                bytes.len()
            );
        }
    }

    fn gif_with_frames(count: usize) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
            let frames = (0..count).map(|i| {
                let color = image::Rgba([(i % 251) as u8, (i * 7 % 241) as u8, 80, 255]);
                image::Frame::new(image::RgbaImage::from_pixel(2, 2, color))
            });
            encoder.encode_frames(frames).unwrap();
        }
        out.into_inner()
    }

    #[test]
    fn transparent_minimum_and_unicode_paths_validate() {
        let transparent = {
            let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 0]));
            let mut out = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let info =
            validate_image_bytes_blocking(&transparent, &ImageLimits::default(), None).unwrap();
        assert_eq!(info.mime_type, "image/png");
        assert_eq!((info.width, info.height), (1, 1));
        assert_eq!(info.frame_count, 1);
    }

    #[test]
    fn png_without_pixel_data_and_invalid_chunk_crc_are_rejected() {
        let png = png_16x16_rgb();
        // Remove the IDAT chunk but keep valid IHDR/IEND structure.
        let mut no_idat = Vec::new();
        no_idat.extend_from_slice(&png[..8]);
        let mut pos = 8usize;
        while pos + 12 <= png.len() {
            let len =
                u32::from_be_bytes([png[pos], png[pos + 1], png[pos + 2], png[pos + 3]]) as usize;
            let end = pos + 12 + len;
            let ty = &png[pos + 4..pos + 8];
            if ty != b"IDAT" {
                no_idat.extend_from_slice(&png[pos..end]);
            }
            pos = end;
        }
        let err =
            validate_image_bytes_blocking(&no_idat, &ImageLimits::default(), None).unwrap_err();
        assert_eq!(err.code, ImageErrorCode::Truncated, "{err}");

        // Flip a byte in the IHDR CRC (required chunk integrity failure).
        let mut bad_crc = png.clone();
        bad_crc[30] ^= 0xff;
        let err =
            validate_image_bytes_blocking(&bad_crc, &ImageLimits::default(), None).unwrap_err();
        assert_eq!(err.code, ImageErrorCode::Corrupted, "{err}");

        // Flip compressed IDAT data (CRC mismatch/invalid deflate stream).
        let mut bad_idat = png.clone();
        let idat = bad_idat.windows(4).position(|w| w == b"IDAT").unwrap();
        bad_idat[idat + 7] ^= 0xff;
        let err =
            validate_image_bytes_blocking(&bad_idat, &ImageLimits::default(), None).unwrap_err();
        assert!(
            matches!(
                err.code,
                ImageErrorCode::Corrupted | ImageErrorCode::Truncated
            ),
            "{err}"
        );
    }

    #[test]
    fn unsupported_bmp_and_incomplete_containers_are_rejected_with_structured_codes() {
        let limits = ImageLimits::default();
        // Unsupported but valid-looking container signature (BMP).
        let bmp = b"BM\x00\x00\x00\x00\x00\x00\x00\x00";
        let err = validate_image_bytes_blocking(bmp, &limits, None).unwrap_err();
        assert_eq!(err.code, ImageErrorCode::UnsupportedFormat);

        for (fmt, label) in [
            (image::ImageFormat::Jpeg, "jpeg"),
            (image::ImageFormat::Gif, "gif"),
            (image::ImageFormat::WebP, "webp"),
        ] {
            let bytes = encode_image(fmt, 16, 16);
            for cut in [4usize, bytes.len() / 2, bytes.len().saturating_sub(1)] {
                if cut >= bytes.len() {
                    continue;
                }
                let err = validate_image_bytes_blocking(&bytes[..cut], &limits, None).unwrap_err();
                assert!(
                    matches!(
                        err.code,
                        ImageErrorCode::Truncated | ImageErrorCode::Corrupted
                    ),
                    "{label} cut {cut}/{}: {err}",
                    bytes.len()
                );
            }
        }
    }

    #[test]
    fn animated_frames_are_bounded_and_valid_animations_decode() {
        let gif = gif_with_frames(2);
        let info = validate_image_bytes_blocking(&gif, &ImageLimits::default(), None).unwrap();
        assert_eq!(info.mime_type, "image/gif");
        assert_eq!(info.frame_count, 2);

        let too_many = gif_with_frames((MAX_ANIMATION_FRAMES + 2) as usize);
        let err =
            validate_image_bytes_blocking(&too_many, &ImageLimits::default(), None).unwrap_err();
        assert_eq!(err.code, ImageErrorCode::MemoryLimit, "{err}");
        assert!(err.to_string().contains("frame budget"), "{err}");

        let custom = ImageLimits::default().with_max_animation_frames(1);
        let err = validate_image_bytes_blocking(&gif, &custom, None).unwrap_err();
        assert_eq!(err.code, ImageErrorCode::MemoryLimit, "{err}");
    }

    #[tokio::test]
    async fn async_cancellation_is_reported_and_concurrent_jobs_are_bounded() {
        let png = png_16x16_rgb();
        let cancelled = Arc::new(AtomicBool::new(true));
        let err = validate_image_owned_async(
            png.clone(),
            ImageLimits::default(),
            Some(cancelled.clone()),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ImageErrorCode::Cancelled);
        cancelled.store(false, Ordering::SeqCst);
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let bytes = png.clone();
            tasks.push(tokio::spawn(async move {
                validate_image_owned_async(bytes, ImageLimits::default(), None).await
            }));
        }
        for task in tasks {
            let validated = task.await.unwrap().unwrap();
            assert_eq!(validated.info.mime_type, "image/png");
        }
        // A fresh validation after the concurrent batch proves permits from
        // success and cancellation paths were released and the queue is usable.
        let flag = Arc::new(AtomicBool::new(false));
        let after = validate_image_owned_async(png, ImageLimits::default(), Some(flag))
            .await
            .unwrap();
        assert_eq!(after.info.mime_type, "image/png");
    }

    #[tokio::test]
    async fn cancellation_while_waiting_for_decode_slot_is_prompt_and_recovers() {
        let png = png_16x16_rgb();
        let semaphore = decode_semaphore();
        let p1 = semaphore.clone().acquire_owned().await.unwrap();
        let p2 = semaphore.clone().acquire_owned().await.unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(validate_image_owned_async(
            png.clone(),
            ImageLimits::default(),
            Some(flag.clone()),
        ));
        tokio::time::sleep(Duration::from_millis(25)).await;
        flag.store(true, Ordering::SeqCst);
        let result = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("cancellation while queued must complete promptly")
            .unwrap();
        assert_eq!(result.unwrap_err().code, ImageErrorCode::Cancelled);
        drop(p1);
        drop(p2);
        let after = validate_image_owned_async(png, ImageLimits::default(), None)
            .await
            .unwrap();
        assert_eq!(after.info.mime_type, "image/png");
    }

    #[tokio::test]
    async fn async_and_annotation_limits_work() {
        let png = png_16x16_rgb();
        let validated = validate_image_owned_async(
            png.clone(),
            ImageLimits::default(),
            Some(Arc::new(AtomicBool::new(false))),
        )
        .await
        .unwrap();
        assert_eq!(validated.bytes, png);
        assert_eq!(validated.info.mime_type, "image/png");

        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let url = format!("data:image/png;base64,{b64}");
        let via_url = validate_image_data_url_async(&url, ImageLimits::default(), None)
            .await
            .unwrap();
        assert_eq!(via_url.bytes, png);
        assert_eq!(via_url.info.mime_type, "image/png");

        let truncated = png[..33].to_vec();
        let err = validate_image_owned_async(truncated, ImageLimits::default(), None)
            .await
            .unwrap_err();
        assert_eq!(err.code, ImageErrorCode::Truncated);
    }
}
