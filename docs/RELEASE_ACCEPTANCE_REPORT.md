# Release Acceptance Report — Harness CLI Reliability Phase

## 1. Build and environment identity

- Workspace: `<repo>` (not a Git repository; no commit hash available).
- Package: `mcp-ide` version `0.1.0`, edition 2021, default feature `ui`.
- Candidate release binary: `target/release/harness` (version `harness 0.1.0`, 26,811,512 bytes, mode 775).
- Candidate `harness` SHA-256: `ba9f92012678e3fb47395b5df67f5b8378d39e052124e4489b3b42a3df05c62e`.
- Companion release binaries: `mcp-ide` SHA-256 `506d0bbaca94d02dba1fa5b67895aa78d678733b6a6878a87b409acc8d6c49a0`; `harness-ui` SHA-256 `4c8e5037d2bce7283cd5526eaaecd60ad33d3cba60dc38d8cb3b4aa8cbe63e60`.
- **Installed production binary unchanged:** `~/.local/bin/harness` remains SHA-256 `159dcdabc305ccd38e2e44b7d93307f03406618262ed040413cf452e7e74c528`, size 25,444,008, mode 755, mtime 2026-12-20 12:13:27; no install/publish/deploy action was performed.

## 2. Quality gate results

| Command / gate | Result | Evidence |
|---|---|---|
| `cargo metadata --no-deps --format-version 1` | Pass | `mcp-ide 0.1.0`, edition 2021, targets lib + 3 bins + tests; default features `ui` |
| `cargo fmt --all -- --check` | Pass | Clean after `cargo fmt --all` |
| `cargo check --workspace` / `--all-targets` | Pass | Finished with no errors |
| `cargo test --workspace` (default `ui` feature) | **158 passed, 0 failed** | lib 107, audit_regressions 12, chat_agent 5, cli_reliability 14, enterprise_controls 2, freefall_proxy 3, harness_cli 9, http_and_web 2, mcp_stdio 4; bins/doc 0 |
| `cargo test --no-default-features` | **158 passed, 0 failed** | Headless build full suite pass |
| `cargo clippy --workspace --all-targets` | Pass; **0 errors**, 61 style warnings | Warnings are pre-existing style lints; no error diagnostics |
| `cargo build --release` | Pass | 173.00 s wall, 2,156,056 KB (~2.06 GiB) peak build RSS on reference host |
| `cargo test --release --test cli_reliability -- --test-threads=1` | **14 passed, 0 failed** | Executed against actual release-built `target/release/harness` |
| Existing release fixture smoke (previous audit scenarios) | **12/12 passed** | Permission denials/audit, valid read, invalid/conflicting policy, acceptEdits, piped stdin/clean JSON, fork stderr notice, max-turns exit, missing attachment zero provider calls, checkpoint rollback, hooks trust/deny/diagnostics |
| Candidate startup (`target/release/harness --version`, 10 runs) | min 1.67 ms / median 2.13 ms / mean 2.16 ms / max 2.61 ms | Executable-only reference host observation; not full UI cold start |

### Test deltas

- Previous phase log composition: 105 lib + 12 audit_regressions + 5 chat_agent + 2 enterprise_controls + 3 freefall_proxy + 9 harness_cli + 2 http_and_web + 4 mcp_stdio = **142 tests, 0 failed** (an earlier narrative summary mistakenly said 145; the logged suite output totals 142 and is corrected here).
- This phase adds **16 tests**: 2 library unit tests (107 vs 105) and 14 integration tests in `tests/cli_reliability.rs`.
- Current authoritative total: **158 passed, 0 failed** (107 + 12 + 5 + 14 + 2 + 3 + 9 + 2 + 4 = 158), identical in default and `--no-default-features` runs.
- No existing test was disabled or weakened; all prior suites pass.

## 3. Definition-of-done assessment

| Condition | Status | Evidence |
|---|---|---|
| All ten confirmed defects addressed | **Met** | BUG-01..07 preserved and re-verified; BUG-08/09/10 fixed; `docs/BUG_FIX_REPORT.md` |
| All 42 baseline checks passing | **Native equivalent verified; external scripts absent** | `harness_check.py`, `edges.py`, `harness_extended.py` not present in checkout; scenarios converted to 158 native tests and loopback/child-process fixtures. No unexecuted external script was counted as passed. |
| No previously passing tests regressed | **Met** | All prior test suites pass in both feature sets |
| Zero lost acknowledged session messages | **Met in tested concurrency cases** | 2 writers, 10 writers, 100 concurrent store transactions, independent sessions, desktop+CLI merge, export/fork race, killed process restart all pass |
| Zero unauthorized workspace mutations | **Met** | Restricted modes deny before effects; ORIGINAL preserved; no probe files; approval/denials audited |
| Zero false completion reports in tested cases | **Met** | `length`/missing finish/interrupted/content filter/empty/null/whitespace/invalid shapes all exit 1 with explicit incomplete/error outcomes; valid tool-only/multimodal preserved |
| Valid JSON and streaming JSON output | **Met** | Existing JSON/NDJSON fork/result tests plus new structured error JSON parsing pass; one terminal result document |
| Correct process exit status | **Met** | Max turns, HTTP 400/401/403/404/429/500/503, malformed JSON, empty/truncated responses all exit 1; success exits 0 |
| Successful Rust release build | **Met** | Full `cargo build --release` pass; release reliability tests pass |
| Native regression coverage implemented | **Met** | 14 new integration tests + 2 unit tests; all prior regressions preserved |
| Concurrency and recovery independently verified | **Met** | Barrier provider multi-process tests, 100-store stress, kill/restart, orphan temp, read-only failure, duplicate/stale operation tests |
| Final engineering report generated | **Met** | This report plus 8 mandatory companion docs under `docs/` |

## 4. Mandatory deliverables for this phase

- `docs/ROOT_CAUSE_ANALYSIS.md`
- `docs/BUG_FIX_REPORT.md`
- `docs/REGRESSION_TEST_REPORT.md`
- `docs/CONCURRENCY_TEST_REPORT.md`
- `docs/PERMISSION_MATRIX.md`
- `docs/SESSION_PERSISTENCE_DESIGN.md`
- `docs/PROVIDER_ERROR_HANDLING.md`
- `docs/BEFORE_AFTER_COMPARISON.md`
- `docs/RELEASE_ACCEPTANCE_REPORT.md`

## 5. Remaining risks and genuine limitations

- External Python baseline scripts (`harness_check.py`, `edges.py`, `harness_extended.py`) are absent from the repository; historical 42-check results remain historical context and were replaced by native Rust regression coverage, not claimed as re-executed scripts.
- `flock` cross-process locking is Unix-specific; non-Unix fallback is process-local only. Primary platform is Linux.
- Management JSON stores outside sessions use unique atomic writers (fixing shared-temp races) but not full cross-process read-modify-write transaction locking; simultaneous edits to the same non-session management store can still be last-writer-wins.
- A process killed after reserving a session turn but before finalize/abort leaves a recoverable reserved user message/`turn_started` event; restart is safe and other writers merge, but automatic orphan-turn reconciliation is future work.
- Automatic continuation of truncated model output is not performed; partial output is preserved with an explicit incomplete outcome and nonzero exit so the caller can decide.
- Interactive desktop GUI click-through, real cloud-provider credentials, live OpenCode/Freefall/desktop automation, voice/audio and load/soak/p95 performance tests were not executed in this phase (headless environment and no external STT/TTS engine); no such success is claimed.
- Candidate executable has **not** replaced `~/.local/bin/harness`; explicit release authorization is required for installation.
