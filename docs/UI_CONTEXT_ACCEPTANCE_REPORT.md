# UI-05..08 and Context/MEM Acceptance Report

**Date:** 2026-12-20  
**Workspace:** `<repo>` (not a Git repository; no commit hash)  
**Package:** `mcp-ide` v0.1.0, binaries `harness`, `mcp-ide`, `harness-ui`, default feature `ui`  
**Install policy:** production `~/.local/bin/harness` untouched; no global install performed.

## Release candidate hashes

| Artifact | SHA-256 |
|---|---|
| `target/release/harness` | `2c271ca047ddd3873a2f2d899fa005c14c5d9be31de10e3d010c88586960fc9c` |
| `target/release/mcp-ide` | `bb76dc377321304b8b983a6dd50b019d236219d1c539e9b07377406240ff1069` |
| `target/release/harness-ui` | `239154d19935651e25c8ea267df7c7c748cc65bc572339b02e90d22ba370ffb7` |
| Installed `~/.local/bin/harness` (untouched) | `159dcdabc305ccd38e2e44b7d93307f03406618262ed040413cf452e7e74c528` |

## Defect fixes and failing-before/passing-after evidence

### UI-05 — Porcelain v1 `-z` Git status model

- **Before:** `refresh_review_summary` parsed `git status --short` text lines and sliced
  `line.get(3..)`, which drops rename source handling and can create phantom/incorrect
  path identities around `new.txt`/`ew.txt`; the changed-file list and review prompt
  were derived from that lossy text.
- **After:** `parse_git_status_porcelain_v1_z` parses one NUL-delimited model preserving
  `XY path\0`, consumes rename/copy source records while retaining the destination and
  source provenance, rejects malformed records, and applies display escaping only at
  render time. `collect_git_status` returns one snapshot used for both
  `review_changed_files` and `review_prompt` via `build_review_prompt`.
- **Tests:** `porcelain_z_parser_preserves_exact_paths_and_consumes_rename_source`,
  `porcelain_z_parser_handles_unicode_spaces_tabs_newlines_and_collisions`,
  `porcelain_z_parser_rejects_malformed_and_missing_rename_source`,
  `git_status_real_fixture_handles_renames_unicode_controls_and_review_prompt_model`
  (real temp Git repo with staged rename, unstaged modify, untracked `new.txt`, spaces,
  tab/newline names, Unicode `हिन्दी-✓.txt`, assertion that no phantom `ew.txt` exists in
  the model or review prompt).

### UI-06 — Git health independent from Freefall

- **Before:** Environment card status was based on `freefall_status().connected`
  (`Status updates stopped` when Freefall disconnected); Retry always claimed
  `Refreshed repository status` even if refresh failed, and Git health had no
  loading/clean/changed/unavailable/failed state or stale marker.
- **After:** `GitHealth` derives from the `collect_git_status` result (Loading, Clean,
  Changed, Unavailable, Failed). Failures preserve the last good summary and changed
  files as explicitly stale, show actionable git/repository errors, and never claim a
  successful refresh. Freefall is shown independently in subtext; Retry only calls
  `refresh_review_summary` and never `reconnect_freefall`.
- **Tests:** `git_retry_health_messages_are_explicit_and_do_not_claim_success_on_failure`,
  real Git fixture health for clean repo and non-repository directory, and desktop
  screenshot `docs/screenshots/ui-08-readonly-startup.png` / `ui-05-06-07-08-chat.png`
  showing repository changed-file health while Freefall is disabled/not connected.

### UI-07 — Provider-reported usage labels

- **Before:** desktop usage summed byte lengths divided by four for session/reply
  labels and used a hardcoded 128K context meter; provider-reported session usage was
  not surfaced as per-turn/final totals.
