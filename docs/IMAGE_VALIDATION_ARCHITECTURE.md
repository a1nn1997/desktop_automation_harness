# Image validation architecture

**Component:** `src/image_validation.rs`  
**Dependency:** `image = { version = "0.25.10", default-features = false, features = ["png", "jpeg", "gif", "webp"] }`  
**Bounded decoders:** `png 0.18.1`, `zune-jpeg 0.5.17` via `image` JPEG feature,
`gif 0.14.2` via `image` GIF feature, `image-webp 0.2.5` via `image` WebP feature.

## Design goals

One shared Rust component owns every image-ingestion invariant so CLI,
Harness-UI, `read_image`, rendered document images, CLI image attachments and
multimodal request construction cannot diverge or bypass validation:

- reject empty, truncated, corrupted, malformed, oversized and unsupported
  images before any provider request;
- never forward or retain rejected image bytes in model context;
- bound CPU, memory, animation frames and concurrent decode jobs;
- keep decoding off the desktop rendering thread and support cooperative
  cancellation;
- preserve existing file-size (`read_image` 20 MiB), per-axis (`16,384 px`),
  pixel/memory (`64M pixels` / `~256 MiB decoded`) and error-result contracts;
- return validated bytes for encoding so callers never reopen a file after
  validation.

## Public API

- `ImageLimits` — configurable budgets; defaults preserve existing limits:
  - `max_file_bytes = 20 MiB`
  - `max_dimension = 16,384 px`
  - `max_pixels = 64,000,000`
  - `max_decoded_bytes = 256 MiB`
  - `max_animation_frames = 64`
  - `max_animation_pixels = 256,000,000`
  - document-render image attachments preserve their prior `12 MiB` per-file
    limit; CLI `-f` image attachments preserve their prior `512 KiB` limit.
- `ValidatedImage` — detected MIME type, dimensions, frame count and encoded byte
  length.
- `ValidatedImageBytes` — the exact validated encoded bytes plus metadata.
- `validate_image_file_async(path, limits, cancel)` — bounded one-pass file read
  + validation off the render thread.
- `validate_image_owned_async(bytes, limits, cancel)` — blocking-pool
  validation for already-bounded bytes.
- `validate_image_base64_async(data, limits, cancel)` /
  `validate_image_data_url_async(url, limits, cancel)` — bounded Base64/data URL
  validation for tool output and multimodal projection sanitization.
- `validate_image_bytes_blocking` / `validate_image_owned_blocking` — synchronous
  core used by tests and the blocking workers.
- `detect_supported_mime`, `has_image_extension` — content-first format
  detection helpers.
- `current_cancel_flag` / `IMAGE_CANCEL_FLAG` — task-local cooperative
  cancellation flag propagated through chat tool execution.
- `model_vision_unsupported(model, hint)` — shared explicit
  `MODEL_VISION_UNSUPPORTED` explanation.

## Error contract

`ImageValidationError` displays `CODE: message` with optional bounded technical
detail:

| Code | Message |
|---|---|
| `IMAGE_EMPTY` | The selected image file is empty. |
| `IMAGE_TRUNCATED` | The image is incomplete. Select a complete image file. |
| `IMAGE_CORRUPTED` | The image contains invalid or corrupted image data. |
| `IMAGE_UNSUPPORTED_FORMAT` | The selected image format is unsupported. |
| `IMAGE_TOO_LARGE` | The image exceeds the configured file-size limit. |
| `IMAGE_DIMENSIONS_EXCEEDED` | The image exceeds the permitted dimensions. |
| `IMAGE_MEMORY_LIMIT` | Decoding this image would exceed the memory budget. |
| `MODEL_VISION_UNSUPPORTED` | The selected model does not support image inputs. |
| `IMAGE_VALIDATION_CANCELLED` | Image validation was cancelled. |

Missing files, directories and permission-denied files remain actionable I/O
errors with no image bytes or raw file contents in messages or logs. Tool
failures continue to be returned as structured `CallToolResult { is_error: true }`
/ CLI exit status 2 for `harness call --raw`; no invalid image is retried
automatically.

## Validation pipeline

1. **Workspace and file access** — callers resolve paths through the existing
   `Workspace` authorization boundary; the shared loader stats the resolved path
   and rejects directories/special files.
2. **Size before allocation** — metadata length is checked before reading; the
   read is bounded by `take(max_file_bytes + 1)` and checked again after the
   read (closes the file-growth TOCTOU window). Base64 input checks encoded
   length before allocating a staging buffer; file buffers use
   `try_reserve_exact`.
3. **Read once** — one bounded read into `Vec<u8>`; validated bytes are carried
   in `ValidatedImageBytes` and Base64-encoded directly. Files are never reopened.
4. **Content format detection** — PNG/JPEG/GIF/WebP magic bytes are authoritative;
   extensions are never used to accept content. Known signatures ending before
   the format header complete (`GIF`, PNG prefix, JPEG SOI, RIFF/WEBP prefix)
   report `IMAGE_TRUNCATED`.
