# IMG-02 root cause: incomplete and corrupted images forwarded to vision models

**Date:** 2026-12-20  
**Defect:** IMG-02 (P2/Medium) — incomplete/corrupted image bytes were accepted by
`read_image` and forwarded to providers as Base64 `image_url` payloads.

## Reproduction before the fix

The reproduction script is `scripts/repro_img02.py` (Pillow creates the exact
81-byte, 16×16 RGB PNG described in the defect, verifies it decodes, then
retains only the first 33 bytes). It starts a loopback OpenAI-compatible fixture
model named `vision-test` that invokes `read_image`, captures every outbound
request and checks whether the image bytes appear as an `image_url` part.

Evidence retained at `/tmp/opencode/repro_img02_before.log` against the
previous release candidate (`target/release/harness` SHA-256
`21bf67f91108b88dd62530d48839e38178683de8c3021a03c762b24cd3f020df`):

```
valid png bytes: 81 signature: 89504e470d0a1a0a
valid_16x16_png: exit=0 requests=2 image_parts=1 base64_forwarded=True ...
truncated_33b_png: exit=0 requests=2 image_parts=1 base64_forwarded=True ...
```

Both cases were accepted and the truncated image’s Base64 bytes were present
in the second (post-tool) provider request.

## Root cause

The complete image ingestion path was:

1. A model or user invokes `read_image` (or another tool returning
   `Content::Image`).
2. `src/tools/fs_dsh.rs::read_image` resolved the workspace path, checked
   metadata size (`20 MiB`), read the file and called the local
   `inspect_image` helper.
3. `inspect_image` only checked magic bytes and parsed header dimensions:
   - PNG: checked the 8-byte signature, IHDR length/type and width/height;
   - JPEG: located the SOF marker and returned dimensions;
   - GIF: read width/height from the logical screen descriptor;
   - WebP: read dimensions from the first VP8/VP8L/VP8X chunk.
   It never checked whether required chunks existed, whether IDAT/compressed
   pixel data was complete, whether CRCs were valid, whether a decoder could
   complete, or whether animation frames could be decoded. The extension
   fallback also accepted arbitrary bytes with an image suffix.
4. `read_image` Base64-encoded the raw bytes and returned `Content::Image`
   without any decode step.
5. `src/chat.rs` handled tool output with a local `valid_image_part` helper that
   only checked MIME whitelist and Base64 syntax; it did not decode/validate the
   image. The chat loop then constructed an OpenAI-style `image_url` data URL
   and appended it to model context.
6. Direct multimodal user content (`image_url` parts in restored/imported
   sessions or attachments) was forwarded without validation, and the document
   render path (`src/tools/misc.rs::image_content`) read and encoded rendered
   PNGs without validating them.
7. CLI and UI both use the shared `ChatSession`, `read_image` registry tool and
   `ToolRegistry::call`; therefore both were affected through the same path.
   There was no separate UI-only validation or bypass.

`Cargo.toml` did not depend on the maintained `image` decoder (it was only a
transitive `eframe`/`arboard` dependency with PNG/TIFF features, not used for
Harness image ingestion).

## Fix boundary

- Added the direct maintained dependency
  `image = { version = "0.25.10", default-features = false, features = ["png", "jpeg", "gif", "webp"] }`.
- Added the shared module `src/image_validation.rs` used by:
  - `read_image` (`src/tools/fs_dsh.rs`),
  - rendered document image attachments (`src/tools/misc.rs`),
  - CLI image attachments (`src/repl.rs`),
  - tool image results and multimodal request construction
    (`src/chat.rs`),
  - CLI and UI through the shared `ChatSession` / tool registry.
- Replaced header-only parsing with structural validation plus full decoding
  using explicit decoder limits, bounded animations, cancellation and a global
  bounded-concurrency blocking pool (see
  `docs/IMAGE_VALIDATION_ARCHITECTURE.md`).

## Before/after

After the fix, the same reproduction (/tmp/opencode/repro_img02_after_release.log)
reports:

```
valid_16x16_png: exit=0 requests=2 image_parts=1 base64_forwarded=True
truncated_33b_png: exit=0 requests=2 image_parts=0 base64_forwarded=False
```

The valid image continues to reach the vision model; the truncated image is
rejected with `IMAGE_TRUNCATED: The image is incomplete. Select a complete
image file.`, no `Content::Image` is returned, no Base64 bytes appear in any
provider request, and no rejected image data is persisted in model context.
