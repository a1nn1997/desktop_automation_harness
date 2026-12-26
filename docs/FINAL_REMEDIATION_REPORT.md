# Final remediation report (MSG-01, IMG-01, MEM-22, ERR-01)

**Date:** 2026-12-20  
**Workspace:** `<repo>` (not a Git repository; no commit hash)  
**Package:** `mcp-ide` v0.1.0 — binaries `harness`, `mcp-ide`, `harness-ui` (default feature `ui`)  
**Install policy:** nothing installed or deployed. Installed `~/.local/bin/harness` remains untouched.

## Release candidate identity

| Artifact | SHA-256 |
|---|---|
| `target/release/harness` | `21bf67f91108b88dd62530d48839e38178683de8c3021a03c762b24cd3f020df` |
| `target/release/mcp-ide` | `ef6d4a9c8a5ccc3907ee85ac3a0f438a5a8f4125f133ce1d244e9ee08a3e8dbd` |
| `target/release/harness-ui` | `eb150ae01964237f7b5e0e972eb2d8e9497d664380e087b18596d11dd2749948` |
| Installed `~/.local/bin/harness` (untouched) | `159dcdabc305ccd38e2e44b7d93307f03406618262ed040413cf452e7e74c528` |

## Reproduction before changing code

The reported defects were reproduced against the previous release candidate
`target/release/harness` SHA-256 `67ef525380b6c58ff377289f17ebe0f76b5595a106f0becd3a8491294c567358`.
Reproduction transcript: `/tmp/opencode/repro_before2.log` (script:
`/tmp/opencode/repro_before.py`).

| ID | Before evidence |
|---|---|
| MSG-01 | A `session_send_message` tool call wrote `QUEUED_CROSS_SESSION_MARKER` into the target `inbox` (`delivered:false`), but the next target turn's provider request did **not** contain the marker and the inbox entry remained queued. |
| IMG-01 | `read_image` returned only the text `Image pixel.png (image/png, 68 bytes)` in the next model request; `image_url` and base64 image bytes were absent. Image validation also trusted `.png` extensions and did not parse dimensions. |
| MEM-22 | Native compaction of `Use pgloader for the bulk copy.` followed by `Correction: do not use pgloader ... tools/copy_tables.py ...` retained the superseded `Use pgloader for the bulk copy.` as an active request and lost/misplaced the correction (truncated middle in a small checkpoint). |
| ERR-01 | A real `@deepseek-ai` v0.3.0-rc.4 DSH compaction against a 401 endpoint reported only `DSH compaction failed [summary]: manual compaction could not produce a smaller summary`; the underlying `Incorrect API key provided`, HTTP 401 and provider code were absent, and there was no authentication/ineffective-summarization distinction. |

## Fixes

### MSG-01 — reliable cross-session message delivery

**Files:** `src/sessions.rs`, `src/chat.rs`, `src/repl.rs`, `src/ui_layer.rs`.

- Durable inbox entries have stable `id`s (legacy records are normalized on read).
- `SessionStore::claim_inbox(session_id, operation_id)` claims undelivered entries under the
  existing cross-process session lock with `claimed_by`, `claimed_pid` and `claimed_at`.
  Concurrent turns see an active claim and receive nothing; stale claims are recovered when
  their owner turn is terminal/invalid or the claiming process is no longer alive.
- Shared `ChatSession::send` (used by CLI and desktop UI) binds to the session store and
  claims pending inbox entries while constructing the model conversation projection.
  Each queued message becomes a clearly framed user-role context message before the new
  user input, so it reaches the next model request. Claims are released inside `ChatSession`
  when a turn errors/cancels/empties, and by `abort_turn`.
- `finalize_turn` acknowledges delivery only when the turn outcome is `completed`, removing
  claimed entries and writing `session_message_delivered` events in the same atomic session
  transaction. Incomplete/provider-error finalizations release claims without acknowledging.
  Cancellation, killed writers, and restarted stores preserve the queued message exactly once.
- CLI/REPL, desktop `send_chat`, and co-work sessions bind the shared store before sending.

**Tests/evidence:**
- `src/sessions.rs`/`tests/final_remediation.rs`:
  `inbox_claims_are_exclusive_ack_only_on_success_and_survive_restart`,
  `chat_session_delivers_queued_message_once_and_releases_on_cancellation`.
- `src/ui_layer.rs`:
  `desktop_chat_delivers_queued_cross_session_message_once_and_acks_on_success` (real `IdeApp::send_chat` path).
- `scripts/e2e_remediation.py` against final release: CLI tool-to-inbox delivery,
  CLI-to-CLI next request once, acknowledgement after success, killed-turn/restart recovery,
  concurrent turns no duplicate, failed turn preserves pending message and later succeeds.
  All checks pass. Shared UI/store/session code is used by CLI-to-UI and UI-to-CLI paths.