- **After:** `SessionUsage` deltas from actual provider responses accumulate per UI
  turn and session, persist in `SessionRecord.usage` and `turn_completed` events, and
  are reconstructed on resume. `format_turn_usage_label` renders
  `Turn N tok · final output M tok`; `format_session_usage_label` renders
  `Session N tok`; requests with omitted usage render explicit unavailable labels.
  Occupancy remains a separate conservative estimate with the configured budget
  (`resolve_capacity`), never aliased to provider billing totals.
- **Tests:** `usage_labels_use_provider_totals_and_label_missing_usage`,
  `durable_turn_usage_fixture_reconstructs_labels_and_totals_for_resume` (two 10-in/4-out
  responses -> 28 session tokens, each turn `Turn 14 tok · final output 4 tok`),
  `two_turn_usage_fixture_is_28_tokens_and_cli_stats_agree_after_restart` (CLI `/stats`
  and persisted record agree 28/20/8; resume agrees),
  `missing_usage_unicode_and_multi_tool_turn_accounting` (missing usage, Unicode
  response, two tool calls, streamed final usage repeated across chunks recorded once:
  prompt 30/completion 7/total 37 across two requests), and desktop interactive
  screenshot `docs/screenshots/ui-05-06-07-08-chat.png` showing
  `Session 28 tok · Turn 14 tok`, each turn `Turn 14 tok · final output 4 tok`.
  Cancellation/resume/fork accounting is covered by existing `chat_agent` cancellation
  tests, `audit_regressions::session_reopen_preserves_token_usage_and_metadata`, CLI
  DSH resume/fork test, and UI durable turn fixture.

### UI-08 — Shared effective UI policy and approvals

- **Before:** composer rendered saved `app.permission` label (`Workspace Write`) even
  when Plan mode was active; settings described a "Default session permission" and
  did not explain the effective restricted policy; a saved permissive preset could
  clear restricted startup override; Escape denied only the front pending approval.
- **After:** composer, permission popover, and settings render
  `effective_permission_label` from shared `permission::effective_ui_mode`/Plan/
  ReadOnly state with restriction explanations and saved-preference wording. Startup
  `readOnly` is pinned over saved preferences/presets (Plan is represented by mode);
  startup plan with saved `Workspace Write` displays `Plan (restricted)` and never
  `Workspace Write` as effective. Escape/cancel denies all queued approvals; Approve
  once resolves one single-action decision and engine revalidation remains in place.
  `UiCli` (`harness-ui`) now also validates `--permission-mode`, `--agent`, `--auto`.
- **Tests:** `effective_permission_labels_explain_restrictions_and_saved_preference`,
  `restricted_startup_policy_is_not_widened_by_saved_preferences`, real UI DSH test
  section asserting Plan label/registry policy/ReadOnly override/Escape denies all
  two queued approvals/Approve once single action; existing `enterprise_controls`
  approval revalidation/timeout tests; desktop screenshots
  `docs/screenshots/ui-08-plan-hero-frame.png` (Plan mode + saved Workspace Write shows
  `Plan (restricted)`) and `docs/screenshots/ui-08-readonly-startup.png` (Standard mode
  + saved Workspace Write + readOnly startup shows `Read Only`).

## Context/MEM acceptance

See `docs/CONTEXT_MEMORY_DESIGN.md` for architecture and `docs/DSH_COMPACTION_INTEGRATION.md`
for the real local DSH boundary.

