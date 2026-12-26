# Test Results — Phase 2 (UI Governance, Cancellation, Hooks, Session Usage)

## Environment

- Source root: `<repo>` (not a Git repository; no commit hash).
- Package `mcp-ide 0.1.0`, edition 2021, targets lib + `harness`/`mcp-ide`/`harness-ui`.
- All tests used disposable tempfile workspaces and loopback fake OpenAI-compatible providers; no real user sessions/data/credentials and no install over the production binary.

## Commands executed

| Command | Result | Summary |
|---|---|---|
| `cargo metadata --no-deps --format-version 1` | Pass | `mcp-ide 0.1.0`, edition 2021, default feature `ui`; test targets include `enterprise_controls` |
| `cargo fmt --all -- --check` | Pass | formatted cleanly |
| `cargo check --workspace --all-targets` | Pass | finished with no errors |
| `cargo test --workspace` | **142 passed, 0 failed** | lib 105; audit_regressions 12; chat_agent 5; enterprise_controls 2; freefall_proxy 3; harness_cli 9; http_and_web 2; mcp_stdio 4; bins/doc 0 |
| `cargo test --no-default-features` | **142 passed, 0 failed** | same counts without desktop UI feature |
| `cargo clippy --workspace --all-targets` | Pass (no errors) | 61 style warnings (collapsible branches, argument-count, etc.); zero error diagnostics |
| `cargo build --release` | Pass | all release binaries built in 180.83 s wall / ~2.03 GiB peak RSS (final source; `harness`, `mcp-ide`, `harness-ui`); candidate not installed |
| Manual release fixture smoke | **12/12 cases passed** | final `target/release/harness`, disposable workspace/config/loopback provider; summary `/tmp/opencode/manual-candidate-evidence-final.json` |

## New / changed regression coverage this phase

| Area | Test(s) | Key assertions |
|---|---|---|
| Approval engine | `approval::tests::validates_exact_scope_identity_and_expiry` | exact ID/scope, denial reason, forged request ID invalid, expired decision, future timestamp invalid, audit excludes argument values |
| Approval registry gate | `enterprise_controls::approval_gate_requires_scoped_decision_and_revalidates_before_execution` | approval executes one action; read does not prompt; forged ID denied; explicit denial has no side effect; concurrent mode switch to ReadOnly revalidated; unique IDs; audit events and no value logging |
| Approval timeout/legacy | `enterprise_controls::approval_timeout_denies_without_side_effect_and_legacy_default_still_works` | missing handler preserves CLI legacy; attached handler timeout denies within TTL, no file, `approval_expired` audit |
| UI permission mapping | `permission::tests::ui_permission_mapping_and_plan_override_are_deterministic` | Read Only -> `ReadOnly`; Workspace Write -> `AcceptEdits`; Ask Every Time -> `Default`; Plan mode overrides; ReadOnly denial |
| Streaming cancellation | `chat_agent::cancellation_aborts_delayed_stream_quickly_and_rolls_back_turn` | 5 s delayed SSE stream cancel at 150 ms returns <2 s, stop_reason cancelled, no late delta, empty message history |
| Between-tool cancellation | `chat_agent::cancellation_between_tool_calls_prevents_subsequent_mutation` | first slow tool completes, second mutate tool never executes, marker absent, messages rolled back |
| Session usage persistence | `audit_regressions::session_reopen_preserves_token_usage_and_metadata` | new process resume accumulates tokens/requests/turns; stored JSON usage matches; `/usage` after restart shows 6 tokens/2 turns |
| Extended hooks parsing | `hooks::tests::parses_all_supported_lifecycle_events` | all 10 events parse/round-trip; unknown rejected |
| Existing audit regressions | `tests/audit_regressions.rs` (12 tests) | permission, stdin, fork, max turns, attachments, checkpoints, hooks, session usage; all pass |
| MCP regression | `tests/mcp_stdio.rs` (4 tests) | read-only MCP denial/audit, async agent fork lifecycle, stdio transport |

## Skipped / blocked / unexecuted tests (not counted as passed)

- **Interactive desktop GUI click-through** (egui window, approval modal buttons, Retry button click, cancel button visual state, resize/high-DPI/accessibility): **not executed** in this headless run; source compiles and policy/modal wiring inspected. Needs graphical/automation harness.
- **Voice/audio** (microphone capture, VAD, Whisper/ONNX STT, TTS, barge-in, meeting diarization): **blocked** — no STT/TTS engine installed (`espeak`, `piper`, `whisper`, `vosk` absent); not implemented.
- **Real cloud providers** (OpenAI/Anthropic/Gemini/DeepSeek cloud credentials): not used; loopback OpenAI-compatible server only. Provider failure tested with synthetic HTTP 500.
- **Live OpenCode/Freefall/desktop automation**: not used; scripted local worker and disabled loopback config used. No real input automation or emergency-stop hardware test.
- **Performance/load/soak/backup-restore/DR**: no benchmark harness or long-duration runs executed; p95 latency targets remain unverified.
- **Enterprise identity/SSO/multi-tenant security tests**: features not implemented yet; no tests claimed.

## Test quality rules followed

- Existing passing tests preserved; only one legacy REPL script was adjusted to exit Plan mode before intentional workspace mutations (`/init`, `/loop`, shell escape) and assert the mode transition.
- Positive and negative controls included per defect (allowed read/write vs denied; approved vs denied/timeout/forged; cancellation with markers and timing).
- Filesystem side effects checked (probe markers absent/present), provider call counts checked (zero on preflight errors), stdout JSON/NDJSON parsed, exit codes asserted.
- No unexecuted test counted as passed.


## Phase 3 reliability update

See `docs/RELEASE_ACCEPTANCE_REPORT.md` and `docs/REGRESSION_TEST_REPORT.md`: final suite **158 passed / 0 failed** in both `cargo test --workspace` and `cargo test --no-default-features`, clippy 0 errors / 61 style warnings, full release build passed (173.00 s), release-built `cli_reliability` 14/14 passed, prior audit fixture 12/12 passed.