### IMG-01 — real multimodal `read_image`

**Files:** `src/tools/fs_dsh.rs`, `src/chat.rs`, `src/tools/harness.rs`, `src/config.rs`,
`src/context.rs`.

- `read_image` now validates actual image bytes, never file extensions: PNG signature/IHDR,
  JPEG SOF dimensions, GIF header dimensions and WebP VP8/VP8L/VP8X dimensions.
- Validation rejects unsupported/truncated/forged formats, dimensions over `16384` px per
  axis, over `64,000,000` pixels (about `256 MiB` decoded RGBA memory), and files over
  `20 MiB`. Tool output reports the validated MIME and `WxH` dimensions.
- For vision-capable models the chat tool loop preserves `Content::Image` bytes and emits an
  OpenAI-compatible multimodal user message with actual
  `{"type":"image_url","image_url":{"url":"data:<mime>;base64,<data>"}}` content parts
  immediately after the tool result. Text-only/unknown models receive no image bytes; the
  tool result includes an explicit actionable explanation and `harness.vision_capable=true`
  hint.
- Vision capability: explicit `harness.vision_capable` (or `HARNESS_VISION_CAPABLE` /
  `HARNESS_VISION`) overrides a conservative model-family classifier (e.g. `vision`, `vl`,
  `gpt-4o`, `claude-3/4`, `gemini`, `llava`, `pixtral`, `internvl`, `gemma3`).
- Native/DSH summary extraction omits base64 image payloads from summary inputs instead of
  serializing raw image data.

**Tests/evidence:**
- `src/tools/fs_dsh.rs`: `glob_search_and_read_image`,
  `read_image_validates_formats_dimensions_and_memory_limits` (PNG/JPEG/GIF/WebP valid
  headers, forged `.png`, per-axis and decoded-memory limit rejection).
- `tests/final_remediation.rs`:
  `read_image_sends_actual_multimodal_payload_to_vision_model_and_explains_unsupported`
  verifies the actual outbound request body contains exactly the base64 image data URL and
  that unsupported models get no image bytes but an explicit notice.
- `scripts/e2e_remediation.py` release checks: actual `image_url` bytes in provider request,
  unsupported model explicit handling, invalid format and oversized dimensions rejected.

### MEM-22 — chronological correction resolution during compaction

**Files:** `src/context.rs`.

- Native summarization now extracts chronological sentences with role authority,
  instruction/correction markers, technical tokens and provenance (`[#seq ...]`).
- Later explicit corrections supersede earlier conflicting instructions of equal or lower
  authority when they target/share a distinctive instruction token, replace a file/path
  target, or say `... instead`. Superseded statements are removed from active buckets and
  path lists; the correction records `supersedes #N` provenance and keeps its own source
  range. Ordered extraction preserves the latest corrections.
- Native summary shrink now prioritizes corrections then goals/constraints instead of
  middle-truncating them away on small projections.
- Repeated compactions re-expand committed history behind earlier checkpoints, so
  corrections remain consistent across cycles; committed history is never deleted.

**Tests/evidence:**
- `src/context.rs`:
  `native_summary_later_corrections_supersede_prior_instructions_with_provenance`,
  `native_repeated_compactions_keep_latest_correction_and_provenance` (three cycles,
  supersession provenance, history retained, restored projection contains latest
  correction).
- `scripts/compaction_quality.py --backend native --runs 3`: **3/3 runs, 6/6 facts per run
  (18/18 total), `stale_instruction=False`**.
- `scripts/e2e_remediation.py`: three explicit compaction cycles + restart; provider request
  after restart contains `tools/final_copy.py` and `<compacted-summary>` and does not contain
  superseded active instructions.

### ERR-01 — provider error preservation, classification and redaction

**Files:** `src/tools/harness.rs`, `scripts/dsh_compaction_helper.mjs`, `src/context.rs`.

- Added `ProviderErrorKind` classifier (`authentication`, `timeout`, `connection`,
  `context_overflow`, `ineffective_summarization`, plus rate limit/invalid request/server/
  cancelled/unknown).
- `DeepSeekHarness` HTTP errors retain status, provider code and underlying provider message,
  now with classification labels and redaction. Reqwest timeout/connection failures are
  classified explicitly; SSE in-band provider errors are sanitized/classified; persisted
  turn-error session events inherit sanitized messages.
- Redaction removes configured API keys, environment keys, bearer/API-key/token patterns,
  `sk-...` credentials, URL userinfo, and sensitive content fragments/tokens echoed by a
  provider error, while retaining the useful underlying provider diagnostic.
- DSH helper extracts the full public-package `cause`/`AggregateError` chain,
  provider code, `failure.status` and message instead of the generic
  `ManualCompactionError("summary", ...)` wrapper. Rust receives `cause_code`,
  `cause_message`, `cause_chain` and `status`, classifies the underlying error, sanitizes it,
  and preserves HTTP status/provider code. Missing/empty/shrinking failures are classified
  as `ineffective_summarization` and fail closed with projection/history unchanged.

