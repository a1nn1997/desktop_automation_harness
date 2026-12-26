# IMG-02 image validation test results

**Date:** 2026-12-20  
**Target:** Harness CLI (`harness`), Harness-UI (`harness-ui`) and MCP server (`mcp-ide`)

## Reproduction evidence

| Case | Before fix (old release `21bf67f9…`) | After fix |
|---|---|---|
| Valid 81-byte 16×16 RGB PNG | accepted; 1 `image_url` part, Base64 forwarded | accepted; 1 `image_url` part, exact 81 bytes forwarded |
| 33-byte truncated PNG | **accepted and forwarded** (`image_parts=1`, `base64_forwarded=True`) | rejected; `IMAGE_TRUNCATED`; `image_parts=0`, `base64_forwarded=False`, no bytes in provider requests or restored context |

Logs: `/tmp/opencode/repro_img02_before.log` (before) and
`/tmp/opencode/repro_img02_after_release.log` (after). Reproduction script:
`scripts/repro_img02.py`.

## Rust tests (final workspace)

Commands and retained logs:

- `cargo fmt --all -- --check` — pass (`/tmp/opencode/img02_final_*`)
- `cargo check --workspace --all-targets` — pass, no warnings
- `cargo test --workspace` — **261 passed, 0 failed** (lib 180; audit_regressions 12;
  chat_agent 6; cli_reliability 14; context_memory 6; enterprise_controls 2;
  final_remediation 8; freefall_proxy 3; harness_cli 9; http_and_web 2; mcp_stdio 4;
  resource_lifecycle 3; session_reconciliation 12; bins/doc 0)
- `cargo test --no-default-features` — **238 passed, 0 failed** (lib 157; same
  integration suites)
- `cargo clippy --workspace --all-targets` — **0 errors**, 68 warning lines recorded
  separately (style/pre-existing/duplicate reporting)
- `cargo build --release` — pass; candidate binaries built, not installed

### New image-validation unit/integration tests

`src/image_validation.rs` (12 tests):

- `truncated_33_byte_png_is_rejected_with_truncated_code` — exact IMG-02 regression
- `valid_formats_decode_and_report_metadata` — valid PNG/JPEG/GIF/WebP metadata
- `transparent_minimum_and_unicode_paths_validate` — transparent 1×1 PNG / minimum
  dimensions
- `empty_short_and_corrupted_inputs_are_rejected` — empty, signature-only, corrupt
  data, non-image signature
- `png_without_pixel_data_and_invalid_chunk_crc_are_rejected` — missing IDAT,
  IHDR CRC failure, corrupted IDAT
- `unsupported_bmp_and_incomplete_containers_are_rejected_with_structured_codes` —
  unsupported format and JPEG/GIF/WebP truncations at multiple offsets
- `incomplete_jpeg_gif_and_webp_are_rejected`
- `animated_frames_are_bounded_and_valid_animations_decode` — valid multi-frame GIF,
  >64 frames and custom frame budget rejection
- `size_dimension_memory_and_cancellation_limits_are_enforced` — file-size,
  dimensions, decoded-memory and cancellation codes
- `async_and_annotation_limits_work` — async owned-bytes, data URL and truncated
  input paths
- `async_cancellation_is_reported_and_concurrent_jobs_are_bounded` — cancelled job
  and 8 concurrent validations through the 2-permit queue
- `cancellation_while_waiting_for_decode_slot_is_prompt_and_recovers` — prompt
  cancellation while queued, then a fresh valid job succeeds

`src/tools/fs_dsh.rs` (3 tests):

- `glob_search_and_read_image` — valid minimal PNG dimensions, image content,
  invalid extension rejection
- `read_image_validates_formats_dimensions_and_memory_limits` — complete GIF/JPEG/
  WebP, valid PNG, 33-byte truncated PNG, 20k-pixel dimension and memory limits
- `read_image_unicode_paths_structured_errors_recovery_and_cancellation` — Unicode
  and space paths, empty, signature-only, truncated, corrupted CRC, unsupported
  format, missing file, permission denied, task-local cancellation and successful
  recovery after rejection

`tests/final_remediation.rs` (8 tests, including):