| Requirement | Evidence |
|---|---|
| MEM-01, recoverable history separate from bounded projection; source ranges/version/summary/model/usage | `context.rs` unit tests (native compaction recoverable/history intact, status metadata); DSH CLI assertion of `context.projection_version`, source/retained ranges, model/provider/usage, 20 history vs smaller projection; UI test persisted/restores checkpoint |
| MEM-02, three compactions over 100 turns with key facts preserved | `context::tests::mem_three_compactions_over_one_hundred_turns_keep_history_and_key_facts` (200 history entries retained; critical goal/path preserved each round; 3 compactions/source start 1) |
| MEM-03, restart, CLI↔UI resume, fork, rewind/redo | CLI DSH test restart `--resume` + fork metadata; UI `restore_context` test; extended CLI diagnostics rewind/redo output; `audit_regressions` conversation rewind/rollback and reopen tests; durable 28-token resume test |
| MEM-04, oversized/multibyte/large schemas/tool outputs/images/missing usage/reduced limits | `estimator_counts_unicode_characters_not_utf8_bytes`, `prune_projection_is_unicode_safe_and_keeps_history_untouched`, `tool_schema_fitting_respects_reduced_budget`, `automatic_threshold_compacts_and_reduced_limits_prune_projection`, `missing_usage_unicode_and_multi_tool_turn_accounting` |
| MEM-05, DSH failure modes and cancellation during summarization | `explicit_dsh_unavailable_errors_without_mutating_projection`, `auto_backend_labels_native_fallback_reason`, real CLI failure/auto test `real_local_dsh_failure_modes_are_actionable_and_auto_labels_fallback`, real helper cancellation test `cancellation_during_dsh_summarization_is_effective_and_preserves_projection`, unit cancellation test |
| MEM-06, injection resistance and no second agent/task execution | `injection_text_stays_inside_checkpoint_data_and_cannot_break_framing`; checkpoint is sanitized user-role data; permissions/tools/central registry unchanged; prior restricted-mode tests preserved |
| MEM-07, equal long-session memory comparisons | `tests/context_memory.rs::mem_equal_long_session_memory_comparison_native_and_dsh` runs the same 100-turn conversation through native and real DSH across three compactions each, asserting both retain 200 committed messages, 3 records, source start 1, critical fact and bounded checkpoint projection |
| Real local DSH integration per app | CLI test `real_local_dsh_compaction_works_in_cli_and_survives_restart_resume_fork` and UI-path test `real_local_dsh_compaction_via_ui_path_persists_restores_and_ui_policy_stays_restricted` both execute installed v0.3.0-rc.4 public packages against local loopback configured model |

## Quality gates (final code)

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | Pass |
| `cargo check --workspace --all-targets` | Pass (no warnings) |
| `cargo test --workspace` | **187 passed, 0 failed** (lib 130; audit_regressions 12; chat_agent 5; cli_reliability 14; context_memory 6; enterprise_controls 2; freefall_proxy 3; harness_cli 9; http_and_web 2; mcp_stdio 4; bins/doc 0) |
| `cargo test --no-default-features` | **177 passed, 0 failed** (lib 120; same integration suites; bins/doc 0) |
| `cargo clippy --workspace --all-targets` | 0 errors; 70 warning lines (all style; output includes lib/test duplicate reporting and pre-existing lints; one new test `await_holding_lock` style warning recorded) |
| `cargo build --release` | Pass; release binaries built, candidate not installed |
| Candidate `target/release/harness` | SHA-256 above; installed production binary unchanged |

Note: command outputs are retained under `/tmp/opencode/final_*.log` for this run.
The earlier full release compile took 4m57s; subsequent incremental release rebuild
after the final source change took 2m31s, and final up-to-date check 0.86s.

## Prior CLI regression scripts (final release)

Run in disposable directories `/tmp/opencode/cli-retest-final` with
`<repo>/target/release` first on `PATH`, using the prior
scripts copied from the Freefall `outputs/CLI-retest` directory.

- `harness_check.py`: **16 PASS / 0 FAIL** (exit 0), including piped input, resume,
  json/stream-json with and without fork, plan/readOnly/acceptEdits/bogus permission
  checks, turn limit signals, missing attachment zero calls.
- `edges.py`: run **10 times**; each run **26 PASS / 0 FAIL** (exit 0, 260 checks).
  Every run passed `parallel resume preserves accepted turns` (`[0, 0]`, markers
  preserved `[1, 1]`, 2 messages, no stderr) — ten consecutive parallel resume
  repetitions. Also provider truncation/empty/nochoices/invalid/error nonzero
  structured outcomes, prompt markers, Unicode attachments, stdin, sessions, parallel
  control, overwrite readOnly/plan/--agent plan preserved ORIGINAL, acceptEdits
  CHANGED, invalid flag handling.
