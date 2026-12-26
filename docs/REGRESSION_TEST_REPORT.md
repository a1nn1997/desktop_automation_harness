# Regression Test Report

## External test files

`harness_check.py`, `edges.py`, and `harness_extended.py` were searched for in the workspace and are not present in this checkout. Historical baseline counts (42 checks / 22 passed) are preserved as historical context only; they were not re-run as external scripts. Equivalent scenarios were converted into native Rust tests using disposable temp workspaces, loopback OpenAI-compatible provider fixtures and controlled child processes.

## Existing suite preservation

All previously passing tests remain enabled and passing (no tests disabled or weakened). One legacy REPL script adjustment from the earlier phase remains: it explicitly switches out of Plan mode before intentional test mutations and asserts that transition.

| Suite | Count | Result |
|---|---|---|
| Library unit tests (`src/lib.rs`) | 107 | Pass |
| `tests/audit_regressions.rs` | 12 | Pass |
| `tests/chat_agent.rs` | 5 | Pass |
| `tests/cli_reliability.rs` (new this phase) | 14 | Pass |
| `tests/enterprise_controls.rs` | 2 | Pass |
| `tests/freefall_proxy.rs` | 3 | Pass |
| `tests/harness_cli.rs` | 9 | Pass |
| `tests/http_and_web.rs` | 2 | Pass |
| `tests/mcp_stdio.rs` | 4 | Pass |
| **Total** | **158** | **158 passed, 0 failed** |

The same 158 tests pass with `--no-default-features` (headless build).

## New native CLI reliability tests (`tests/cli_reliability.rs`)

| Test | BUG / scenario | Verified assertions |
|---|---|---|
| `two_simultaneous_cli_writers_preserve_both_turns` | BUG-08 | Two child CLI processes overlap at provider barrier; both exit 0; 6 messages preserved; both user prompts and replies exactly once; unique IDs; monotonic seq; unique operation IDs; revision 10; export matches disk |
| `ten_simultaneous_cli_writers_preserve_all_turns` | BUG-08 | Ten child CLI processes with barrier; all replies and prompts preserved exactly once; 22 messages; unique IDs/events; revision 34; export consistent |
| `one_hundred_concurrent_store_transactions_merge_without_loss` | BUG-08 load/concurrency | 100 concurrent events across 10 independent `SessionStore` instances; all 100 indices present once; unique event IDs; monotonic seq; revision 101 |
| `independent_sessions_do_not_interfere_under_concurrency` | BUG-08 isolation | 40 concurrent events across two sessions from four store instances; each session has only its own 20 events, revision 21, disjoint event IDs |
| `duplicate_operation_ids_and_stale_reservations_are_rejected_explicitly` | BUG-08 idempotency/conflict | Duplicate `op-duplicate` rejected before second reservation/message; repeated finalize idempotent (same assistant ID, no duplicates); abort after commit no-op; stale reservation after conversation replacement rejected with `session conflict`, newer history preserved |
| `concurrent_export_and_fork_snapshots_are_atomic_and_consistent` | BUG-08 export/fork | Eight concurrent exports parse and show bounded complete committed message sets while two writers run; concurrent fork succeeds with valid copied+own messages; final source preserves all 6 messages |
| `concurrent_abort_and_finalize_produce_one_terminal_outcome` | BUG-08 cancellation race | Eight races between two stores: either finalize wins with exactly one `turn_completed` and assistant message, or abort wins with one terminal error event and zero turn messages; loser fails explicitly if abort won; abort after finalize idempotent |
| `process_killed_after_reservation_recovers_on_restart` | BUG-08 crash recovery | Child killed while provider hangs after durable reservation; restart CLI appends another turn successfully; reserved interrupted user remains valid; no duplicate IDs; export parses |
| `interrupted_write_temp_files_are_ignored_and_main_record_recovers` | BUG-08 crash/corruption | Orphan partial `.tmp` ignored; committed record loads; truncated committed JSON produces explicit error rather than silent stale data |
| `legacy_session_migration_and_read_only_persistence_failure_are_safe` | BUG-08 migration/persistence | Legacy record without IDs/revision/usage/unique seq normalized on read and persisted with IDs/revision/seq after append; read-only directory fails explicitly leaving previous revision/messages intact (skips when root) |
| `desktop_store_and_cli_writer_merge_concurrent_turns` | BUG-08 CLI+desktop | In-test shared `SessionStore` (desktop-shaped) reserves and finalizes its turn while CLI child runs; all 6 messages preserved once |
| `truncated_provider_response_is_incomplete_nonzero_and_never_executes_tools` | BUG-09 | `length` → exit 1 `error_output_truncated`/`output_truncated`, partial `PARTIAL`, raw `length`; partial persisted; missing finish → `unknown_termination`; interrupted stream → `error_interrupted_stream`; content filter → `error_content_filtered`; truncated tool response (`length` + tool call) executes nothing; truncated tool arguments fail `invalid_tool_arguments` no file; non-stream `deepseek_chat` truncation fails |
| `empty_model_responses_retry_boundedly_then_fail_structured` | BUG-10 | Empty text, whitespace-only, null content each make exactly 2 provider attempts (one bounded retry), exit 1 `error_empty_response`/`empty_response`, empty answer, no dangling session messages; empty choices/missing message fail with parse context; empty non-stream `deepseek_chat` fails |
| `provider_http_error_statuses_and_malformed_json_exit_nonzero_with_structured_errors` | BUG-05/HTTP edges | HTTP 400/401/403/404/429/500/503 all exit 1 with structured result containing status; malformed JSON exits 1 with parsing context |
| (unit tests in `src/tools/harness.rs`) | BUG-09/10 | Finish-reason alias normalization for all enum variants including unknown/missing; parser rejects empty choices/missing message/unsupported content/bad tool calls; preserves multimodal text parts and valid tool-only responses; `validate_single_completion` rejects empty/truncated and accepts tool-only |