5. **Dimensions / memory / frames with checked arithmetic** —
   `checked_mul`/`checked_add` enforce per-axis, pixel, decoded RGBA and animated
   totals before allocation; zero dimensions are corrupted.
6. **Structural pre-validation**
   - PNG: walks chunks with checked lengths, requires first 13-byte `IHDR`,
     required `IDAT` pixel data and empty `IEND`, validates CRC through the png
     decoder, and counts `acTL` frames.
   - JPEG: parses marker segments, SOF dimensions, SOS scan data, restart/stuffed
     bytes and EOI termination; rejects missing scan/EOI or truncated segments.
   - GIF: validates logical screen header/dimensions and decodes every frame.
   - WebP: validates RIFF declared size, chunk bounds/padding, VP8/VP8L/VP8X
     header dimensions and counts `ANMF` frames.
7. **Full decoder completion** — `PngDecoder` (APNG frame iterator when
   animated), `JpegDecoder`, `GifDecoder` (all frames), `WebPDecoder` (all frames
   when animated) run with `image::Limits { max_image_width, max_image_height,
   max_alloc }`. Every animation frame is consumed to completion with a bounded
   total frame/pixel budget; temporary decoded pixel buffers are dropped after
   each decode/frame.
8. **Error mapping** — decoder `UnexpectedEof`/EOF/truncation messages map to
   `IMAGE_TRUNCATED`; `Limits(DimensionError)` to `IMAGE_DIMENSIONS_EXCEEDED`;
   memory limits to `IMAGE_MEMORY_LIMIT`; unsupported codec/color/format to
   `IMAGE_UNSUPPORTED_FORMAT`; all other malformed/CRC/data failures to
   `IMAGE_CORRUPTED`.
9. **Model capability** — vision-capable models are selected by
   `DeepSeekHarness::supports_images` (explicit `harness.vision_capable` /
   `HARNESS_VISION_CAPABLE` or known model families). Tool images for unsupported
   models are dropped with `MODEL_VISION_UNSUPPORTED`; user/attachment image
   parts in request construction are validated then replaced with the explicit
   capability marker for text-only models.
10. **Validated encoding/forwarding** — `read_image` returns a text metadata
    block (MIME, `WxH`, bytes) and `Content::Image` containing Base64 of the
    validated bytes. Chat canonicalizes image parts from decoded/validated bytes
    into `image_url` data URLs. No rejected bytes are added to history or the
    projection.

## Concurrency, cancellation and UI responsiveness

- All async validation paths run inside `tokio::task::spawn_blocking`, so the
  desktop egui render thread never decodes images.
- A process-wide `tokio::sync::Semaphore` with `MAX_CONCURRENT_DECODES = 2`
  bounds concurrent decodes and queues acquisitions with a 30-second timeout.
  Permits are owned by the blocking worker and released on completion, including
  errors.
- Cancellation is checked before I/O, at decode-slot acquisition, between
  structural chunks, before/after decoder calls, between animation frames and
  before encoding. `ChatSession` propagates its cancellation flag through
  `IMAGE_CANCEL_FLAG` and races tool execution against cancellation, returning a
  cancelled turn promptly; queued/in-flight blocked work stays bounded by the
  semaphore and exits at its next checkpoint.
- Cached validation fingerprints in `ChatSession` avoid re-decoding unchanged
  validated data URLs across repeated steps while remaining conditioned on
  `vision_supported` so switching to a text-only model cannot leak cached images.

## Entry points

| Entry point | Integration |
|---|---|
| `read_image` tool (`src/tools/fs_dsh.rs`) | Calls `validate_image_file_async`; returns `IMAGE_*` errors via structured tool error; only validated bytes encoded. |
| Tool image results (`src/chat.rs`) | Revalidates every `Content::Image` through `validate_image_base64_async`; invalid results become tool-error text with no image part; unsupported model gets `MODEL_VISION_UNSUPPORTED`. |
| Multimodal request construction (`src/chat.rs::sanitize_model_images`) | Validates every `image_url`/image `source.data` part in the projection before each provider request; canonicalizes valid parts, replaces invalid/remote/cross-model parts with explicit text; preserves recoverable history spans. |
| CLI `-f` attachments (`src/repl.rs`) | Detects image content (or image extension), validates with the shared owned-bytes pipeline under the preserved 512 KiB attachment limits, rejects invalid files before any provider call, and attaches validated images as multimodal user content for vision models. |
| Document render images (`src/tools/misc.rs`) | Uses shared file validation with the preserved 12 MiB limit and only attaches validated PNGs. |
| CLI and Harness-UI shared chat path | Both use `ChatSession`/`ToolRegistry`, so tool validation, request sanitization and capability handling are shared with no UI-only bypass. |

## Security and logging

- Error text and tracing contain only bounded diagnostics/path names; Base64 and
  raw image bytes are never logged.
- Rejected image content never becomes a `Content::Image`, never enters the
  model projection and is absent from restored context (the tool error text may
  remain as an ordinary recoverable error message).
- Decoders are pure Rust maintained crates with no external process or network
  access; decoding happens in-process under explicit thread/memory/frame limits.
