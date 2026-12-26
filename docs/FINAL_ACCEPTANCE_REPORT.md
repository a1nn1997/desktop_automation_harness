# Final acceptance: IMG-02 image integrity validation (2026-12-20)

**Recommendation:** release candidate accepted for IMG-02 and preserved prior fixes; no global install/deploy performed. Live external provider/model quality remains out of scope for this local verification (see `REMAINING_DEFECTS.md`).

## Fixed
| ID | Priority | Before | After |
|---|---|---|---|
| IMG-02 | P2 | `read_image` checked only signatures/header dimensions; an 81-byte 16×16 RGB PNG truncated to its first 33 bytes was accepted, Base64-encoded and forwarded to vision models as an `image_url` payload | Shared `src/image_validation.rs` performs content-first format detection, bounded read, structural chunk/frame validation and full PNG/JPEG/GIF/WebP decoding with explicit limits, checked arithmetic, cancellation, two-permit blocking pool and resource cleanup. Invalid bytes never reach provider requests or restored model context. Valid images still reach vision models; text-only models get `MODEL_VISION_UNSUPPORTED` with no bytes. |

## Evidence
- **Pre-fix reproduction:** `/tmp/opencode/repro_img02_before.log` — valid 81-byte PNG accepted (`image_parts=1`, `base64_forwarded=True`); 33-byte truncated PNG **also accepted and forwarded** (`image_parts=1`, `base64_forwarded=True`).
- **Post-fix reproduction:** `/tmp/opencode/repro_img02_after_release.log` — valid PNG accepted/forwarded; 33-byte truncated PNG rejected (`image_parts=0`, `base64_forwarded=False`).
- **Rust quality gates:** fmt check pass; workspace check pass; `cargo test --workspace` **261 passed, 0 failed**; `cargo test --no-default-features` **238 passed, 0 failed**; clippy **0 errors**, 68 style-warning lines recorded separately; release build pass.
- **Final release integration:** `scripts/e2e_image_validation.py` **32 PASS / 0 FAIL** (all positive formats incl. transparent/minimum/Unicode/spaces/progressive/lossy+lossless+animated WebP, all negative cases incl. 33-byte truncated PNG, empty, signature-only, no IDAT, corrupt IDAT, bad CRC, incomplete JPEG/GIF/WebP, non-image extension, unsupported BMP, dimensions, decoded memory, animated frame limits, missing/permission-denied, recovery, repeated long-lived MCP process memory/FD stability); `scripts/e2e_remediation.py` **35 PASS / 0 FAIL**; `harness_check.py` **16 PASS / 0 FAIL**; `edges.py` **26 PASS / 0 FAIL**; `scripts/e2e_memory.py --iterations 20` **17/17** with concurrent recall **20/20**; `scripts/e2e_lifecycle.py` **21/21** including 200-kill crash recovery; private Xvfb desktop checks: `e2e_desktop.py` **7/7**, `e2e_desktop_approval.py` **11/11**, live 120s `e2e_desktop_timeout.py` **3/3**.
- **New Rust coverage:** `src/image_validation.rs` 12 tests; `src/tools/fs_dsh.rs` 3 tests; `tests/final_remediation.rs` 8 tests; `ui_layer::git_status_tests::desktop_chat_rejects_truncated_image_and_valid_image_recovers`; prior MSG-01/IMG-01/MEM-22/ERR-01 tests preserved.
- **Deliverables:** `docs/IMG_02_ROOT_CAUSE.md`, `docs/IMAGE_VALIDATION_ARCHITECTURE.md`, `docs/IMAGE_VALIDATION_TEST_RESULTS.md`, `docs/REMAINING_DEFECTS.md`, `docs/ROLLBACK_GUIDE.md`.

## Release identity
```
d89008eaf73eceece0f49b7369996ed04fbc7584a0a9faade15dfc34ca6c1add  target/release/harness
dc35266713051058d43bfaa6a07c776405e962a171721c5db9854a8ae9675fa4  target/release/harness-ui
1f35bf2de1639ecd146a30517f52f227b77f74647ee46bd55c9e1160358bc736  target/release/mcp-ide
159dcdabc305ccd38e2e44b7d93307f03406618262ed040413cf452e7e74c528  ~/.local/bin/harness (untouched)
```
Workspace has baseline Git commit `b7ffbbd6d58e5c3210c975b866c07ae1a463fa70`; changes remain uncommitted. No binaries installed or deployed.