## Edge-case coverage mapping from the prompt

- Concurrency: two/ten simultaneous writers, 100 concurrent store transactions, independent sessions, concurrent export, concurrent fork, abort/finalize race, duplicate operation IDs, cancelled UI/turn stale events, deadlock-free fast completion.
- Persistence: read-only directory failure, orphan temp interruption, corrupt/truncated JSON, restart after killed process, legacy migration, duplicate recovery/idempotent finalize, unique atomic temp writer across management stores.
- Provider: HTTP 400/401/403/404/429/500/503, malformed JSON, missing fields, empty choices/assistant/whitespace/null, partial tool calls, invalid tool arguments, `length` truncation, missing/unknown finish reason, interrupted stream, content filter, cancellation (existing `chat_agent` tests), valid tool-only and multimodal.
- CLI: Unicode/multiline/large stdin and attachments, missing/multiple attachments, invalid flags, JSON/stream JSON parsing remain in existing `audit_regressions`/`harness_cli`; malformed provider JSON and HTTP status tests added.
- Permissions: readOnly create/overwrite denial, plan mutation, invalid mode, approval expiry/revocation/revalidation, nested/unknown tools, subagent inherited registry authorization, workspace boundaries — see `PERMISSION_MATRIX.md`.
- Agent runtime: async launch acknowledgement, agent failure/cancel, budget exhaustion (`max_tests`), checkpoint restore, compaction failure fallback remain covered by existing tests.

## Unverified / not executed

- External Python regression scripts were absent; no claim they were executed.
- Interactive desktop graphical click-through (egui modal/buttons) is compiled/inspected and engine-tested, not GUI-automated.
- Real cloud providers, live OpenCode/Freefall hardware, audio/voice, load/soak/performance p95 benchmarks were not executed; loopback/disposable fixtures only.