- `read_image_sends_actual_multimodal_payload_to_vision_model_and_explains_unsupported`
  — actual outbound `image_url` bytes/MIME for vision model; `MODEL_VISION_UNSUPPORTED`
  explicit message and zero image bytes for `deepseek-chat`
- `rejected_truncated_image_never_reaches_provider_or_restored_context_and_valid_image_recovers`
  — IMG-E2E-02 (truncated provider request has error text and no `image_url`/bytes),
  IMG-E2E-04 (next valid image reaches provider), IMG-E2E-07 (restored context has
  error marker, valid image, and no truncated image URL)

`src/ui_layer.rs` (git_status_tests):

- `desktop_chat_delivers_queued_cross_session_message_once_and_acks_on_success`
- `desktop_chat_rejects_truncated_image_and_valid_image_recovers` — Harness-UI
  `IdeApp::send_chat` path rejects truncated image with `IMAGE_TRUNCATED`, no
  invalid provider bytes, remains responsive and succeeds on next valid image
- `desktop_approval_modal_expires_fail_closed_without_execution` — desktop approval
  expiry modal denial

## Release integration verification

| Check | Result |
|---|---|
| `scripts/repro_img02.py` final release | Valid PNG accepted/exact bytes forwarded; 33-byte PNG rejected with no `image_url`/bytes |
| `scripts/e2e_image_validation.py` final release | **32 PASS / 0 FAIL** — all positive formats (PNG/JPEG/progressive JPEG/GIF/animated GIF/lossy+lossless+animated WebP/transparent/minimum/Unicode/spaces/within limits), all negative cases (33-byte, empty, signature-only, no IDAT, corrupt IDAT, bad CRC, incomplete JPEG/GIF/WebP, non-image extension, BMP, dimensions, memory, animated frame limits, missing, permission denied), subsequent valid recovery, and repeated long-lived MCP process memory/FD check |
| `scripts/e2e_remediation.py` final release | **35 PASS / 0 FAIL** (MSG-01/IMG-01/IMG-02/MEM-22/ERR-01, including CLI attachment valid/truncated/text-only and IMG-E2E-02/07) |
| `harness_check.py` final release | 16 PASS / 0 FAIL |
| `edges.py` final release | 26 PASS / 0 FAIL |
| `scripts/e2e_memory.py --iterations 20` | 17/17 checks; concurrent recall 20/20 |
| `scripts/e2e_lifecycle.py` final release | 21/21 checks (crash recovery, background subagents, image/attachments, observability) |
| `scripts/e2e_desktop.py` on private Xvfb :9 | **7 PASS / 0 FAIL** (CLI↔desktop drafts/sync/context equivalence) |
| `scripts/e2e_desktop_approval.py` on private Xvfb :9 | **11 PASS / 0 FAIL** (approval approve/deny/close/escape/restart + drafts/tokens) |
| `scripts/e2e_desktop_timeout.py` live 120s approval TTL on private Xvfb | **3 PASS / 0 FAIL** (pending no write, real ~119s expiry denied + audit, UI responsive after) |

## Release hashes

```
d89008eaf73eceece0f49b7369996ed04fbc7584a0a9faade15dfc34ca6c1add  target/release/harness
dc35266713051058d43bfaa6a07c776405e962a171721c5db9854a8ae9675fa4  target/release/harness-ui
1f35bf2de1639ecd146a30517f52f227b77f74647ee46bd55c9e1160358bc736  target/release/mcp-ide
159dcdabc305ccd38e2e44b7d93307f03406618262ed040413cf452e7e74c528  ~/.local/bin/harness (untouched)
```

## Blocked / unverified (reported separately)

- Live external vision/cloud provider calls were not used; actual outbound
  multimodal payloads were verified against loopback OpenAI-compatible fixtures.
- Interactive desktop checks were run on isolated private Xvfb displays using the
  bundled Xvfb binary in this environment (no active desktop was driven). All
  7 sync, 11 approval/draft and live 120-second approval timeout checks passed.
- `read_image` / image errors contain bounded diagnostics and never log Base64 or raw
  image bytes; no rejected bytes are forwarded or retained in model projection.