## Not verified / blocked
- Live external cloud/vision providers were not called; actual outbound multimodal payloads were verified against loopback OpenAI-compatible fixtures.
- Real-model DSH compaction quality remains unverified as in prior milestones; native deterministic quality and real public-package failure/round-trip tests pass.
- All requested local Rust, CLI, memory, lifecycle and private-Xvfb desktop checks passed.

---

# Final acceptance: milestone 2 (2026-12-20)

**Recommendation: accepted for a trial install, not for production.** Compaction quality with a real model has not been verified. Nothing is installed.

## Fixed
| ID | Before | Now |
|---|---|---|
| CLI-10 | A prompt plus an open, silent stdin pipe hung forever | Continues after 3 s with a note (`HARNESS_STDIN_TIMEOUT_MS`). Input that started is read to its end; a 60 s stall is an error, never a silent cut |
| UI-11 | Text in an unsent new chat was discarded | Each new chat has a temporary identity; parked drafts are listed in the sidebar. Memory only |
| UI-12 | Total output of a turn was labelled as the final response | `Turn 28 tok · total output 8 tok · final output 4 tok` |
| Permission | A configured "ask every time" was overridden by the saved desktop default, so files were edited without asking | Explicit config, environment or flag wins; the label shows the enforced mode |
| Subagents | `wait_agent` missed runs finished more than 5 s earlier; results could cross sessions; child processes outlived the app | Each result reaches its own conversation once; process groups are killed on exit |
| Images | Pruning replaced image data with an invalid image part | Replaced by text; the original stays in history |
| Crash files | A crash while saving left partial session or checkpoint files | Removed at the next start |

## Verified on this build
| Check | Result |
|---|---|
| Rust tests | 216 passed; 197 without the desktop feature |
| External CLI checks | 42 of 42 |
| Concurrent recall | 20 of 20 |
| Memory suite | 17 of 17 |
| Lifecycle suite | 21 of 21, two runs |
| Desktop approvals, drafts, permission | 11 of 11 |
| Desktop draft isolation and CLI sync | 7 of 7 |
| Random kills while saving | 184 interrupted writers: no acknowledged turn lost, no corrupt session |
| 5,000-turn session | 0.81 s per turn, 157 MB |
| Install and rollback script | Rehearsed in a temporary folder |

## Not verified
See `REMAINING_DEFECTS.md`.

## Release identity
```
67ef525380b6c58ff377289f17ebe0f76b5595a106f0becd3a8491294c567358  target/release/harness
147b75bca38d468bb15e5b6c6d162cff13ffdfebb90df674db9986baee933f9d  target/release/harness-ui
ad7854614cf6dea33fa809b87d91b7a35fe217af6b0eb5c66b502be5afae17a7  target/release/mcp-ide
```

---

# Previous milestone

# Final acceptance: conversation memory (2026-12-20)

**Recommendation: release candidate accepted for a trial install.** Not declared enterprise-ready: see the unverified items in `REMAINING_DEFECTS.md`.

| Condition | Status |
|---|---|
| MEM-08 fixed, 20 consecutive runs | PASS |
| UI-09 fixed on a real desktop window | PASS |
| Original 42 checks | PASS |
| No acknowledged turn lost, up to 16 writers | PASS |
| CLI and desktop share equivalent context | PASS |
| Workspace isolation | PASS (CLI) |
| Approval enforcement | PASS (existing automated tests) |
| Older sessions recoverable, rollback possible | PASS |
| Real DeepSeek package runs | PASS (local model fixture) |
| Subagent and image investigations | UNVERIFIED |

```
614042c857fd0f7ced2d48b27521172d281cb758e7cac1108c851076db3f6e98  target/release/harness
6c77371f1abc774a1290c9668f32f979de6d8fd631e96131f0f42a08b4003529  target/release/harness-ui
578ac89ed07ec399250f02c8c5ad2af1c5ba6b3564b44f356ac15c50a7570809  target/release/mcp-ide
```
Nothing was installed; `~/.local/bin` is unchanged.

