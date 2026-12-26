# Remaining defects and gaps

## Resolved: IMG-02 image integrity validation (2026-12-20)

- **IMG-02 (resolved):** `read_image` previously validated only format signatures and header
  dimensions, so an 81-byte 16×16 RGB PNG truncated to its first 33 bytes was Base64-encoded and
  forwarded as an `image_url` payload. The shared `src/image_validation.rs` component now performs
  content-first format detection, structural chunk/frame validation and full decoding through the
  maintained `image` 0.25.10 PNG/JPEG/GIF/WebP decoders with explicit limits (20 MiB file,
  16,384 px axis, 64M pixels/256 MiB decoded memory, 64 animation frames/256M animation pixels),
  checked arithmetic, cooperative cancellation and a two-permit blocking decode pool. It is used
  by `read_image`, tool image results, multimodal request construction, document-render images and
  CLI `-f` image attachments. Invalid/truncated/corrupted/unsupported images return structured
  `IMAGE_*` errors; no rejected bytes reach provider requests or model projection (including after
  restart); text-only models receive explicit `MODEL_VISION_UNSUPPORTED` handling. Verified by
  `scripts/e2e_image_validation.py`, `scripts/repro_img02.py`, Rust unit/integration/UI tests and
  release binaries. See `docs/IMG_02_ROOT_CAUSE.md`, `docs/IMAGE_VALIDATION_ARCHITECTURE.md` and
  `docs/IMAGE_VALIDATION_TEST_RESULTS.md`.

## Resolved in prior final remediation (2026-12-20)

- **MSG-01 (resolved):** session messages are now claimed from the durable inbox during shared
  chat context construction, delivered once on the next model request, acknowledged only on
  successful turn finalization, released on cancellation/error, and recovered after restart.
  Verified by Rust tests, UI-path test and `scripts/e2e_remediation.py`.
- **IMG-01 (resolved):** `read_image` validates actual PNG/JPEG/GIF/WebP headers, dimensions
  and memory/file limits; vision-capable models receive actual `image_url` data payloads;
  unsupported/text-only models are told explicitly and receive no image bytes. Verified by
  unit/integration tests and outbound HTTP payload capture.
- **MEM-22 (resolved):** native compaction records chronological provenance and lets later
  explicit corrections supersede earlier conflicting instructions of equal/lower authority;
  repeated compaction cycles and post-restart model-visible projection retain the latest
  correction. Verified by unit test, multi-cycle native CLI restart test and
  `compaction_quality.py` (3/3 runs, 18/18 facts, 0 stale).
- **ERR-01 (resolved):** provider failures preserve the underlying message/status/code,
  classify authentication/timeout/connection/context overflow/ineffective summarization,
  and redact credentials/sensitive echoed content. DSH helper preserves public-package error
  causes instead of masking them with the generic manual-compaction wrapper. Verified by
  direct-provider and real local DSH tests plus release CLI checks.

See `docs/FINAL_REMEDIATION_REPORT.md` for hashes, reproductions and full logs.

## Unverified

- **Compaction quality with a real model.** The genuine DeepSeek package runs against a
  local stand-in model only. `scripts/compaction_quality.py` was re-run with the native
  backend (3/3 runs, 6/6 facts each, 0 stale instructions); a live model endpoint remains
  unverified in this environment.
- **Live external vision/provider endpoints.** Multimodal payloads were verified against a
  loopback fixture capturing the actual outbound request body, not a live cloud vision
  model. Custom/unknown vision models should set `harness.vision_capable=true` (or
  `HARNESS_VISION_CAPABLE=true`).
- **IMG-02 live desktop GUI interaction.** Verified on private Xvfb displays with the release
  Harness-UI binary: desktop synchronization 7/7, approval/draft checks 11/11, and live 120s
  approval-timeout expiry 3/3 passed. No active desktop was driven and no global install occurred.
- **Legacy notes preserved:** the bundled UI font renders CJK/emoji glyphs as boxes in this
  environment (content/accounting correct); DSH helper requires Node.js plus installed
  `@deepseek-ai` packages and a configured/discovered root; compaction-record DSH usage is
  estimated because `compactNow` does not expose auxiliary provider usage.

## Known limits

- Each turn rewrites the whole session file, so cost grows with length.
- Unsent drafts are lost when the app closes. `/redo` reaches back 20 steps.
- An attached subagent result is cut to 1,500 characters, three per message; `agent_status`
  gives its summary.
- A subagent still running when the app exits is stopped.