**Tests/evidence:**
- `tests/final_remediation.rs`:
  `provider_errors_preserve_underlying_detail_and_redact_secrets` (HTTP 401 auth with
  configured/body/prompt secrets, context overflow, timeout, connection refused, in-band SSE
  auth error) and
  `dsh_compaction_preserves_provider_error_redacts_and_rejects_ineffective_summary`
  (real installed DSH packages: 401 cause preserved/redacted/classified, projection and
  history unchanged; oversized summary fails closed as ineffective summarization).
- `scripts/e2e_remediation.py` release checks: CLI JSON errors for auth/context overflow/
  timeout/connection; persisted event redaction; real DSH auth failure and ineffective
  summary checks.

## Quality gates and verification on final release

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Pass |
| `cargo check --workspace --all-targets` | Pass |
| `cargo test --workspace` | **228 passed, 0 failed** (lib 152; audit_regressions 12; chat_agent 5; cli_reliability 14; context_memory 6; enterprise_controls 2; final_remediation 7; freefall_proxy 3; harness_cli 9; http_and_web 2; mcp_stdio 4; session_reconciliation 12) |
| `cargo test --no-default-features` | **207 passed, 0 failed** (lib 131; same integration suites) |
| `cargo clippy --workspace --all-targets` | 0 errors; 71 warning lines recorded separately (style/pre-existing/duplicate lib/test reporting) |
| `cargo build --release` | Pass; candidate binaries built, not installed |
| Release targeted Rust tests (`final_remediation`, `context_memory`, `enterprise_controls`) | **15 passed, 0 failed** |
| `harness_check.py` (final release) | **16 PASS / 0 FAIL**, exit 0 |
| `edges.py` (final release) | **10 consecutive runs × 26 PASS = 260 PASS / 0 FAIL**; parallel resume preserved accepted turns **10/10** |
| Combined external CLI regression checks | **42/42 per run** (`harness_check` 16 + `edges` 26) |
| `scripts/e2e_remediation.py` | **29 PASS / 0 FAIL** (MSG/IMG/MEM/ERR release checks) |
| `scripts/e2e_memory.py --iterations 20` | **17/17 checks**, including **E2E-01 concurrent recall 20/20 iterations**, 100-turn compaction/repair/undo/isolation |
| `scripts/e2e_lifecycle.py` | **21/21 checks**, including crash recovery **200 random kills (137 acknowledged, 0 lost, 0 corrupt)**, four background subagent checks, image/attachment/observability checks |
| `scripts/compaction_quality.py --backend native --runs 3` | **3/3 runs, facts 18/18, stale_instruction 0** |
| `harness_extended.py` with MCP Python | exit 0; MCP 93 tools, async agent envelopes non-error, skill marker, rewind/redo, untrusted hook inert, HTTP_OK |
| Desktop approval expiration | `ui_layer::git_status_tests::desktop_approval_modal_expires_fail_closed_without_execution` and `enterprise_controls::approval_timeout_denies_without_side_effect_and_legacy_default_still_works` pass (modal expiry denies + audit, registry timeout 1s denies without side effect). |

All test logs are retained under `/tmp/opencode/final_*.log`, `/tmp/opencode/clippy_after2.log`,
`/tmp/opencode/e2e_remediation_debug*.log`, and `/tmp/opencode/cli-final-ZVUgWE`.

## Blocked / unverified items (separate from resolved defects)

1. **Live external vision/DeepSeek provider calls** — not used. Real multimodal payload
   verification uses a loopback OpenAI-compatible fixture capturing actual outbound HTTP
   JSON; model capability/validation is also tested for unsupported models. No cloud
   credentials or network provider calls were made.
2. **Real-model DSH compaction quality** — still unverified with a live model (previous
   `compaction_quality.py` blocker remains); deterministic native quality was verified 3/3.
   Real installed DSH packages were exercised for summary round-trip, restart/fork, auth
   failure, and ineffective-summary failure against loopback fixtures.
3. **Interactive desktop GUI click-through** — `Xvfb`/`xvfb-run` is not installed and the
   private display restriction forbids driving the active desktop. Desktop approval
   expiration is verified at the UI modal function and engine timeout layers; no new
   full-window click-through was performed in this remediation round.
4. **No global install / no commit** — candidate binaries remain in `target/release`; the
   production binary and installed desktop launcher were not modified. Workspace is not a
   Git repository, so no commit hash exists.

## Documentation

- `docs/FINAL_REMEDIATION_REPORT.md` (this report)
- `docs/REMAINING_DEFECTS.md` updated to mark these four open defects resolved.
- `scripts/e2e_remediation.py` reproducible release verification script.
