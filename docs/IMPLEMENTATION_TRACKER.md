# Implementation Tracker

Persistent working plan. Update after each milestone. Status: Done / In Progress / Pending / Blocked / Deferred.

| ID | Priority | Milestone / Acceptance Criteria | Status | Evidence / Notes |
|---|---|---|---|---|
| M0 | P0 | Baseline discovery: Cargo metadata, module inventory, installed vs source identity, existing tests, dependency graph | **Done** | `docs/BASELINE_AUDIT.md`; package `mcp-ide 0.1.0`, no Git repo; installed binary untouched |
| M1a | P0 | UI-01: single deterministic UI permission mapping; Read Only blocks writes; Plan override; restricted startup prefs cannot widen | **Done** | `effective_ui_mode` + unit test; UI `sync_registry_permission` wired in sidebar/settings/preset/load_prefs; registry enforcement tests |
| M1b | P0 | UI-02: native approval cards, scoped/expiring decisions, timeout/cancel/close fail closed, revalidation after approval, audit without values | **Done** | `src/approval.rs`, `ToolRegistry::call`, `IdeApp` handler + `approval_modal`, `tests/enterprise_controls.rs` 2 tests; legacy Default without handler preserved for CLI compatibility |
| M1c | P1 | UI-03: Environment/Git Retry refreshes repository status and never triggers Freefall registration | **Done** | `src/ui_layer/chat.rs` Retry now `refresh_review_summary`; Freefall reconnect remains explicit Plugins/Settings controls |
| M1d | P1 | UI-04: cooperative cancellation in provider streaming and tool loop; partial turn rollback; stale UI event rejection; one terminal cancelled state; durable session events | **Done** | `chat_stream_cancellable`, `ChatSession::send/run_turn`, UI `turn_id`/cancel filters; 2 cancellation tests in `tests/chat_agent.rs` |
| M1e | P1 | Additional: session usage counters persist/reopen/fork reset; extended lifecycle hook events (10); checkpoint/conversation rollback already complete | **Done** | `SessionRecord.usage` + `set_usage`, tests; `hooks.rs` 10 events + wiring; `usage` persistence integration test |
| M1f | P1 | Documentation: README updated for approvals, cancellation, extended hooks, usage persistence | **Done** | README updated; 16 required artifacts created under `docs/`; BUG_REPORT/TEST_RESULTS/FINAL report updated |
| M2 | P1 | Voice pipeline: capture, VAD, STT, TTS, barge-in, meeting transcription; local model/engine verification | **Blocked** | No STT/TTS engine installed; hardware/mic unverified. Requires dependency approval (cpal/whisper/ONNX/TTS) and audio fixtures. Do not fake |
| M3 | P1 | Enterprise identity/authorization (SSO/OIDC/SAML/SCIM/RBAC/ABAC/tenants), encrypted stores, egress policy | **Deferred (not implemented)** | Requires architectural decision on auth provider/DB; document in security architecture as gap |
| M4 | P2 | Memory/retrieval: ingestion/versioning, BM25+dense hybrid, permission-aware retrieval, citations, compaction archive guards | **Deferred** | Partial local memory/project docs and context estimate exist; no vector/BM25 index yet |
| M5 | P2 | Multimodal/research/data breadth: OCR/PDF/spreadsheets, image gen/edit, deep research orchestration, isolated data analysis | **Deferred** | Existing web tools, read_image, document tools, run_code foundations only |
| M6 | P2 | Enterprise persistence/service boundaries: SQLite/Postgres, queues, leases/fencing, outbox, observability/OTel, backup/DR | **Deferred** | HLD/LLD/ALGORITHMS proposals; JSON stores remain |
| M7 | P2 | Linux desktop GUI acceptance: interactive click-through, accessibility, tray/portal/scaling, screenshots | **Pending / Unverified** | UI compiles and policy/modal code inspected; no automated egui click-through in this phase |
| M8 | P0/P1 | Final verification: fmt, check, full tests with/without UI feature, clippy, release candidate build, manual smoke, update reports | **Done** | `cargo test --workspace` and `--no-default-features`: 142 passed / 0 failed each; fmt/check clean; clippy 0 errors / 61 style warnings; release build 180.83 s; manual release fixture 12/12; candidate SHA-256 `4031184b…076bf0`, installed binary untouched |

## Guardrails

- Never install over `~/.local/bin/harness` without explicit release authorization. Candidate stays under `target/`.
- Never weaken permission checks to satisfy tests.
- Mark blocked/unverified capabilities honestly; `docs/FINAL_ACCEPTANCE_REPORT.md` records open definition-of-done items.


## Phase 3 — Reliability fixes (BUG-08/09/10)

| ID | Priority | Acceptance Criteria | Status | Evidence |
|---|---|---|---|---|
| R1 | P0 | BUG-08 cross-process session concurrency, revisions, atomic persistence, reservation/idempotency, crash recovery, export/fork consistency | **Done** | `docs/SESSION_PERSISTENCE_DESIGN.md`, `docs/CONCURRENCY_TEST_REPORT.md`, 10 of 14 `cli_reliability` tests |
| R2 | P1 | BUG-09 typed provider termination, truncated/incomplete outputs nonzero and preserved, no incomplete tool execution, unified CLI/UI/MCP state | **Done** | `docs/PROVIDER_ERROR_HANDLING.md`, `truncated_provider_response_is_incomplete_nonzero_and_never_executes_tools`, unit alias/validation tests |
| R3 | P1 | BUG-10 empty/whitespace/null/missing/empty-choices validation, bounded retry, structured errors, valid tool-only/multimodal preserved | **Done** | `empty_model_responses_retry_boundedly_then_fail_structured`, parser unit tests |
| R4 | P1 | Shared JSON fixed-temp race removed; legacy session normalization; read-only persistence failure safe | **Done** | `write_text_atomic` migration, legacy/read-only test, ten-writer startup race eliminated |
| R5 | P0/P1 | Full Rust gates, release candidate build/test, manual prior-defect smoke, mandatory reliability docs | **Done** | `docs/RELEASE_ACCEPTANCE_REPORT.md`: 158 tests both feature sets, clippy 0 errors, release build 173 s, release cli reliability 14/14, prior fixture 12/12 |