---

# Earlier phases

# Final Acceptance Report

## 1. Executive summary

Phase 2 implemented the P0/P1 desktop governance and cancellation defects and closed three additional investigation gaps against the existing Rust workspace:

- **UI-01:** deterministic UI permission mapping; Read Only and Plan enforcement via the shared execution engine; restricted startup modes cannot be widened by saved UI prefs.
- **UI-02:** native approval cards for Ask Every Time with scoped, expiring, independently validated one-shot decisions; timeout/deny/cancel/close fail closed; post-approval policy/tool revalidation; redacted approval audit.
- **UI-03:** Environment/Git Retry now refreshes repository status and no longer triggers Freefall registration.
- **UI-04:** cooperative cancellation in provider streaming and tool loops; partial turn rollback; UI turn identity rejects stale/post-cancel events; single terminal cancelled state; cancellation denies pending approvals and prevents subsequent tool mutations.
- **Additional:** cumulative provider token usage persists across session reopen/resume and resets for new/forked sessions; lifecycle hooks expanded from 4 to 10 events with wiring; existing BUG-01..07/GAP-01/02 fixes preserved.

**Verification:** `cargo test --workspace` and `cargo test --no-default-features` each pass **142 tests** with 0 failures; formatting/check are clean; clippy has 0 errors (61 style warnings recorded in TEST_RESULTS); full release build succeeded.

**Release candidate:** `target/release/harness` (26,404,208 bytes, mode 775), package `mcp-ide 0.1.0`, binary version `harness 0.1.0`, SHA-256 `4031184b35a3198d3991d0afe5e496d0e78b1e515972ed3433d35db930076bf0` (not installed). Companion release binaries: `mcp-ide` SHA-256 `00b72d3e07ae0541de7ce40be1c754fb6e91b5ee87c0f8d7b154b1776a906baf`, `harness-ui` SHA-256 `647a222975e99499dec4e887f90b61685d68e661010a0f13893963ab14a11488`. Installed `~/.local/bin/harness` remains untouched SHA-256 `159dcdabc305ccd38e2e44b7d93307f03406618262ed040413cf452e7e74c528`.

**Source identity:** no Git repository; no commit hash available.

## 2. Defect status

| ID | Priority | Status | Primary evidence |
|---|---|---|---|
| BUG-01..07 | P0/P1 | Closed (previous phase, preserved) | `audit_regressions` 12 tests, `mcp_stdio` 4 tests, release manual fixture |
| UI-01 | P0 | Closed in source/engine; interactive GUI click-through unverified | `effective_ui_mode` unit test, registry/MCP restriction tests, UI sync code |
| UI-02 | P0 | Closed desktop UI/engine; interactive modal click-through unverified; CLI default legacy retained | `approval.rs` unit test + `enterprise_controls` 2 tests + UI modal code |
| UI-03 | P1 | Closed in source/build; click-through unverified | Environment Retry calls `refresh_review_summary`, never `reconnect_freefall` |
| UI-04 | P1 | Closed engine/UI wiring; GUI click-through unverified | 2 cancellation tests in `chat_agent`, turn_id/filter/terminal UI code |
| Additional: token usage reopen | P1 | Closed | `session_reopen_preserves_token_usage_and_metadata` |
| Additional: extended hooks | P1 | Core done; extended trigger E2E partly unverified | 10-event parser test + wiring; original hook integration remains passing |
| Additional: duplicate registration | P2 | Partially addressed | Name map uniqueness; lifecycle/deregistration hardening future |
| Additional: compaction reliability | P1 | Partially implemented | Existing summary/fallback; non-destructive progressive archive future |

## 3. Build and verification evidence