- `harness_extended.py` with Python MCP SDK available (`squashfs-root` Python +
  site-packages): exit 0; diagnostics showed MCP `mcp-ide 0.1.0` 93 tools,
  `agent_fork/list/wait/cancel` calls with `isError=False` (async envelopes now
  non-error), concurrent fixture workers elapsed ~2.06s, skill marker injection
  (`marker True`), compaction status with auto->native fallback reason, rewind/redo
  outputs, hook trust inert (`hook fired False`), and `HTTP_OK`.

## Linux desktop GUI verification (isolated fixtures)

Actual release `target/release/harness-ui` was launched with isolated config, data
dir, HOME/XDG dirs, a disposable Git workspace, saved permissive `ui.json`, and a
local loopback provider; windows were driven with `xdotool` and captured via X11
`XGetImage` to PNG under `docs/screenshots/`.

- `ui-05-06-07-08-chat.png`: actual two-turn chat session, Plan mode with saved
  `Workspace Write`, isolated provider usage 10 in/4 out per response: composer shows
  `Plan (restricted)` (no Workspace Write), Environment card shows
  `Repository: 5 changed file(s)` independently of disabled Freefall and Retry,
  per-turn labels `Turn 14 tok · final output 4 tok`, status strip
  `Session 28 tok · Turn 14 tok`, context occupancy ring 1% (separate estimate).
  Persisted session JSON confirmed usage
  `prompt_tokens=20`, `completion_tokens=8`, `total_tokens=28`, `requests=2`, `turns=2`.
- `ui-08-readonly-startup.png`: Standard mode with `permission_mode=readOnly` and saved
  `Workspace Write` preference shows composer `Read Only` and repository changed-file
  health; restriction is not widened by saved prefs.
- `ui-08-plan-hero-frame.png`: hero/New Session frame showing Plan mode +
  effective `Plan (restricted)` despite saved Workspace Write.

**Environment note / limitation:** `Xvfb`/`xvfb-run` are not installed on this host
(nor is `xwd`/ImageMagick screenshot). The desktop was therefore exercised on the
available X11/Xwayland display `:0` with `WINIT_UNIX_BACKEND=x11` forced and isolated
X11 window capture via a Python `ctypes` `XGetImage` helper, rather than `Xvfb`.
Interactive GUI confirmation covered Plan/ReadOnly policy, Git health, usage labels
and real chat turns. Approval Escape/Approve Once and policy/registry enforcement were
verified through the unit/engine/UI-helper tests listed above; full modal click-through
via synthetic keyboard/mouse remains a residual automation item. The Chinese/emoji
provider reply is stored and counted exactly (experiment used Unicode fixture); the
default bundled UI font renders CJK/emoji glyphs as boxes in this environment, a
presentation-only font-fallback limitation.

## Remaining blockers / notes

1. **Xvfb unavailable** — used isolated X11 window on `:0` as documented above; if a
   strict Xvfb-only video/screenshot artifact is required, install/provide Xvfb or an
   equivalent virtual X server.
2. **DSH helper prerequisites** — requires Node.js plus installed `@deepseek-ai`
   packages v0.3.0-rc.4 and a configured package root/env (or explicit `native`/
   `auto` fallback). `compactNow` does not expose auxiliary provider usage, so the
   compaction record's `usage` is explicitly estimated; session usage remains
   provider-reported.
3. **No global install / no git commit** — candidate binaries remain in
   `target/release`; workspace is not a Git repository, so no commit hash exists.
4. **Live external providers and hardware** — verification uses local loopback
   configured providers and disposable workspaces; no cloud credentials/live Freefall
   hardware were used.
