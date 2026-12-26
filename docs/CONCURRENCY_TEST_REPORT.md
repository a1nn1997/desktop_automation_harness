# Concurrency Test Report

## Scope and fixtures

All concurrency tests use disposable temp directories and loopback fake providers. Cross-process tests spawn actual CLI child processes; synchronization is enforced by a `tokio::sync::Barrier` inside the fake provider so all writer model requests are in flight concurrently before any response commits.

## Results

| Test | Initial condition | Post-fix result |
|---|---|---|
| Two simultaneous CLI writers (`two_simultaneous_cli_writers_preserve_both_turns`) | Pre-fix: both prove requests reached provider, one newly submitted turn missing (4/5 trials; deterministic under barrier) | **Pass**: both exit 0; 6 messages (seed + 2 turns); both prompts/replies exactly once; revision 10; export matches disk |
| Ten simultaneous CLI writers (`ten_simultaneous_cli_writers_preserve_all_turns`) | Pre-fix: would lose most turns; also exposed fixed-temp startup race on `agent_presets.json` | **Pass**: all 10 turns preserved; 22 messages; unique IDs; monotonic event seq; revision 34; all exit 0 |
| 100 concurrent store transactions (`one_hundred_concurrent_store_transactions_merge_without_loss`) | Multiple independent `SessionStore` instances concurrently append 100 events | **Pass**: 100 unique events, monotonic seq, unique event IDs, revision 101 |
| Independent sessions (`independent_sessions_do_not_interfere_under_concurrency`) | Two sessions, four store instances, 40 interleaved events | **Pass**: 20 events each, side isolation, revision 21 each, disjoint event IDs |
| Concurrent export (`concurrent_export_and_fork_snapshots_are_atomic_and_consistent`) | Eight exports while two writers in flight | **Pass**: every export parses, shows complete committed snapshots (2–6 messages), revision grows, no corruption |
| Concurrent fork (`concurrent_export_and_fork_snapshots_are_atomic_and_consistent`) | `--fork-session` run while writers active | **Pass**: fork succeeds, unique child ID, copies valid snapshot + own turn, source retains all 6 messages |
| Concurrent cancellation race (`concurrent_abort_and_finalize_produce_one_terminal_outcome`) | Two stores race `finalize_turn` vs `abort_turn` across 8 reservations | **Pass**: exactly one terminal event (`turn_completed` OR abort event), no both; finalize loser gets explicit `session conflict`; aborted turn leaves no messages; abort after finalize idempotent |
| Process kill during inference (`process_killed_after_reservation_recovers_on_restart`) | Child killed after durable reservation while provider sleeps | **Pass**: restart succeeds; interrupted reserved user remains valid; new turn persists; unique IDs; export valid |
| Orphan temp / interrupted write (`interrupted_write_temp_files_are_ignored_and_main_record_recovers`) | Partial `.tmp` left next to committed session; also truncated committed JSON probe | **Pass**: orphan ignored; committed record intact; corrupted committed record returns explicit error |
| Desktop + CLI (`desktop_store_and_cli_writer_merge_concurrent_turns`) | In-test shared `SessionStore` finalizes while CLI child runs | **Pass**: all 3 turns preserved once; 6 messages; no lost/duplicate |
| Duplicate operation ID / stale reservation (`duplicate_operation_ids_and_stale_reservations_are_rejected_explicitly`) | Same op ID reused; conversation replaced after reservation | **Pass**: duplicate rejected before second reservation; finalize/abort idempotent; stale finalize rejected explicitly; newer replacement preserved |
| Read-only persistence failure (`legacy_session_migration_and_read_only_persistence_failure_are_safe`) | Sessions dir chmod 0555 | **Pass**: append returns Err; revision/messages unchanged; legacy migration separate assertions pass |

## Timing / deadlock notes

- Full `tests/cli_reliability.rs` (14 tests including 2- and 10-child concurrent runs, barrier provider, 100-task stress, process kill, race loops) completes in **~1.4–1.5 s** in debug test runs; no deadlock or timeout observed.
- Locks are held only for short local JSON transactions; no file/process lock is held across model inference or tool execution.
- `flock` locks are released automatically on process termination; lock files remain harmless advisory files.
- Failure discovered and fixed during concurrency implementation: fixed `.tmp` names in `save_json` and management stores caused `renaming ... No such file or directory` under 10 concurrent processes. All fixed temp paths were replaced with process/thread-unique atomic writers; re-run of ten-writer test passed.
- Failure discovered and fixed during test setup: initial revision assertions omitted independent checkpoint-event commits; tests now assert `4 + 3*n` for n concurrent writers (seed reservation/finalize + checkpoint and each writer's begin/checkpoint/finalize).

## Residual concurrency limitations

- Cross-process coordination uses Unix advisory `flock`; non-Unix fallback is process-local only (Linux primary platform).
- Multi-file stores outside sessions (projects/work/etc.) now use unique atomic writes but do not all provide cross-process read-modify-write locking; concurrent edits to those management stores can still last-writer-win.
- If a process crashes after reserving a turn and before finalizing/aborting, the reserved user message + `turn_started` event remain as a recoverable orphan; recovery currently preserves it rather than automatically deleting/continuing it.
- External tool effects already started before cancellation/kill are not transactional/compensated by session persistence.