- Commands and totals: see `docs/TEST_RESULTS.md`.
- Release build: `cargo build --release` completed; candidate not installed.
- Manual release fixture: **12/12 cases passed** against final `target/release/harness` using disposable workspaces and a local loopback OpenAI-compatible provider (readOnly/plan denials + audit, valid read, bogus/conflicting flags, acceptEdits, piped stdin once/clean JSON, fork stderr notice + valid JSON, max-turns exhaustion, missing attachment zero provider calls, checkpoint/rollback restore, hook trust/PreToolUse deny/10-event diagnostics). Summary saved at `/tmp/opencode/manual-candidate-evidence-final.json`.
- Final release build: `cargo build --release` completed in 180.83 s wall with ~2,125,664 KB peak RSS under `/usr/bin/time` (reference host); release binaries built for `harness`, `mcp-ide`, `harness-ui`.
- Candidate startup: 10-run `target/release/harness --version` min 2.54 ms / median 2.97 ms / mean 3.00 ms / max 3.50 ms; this is executable startup only, not graphical UI cold start or provider/model load.
- Workspace test count: **142 = 105 lib + 12 audit_regressions + 5 chat_agent + 2 enterprise_controls + 3 freefall_proxy + 9 harness_cli + 2 http_and_web + 4 mcp_stdio** (binary/doc targets 0).

## 4. Definition-of-done assessment (honest)

| Requirement | Status |
|---|---|
| Existing confirmed defects resolved | **BUG-01..07, UI-01..04 resolved in source/engine**; interactive GUI click-through not yet automated |
| Permission enforcement across entry points | **Verified** CLI/REPL/model/MCP/registry/UI wiring; UI modal click-through unverified |
| Voice input and spoken responses operational | **NOT MET / blocked** — no STT/TTS engine installed; voice pipeline not implemented; `/speak` prints text only |
| Chat and coding workflows verified end to end | **Core verified via tests/loopback fixtures**; broader multimodal/research/data features partial |
| Session persistence and recovery verified | **Verified** persistence, rollback/rewind, usage; UI interactive resume unverified |
| Tool and agent execution independently verified | **Verified** loopback/scripted workers/MCP tests; live OpenCode/Freefall not used |
| Enterprise controls implemented and tested | **Partial** local policy/approval/audit/hook trust; SSO/SCIM/RBAC/tenants/encryption/DLP missing |
| Required Rust builds successful | **Yes** check/tests/clippy/release build |
| Regression suite passing | **Yes** 142 tests both feature sets, 0 failed |
| Linux desktop behavior verified | **Partial** builds/compiles; interactive GUI acceptance pending |
| Performance measurements documented | **Partial** build/test/startup observations; model/voice/UI p95 benchmarks not run |
| Remaining dependencies documented | **Yes** in docs/tracker |
| Final release candidate prepared | **Yes** uninstalled candidate executable; release install requires explicit authorization |
| Final engineering acceptance report delivered | **Yes** this report + required docs bundle |

## 5. Residual risks and next milestones

1. Perform graphical UI acceptance (approval modal, Retry, cancel visual state, session reopen) with screenshot automation; move synchronous git summary refresh off UI thread.
2. Implement voice with local engine(s) and hardware fixtures; only claim operational after measured latency/interruption tests.
3. Implement enterprise identity/authorization, persistence services, encryption, quotas/egress, OTel/backup/DR.
4. Add bounded worker queues/semaphores, global task limits, cross-process data-dir locking.
5. Add retrieval/memory indexes, multimodal/research/data workflows, context archive/progressive compaction guards, plugin/hook signature verification.
6. Before installing candidate, obtain explicit release authorization and follow `docs/ROLLBACK_GUIDE.md` backup steps.

## 6. Delivered artifacts

Required docs are under `docs/`: `BASELINE_AUDIT.md`, `FEATURE_MATRIX.md`, `HIGH_LEVEL_DESIGN.md`, `LOW_LEVEL_DESIGN.md`, `ALGORITHMS.md`, `SECURITY_ARCHITECTURE.md`, `DATA_MODEL.md`, `API_CONTRACTS.md`, `IMPLEMENTATION_TRACKER.md`, `BUG_REPORT.md`, `TEST_RESULTS.md`, `PERFORMANCE_REPORT.md`, `DEPLOYMENT_GUIDE.md`, `ROLLBACK_GUIDE.md`, `OPERATIONS_RUNBOOK.md`, `FINAL_ACCEPTANCE_REPORT.md`.
