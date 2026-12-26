# Bug Report

Each entry follows the required report schema. Status values reflect independently executed checks; unexecuted interactive UI checks are explicitly marked.

## BUG-01 — Restricted modes allowed workspace writes (P0)

- **Expected behavior:** `plan`/`readOnly` block all mutating/unknown tool effects before side effects across direct calls, model loop, shell, nested/plugin/MCP/subagent paths.
- **Actual behavior (historical + reproduced baseline):** restricted modes could write workspace files through tool calls.
- **Reproduction steps:** invoke `harness --permission-mode plan call write_file --args '{"path":"probe.txt","content":"x"}'`; earlier baseline created the file; model loop tools similarly executed.
- **Verified root cause:** authorization was adapter-local/incomplete instead of centralized before tool execution.
- **Affected source files:** `src/permission.rs`, `src/tools/mod.rs`, `src/lib.rs`, `src/cli.rs`, `src/repl.rs`, `src/ui_layer.rs`, `src/ui_layer/sidebar.rs`, `src/ui_layer/settings.rs`.
- **Affected functions:** `PermissionMode`, `classify_call`, `denial_reason`, `ToolRegistry::call`, `AppRuntime::build`, `IdeApp::sync_registry_permission`.
- **Existing algorithm:** no single effect classification/policy gate; UI permission only advisory.
- **Proposed algorithm:** typed mode and effect classification; central registry call gate before hooks/tools; audit event; UI sync helper preserves restricted startup modes.
- **Implemented changes:** centralized denial with `CallToolResult::error("permission denied: ...")`, redacted `audit.jsonl` event; all tool entry points use registry; UI mode/preset/prefs sync; plan gates `exit_plan_mode`.
- **Complexity analysis:** O(1) name match / O(k) manager-action check; O(1) denial path; audit append O(event size).
- **Regression coverage:** permission unit tests; `restricted_modes_block_direct_and_model_writes_and_invalid_modes_fail_early`; `stdio_read_only_mode_denies_mutations_but_allows_reads`; release manual readOnly/plan write denial.
- **Before and after evidence:** historical UI/CLI allowed writes; current tests + release manual: exit 2/nonzero, no file created, audit `permission_denied`, valid read still succeeds, `acceptEdits` write succeeds.
- **Remaining limitations:** explicit user slash filesystem commands such as `/init`/`/memory add` are user-initiated REPL commands rather than model/tool calls; hooks/plugins execute only through registry. Interactive UI click-through not re-run.
- **Final status:** **Closed** (engine + UI wiring verified; interactive GUI click-through unverified).

## BUG-02 — Invalid permission modes allowed execution (P0)

- **Expected behavior:** empty, unknown or conflicting mode inputs fail before any provider/tool side effect.
- **Actual behavior (historical):** invalid modes fell through to permissive behavior.
- **Reproduction steps:** `harness call write_file --permission-mode bogus ...`; config with `"permission_mode":"nonsense"`; conflict `--auto --permission-mode plan`.
- **Verified root cause:** loose string normalization and no startup validation.
- **Affected source files:** `src/permission.rs`, `src/config.rs`, `src/cli.rs`, `src/repl.rs`.
- **Affected functions:** `PermissionMode::parse`, `resolve_effective_permission`, `Config::validate`, `cli::run`, `Repl::apply_options`.
- **Existing algorithm:** free-form strings accepted or defaulted.
- **Proposed algorithm:** typed parser with aliases; reject empty/unknown; resolve config/env/CLI conflicts before dispatch; validate via shared function.
- **Implemented changes:** typed parser and conflict resolver; startup validation before provider/tool/stdin subcommands; config save validates.
- **Complexity analysis:** O(1) string normalization.
- **Regression coverage:** unit parser/resolution tests; integration invalid config/CLI values and conflicts all with zero provider calls; release manual exit 1/no file.
- **Before and after evidence:** before bogus direct execution succeeded; after manual release `bogus` exit 1 `unknown permission mode`, conflict exit 1 `conflicting permission options`, no probe file; print-mode tests show 0 provider requests.
- **Remaining limitations:** persisted invalid configs must be fixed by operator before upgrade (intentional fail-closed).
- **Final status:** **Closed**.

## BUG-03 — Piped stdin discarded (P1)

- **Expected behavior:** one-shot `-p`/`run` preserves piped Unicode/multiline/EOF content with explicit prompt once, bounded; other protocols do not consume it.
- **Actual behavior (historical):** piped stdin ignored in `-p`/`run`.
- **Reproduction steps:** `printf 'marker' | harness -p 'echo stdin' --format json`.
- **Verified root cause:** CLI prompt construction never read non-terminal stdin.
- **Affected source files:** `src/cli.rs`.
- **Affected functions:** `read_piped_stdin`, `compose_prompt_with_stdin`, `cli::run`, `Commands::Run` handling.
- **Existing algorithm:** prompt used only explicit CLI text.
- **Proposed algorithm:** terminal-aware bounded read (4 MiB), UTF-8 validation, compose once with `<stdin>` block only in top-level `-p`/`run`, fail before provider.
- **Implemented changes:** bounded reader/composer and ownership restricted to one-shot prompt modes; invalid UTF-8/oversize explicit errors.
- **Complexity analysis:** O(n) time/memory with 4 MiB cap.
- **Regression coverage:** `piped_stdin_is_included_once_and_invalid_input_fails_before_provider` (ordering, marker count 1, Unicode/CRLF/no trailing newline, invalid UTF-8/oversize zero provider calls); release manual marker count 1.
- **Before and after evidence:** baseline stdin ignored; current fake-provider request contains explicit prompt followed by one `<stdin>` block with marker; stdin-only preserves raw bytes.
- **Remaining limitations:** 4 MiB cap intentional; binary stdin not supported as text prompt.
- **Final status:** **Closed**.

## BUG-04 — Fork messages corrupted JSON output (P1)

- **Expected behavior:** machine-readable stdout stays valid JSON/NDJSON; human fork diagnostics go to stderr.
- **Actual behavior (historical):** fork notice mixed into JSON output.
- **Reproduction steps:** run parent, then `harness run --resume <id> --fork-session --format json "second"` or stream-json.
- **Verified root cause:** fork diagnostics used stdout printing.
- **Affected source files:** `src/repl.rs`.
- **Affected functions:** `run_prompt` (`diagnostics_to_stderr`), `Repl::emit_diag`, `cmd_fork`.
- **Existing algorithm:** single stdout print path for interactive and machine output.
- **Proposed algorithm:** route option/fork diagnostics to stderr in one-shot modes; stdout contains only protocol output.
- **Implemented changes:** `diagnostics_to_stderr=true` for `run_prompt`; `cmd_fork` uses `emit_diag`; JSON/NDJSON serialization via serde.
- **Complexity analysis:** O(1) routing.
- **Regression coverage:** `fork_notices_go_to_stderr_and_structured_stdout_parses` parses JSON and NDJSON, checks one terminal result, child ID differs, parent history unchanged, stderr notice; release manual JSON fork passed.
- **Before and after evidence:** historical malformed stdout; current tests parse stdout exactly and confirm notice only in stderr.
- **Remaining limitations:** default text mode intentionally puts human diagnostics on stderr as well; consumers should parse only JSON/stream-json modes.
- **Final status:** **Closed**.

## BUG-05 — Turn exhaustion exited zero (P1)

- **Expected behavior:** incomplete execution/provider failure exits nonzero with typed terminal outcome and clean structured output.
- **Actual behavior (historical):** exhausted turns reported success/zero.
- **Reproduction steps:** model always requests tool with `--max-turns 1 --format json`; or provider returns HTTP 500.
- **Verified root cause:** one-shot execution returned unit/text without deriving exit code from terminal stop reason.
- **Affected source files:** `src/repl.rs`, `src/cli.rs`.
- **Affected functions:** `Repl::execute_prompt`, `run_prompt`, `exit_if_nonzero`, `cli::run`.
- **Existing algorithm:** print result then return `Ok(())`.
- **Proposed algorithm:** shared outcome mapping (`max_steps -> error_max_turns`, `cancelled -> error_cancelled`, execution error -> error_during_execution`) with exit 1; terminal JSON still printed.
- **Implemented changes:** `execute_prompt`/`run_prompt` return `Result<i32>`; CLI flushes and exits code; JSON/stream-json error result object emitted.
- **Complexity analysis:** O(1) mapping.
- **Regression coverage:** `max_turns_exhaustion_and_provider_failure_return_nonzero` (exhaustion exit 1/subtype/stop_reason, final-step success control, HTTP 500 exit 1); release manual exhaustion exit 1 `error_max_turns`.
- **Before and after evidence:** historical exit 0; current exit 1 with one terminal result and no second model call after exhaustion.
- **Remaining limitations:** cancellation is cooperative between steps/stream chunks; a blocking OS tool already executing is not preempted mid-syscall.
- **Final status:** **Closed**.

## BUG-06 — Missing attachments misleading success (P1)

- **Expected behavior:** explicit attachment failures visible/actionable before provider; valid files preserved in order.
- **Actual behavior (historical):** missing attachments silently ignored.
- **Reproduction steps:** `harness run --format json -f absent.txt "summarize"`.
- **Verified root cause:** attachments appended best-effort without preflight or chained error checks.
- **Affected source files:** `src/repl.rs` (shared `Workspace::resolve`).
- **Affected functions:** `Repl::collect_attachments`, `preflight_attachments`, `build_prompt_with_files`, `apply_options`, `execute_prompt`.
- **Existing algorithm:** optional read/append loop skipping errors.
- **Proposed algorithm:** shared sandbox path resolution; reject missing/unreadable/dir/symlink/binary/non-UTF-8/oversize (>512 KiB/file, >2 MiB total); dedupe canonical paths; preserve order; never log contents; preflight before provider.
- **Implemented changes:** strict collector + preflight; structured JSON `error_input` for machine modes; valid attachments wrapped in escaped `<attached_file>` blocks.
- **Complexity analysis:** O(files + bytes) bounded 2 MiB total.
- **Regression coverage:** `attachment_preflight_rejects_invalid_files_before_provider_and_preserves_valid_inputs` covers all rejection classes, ordering, dedupe, empty file, zero provider calls; release manual missing attachment exit 1/0 provider calls.
- **Before and after evidence:** historical misleading success; current missing attachment exit 1 explicit stderr, no provider request, valid content only included once.
- **Remaining limitations:** only regular UTF-8 files within workspace roots accepted by design; binary attachments require specialized tools.
- **Final status:** **Closed**.

## BUG-07 — Async background agent launch returned isError=true (P1)

- **Expected behavior:** accepted asynchronous `agent_fork` returns successful launch acknowledgement with durable job ID; eventual execution outcome is queried separately.
- **Actual behavior (historical):** launch envelope had `isError=true`.
- **Reproduction steps:** MCP `tools/call` `agent_fork` with `{"prompt":"alpha","wait":false}`; repeated launch; wait/cancel lifecycle.
- **Verified root cause:** launch acceptance and eventual process result envelope conflated.
- **Affected source files:** `src/agent_orchestration.rs`, `tests/mcp_stdio.rs`.
- **Affected functions:** `agent_fork` handler / async launch envelope construction, worker lifecycle tests.
- **Existing algorithm:** one result path returned error for running async state.
- **Proposed algorithm:** explicit accepted-run envelope with `is_error=false`, unique run ID; separate wait/status/cancel outcomes.
- **Implemented changes:** async launch envelope fix; distinct IDs; unknown/duplicate cancellation errors preserved.
- **Complexity analysis:** O(1) envelope creation + process spawn.
- **Regression coverage:** `agent_orchestration::tests::async_launch_envelopes_succeed_and_are_distinct`; `stdio_async_agent_fork_launch_envelopes_and_lifecycle`.
- **Before and after evidence:** historical `isError=true`; current MCP response has no isError error, returns `state:"running"` and distinct IDs, wait returns worker outputs, cancel cancels running gamma, unknown/duplicate cancel error.
- **Remaining limitations:** live external OpenCode/Freefall agents not used in verification; scripted local worker used.
- **Final status:** **Closed**.

## UI-01 — Read Only created files (P0)

- **Expected behavior:** desktop Read Only rejects all workspace writes inside shared execution engine.
- **Actual behavior (historical):** UI Read Only created files; prior phase wiring needed deterministic validation.
- **Reproduction steps:** select Read Only in UI, send message/model write or invoke tool in UI/Tools tab; invoke registry with ReadOnly.
- **Verified root cause:** UI selector stored a label only and did not consistently map to the typed registry policy; policy mapping lacked focused regression test.
- **Affected source files:** `src/permission.rs`, `src/ui_layer.rs`, `src/ui_layer/sidebar.rs`, `src/ui_layer/settings.rs`, `src/tools/mod.rs`.
- **Affected functions:** `PermissionMode::from_ui_label`, `effective_ui_mode`, `IdeApp::sync_registry_permission`, `load_prefs`, sidebar permission/mode handlers, `settings_modal`, `apply_agent_preset`, `ToolRegistry::call`.
- **Existing algorithm:** UI label independent of tool policy.
- **Proposed algorithm:** deterministic typed mapping `Standard mode + Read Only -> ReadOnly`, `Plan mode -> Plan` override; all UI preference/popover/settings/preset changes sync registry; restricted startup mode not overridden by saved permissive prefs.
- **Implemented changes:** shared mapping helper + sync helper; prefs save label; startup preserves restricted mode; registry denies Mutate/Unknown before side effect.
- **Complexity analysis:** O(1).
- **Regression coverage:** `ui_permission_mapping_and_plan_override_are_deterministic`; registry/MCP/CLI restriction tests; UI compile check. No automated egui click-through test.
- **Before and after evidence:** historical UI file creation; current unit mapping asserts ReadOnly denial; registry tests return permission error with no file; UI code routes all permission mutations through helper.
- **Remaining limitations:** interactive desktop click-through/screenshot automation not executed; UI manual check should occur in graphical acceptance milestone.
- **Final status:** **Closed in source/engine, interactive GUI acceptance unverified**.

## UI-02 — Ask Every Time silently executed writes (P0)

- **Expected behavior:** explicit scoped approval precedes every governed action in AskEveryTime mode; timeout/cancel/close never imply consent.
- **Actual behavior (historical):** UI Ask Every Time mapped to `Default`, which executed mutations without prompting.
- **Reproduction steps:** select Ask Every Time, ask model to write file or run tool; before fix write happened directly.
- **Verified root cause:** `Default` had no approval gate; no UI approval event/modal or decision validation.
- **Affected source files:** new `src/approval.rs`; `src/tools/mod.rs`; `src/ui_layer.rs`; `src/ui_layer/chat.rs`; `src/lib.rs`; `tests/enterprise_controls.rs`.
- **Affected functions:** `ApprovalRequest`, `ApprovalDecision`, `validate_decision`, `ToolRegistry::set_approval_handler`/`call`, `IdeApp::new` handler, `resolve_next_approval`, `deny_all_pending_approvals`, `approval_modal`.
- **Existing algorithm:** mode check only (restricted deny; permissive allow), no interactive approval.
- **Proposed algorithm:** unique request + single-action scope + TTL; UI event/oneshot; native modal showing exact tool/effect/mode/arguments/expiry; independent validation inside engine; post-approval mode/tool revalidation; audit requested/granted/denied/expired/revalidation; timeout/deny/cancel fail closed; one-shot no persisted approval grant.
- **Implemented changes:** full module + registry gate + UI modal/queue wiring; cancel and app exit deny pending; reads/control do not prompt; legacy non-UI Default without handler remains historical auto-approve for CLI compatibility.
- **Complexity analysis:** O(1) request/validation; awaiting bounded by TTL (default 120 s).
- **Regression coverage:** `approval.rs` unit test; `enterprise_controls` tests: approve executes, forged ID denied, explicit deny denied, mode switch to ReadOnly during approval revalidated, timeout denies within TTL with no file, audit excludes argument value, legacy default still works.
- **Before and after evidence:** baseline no approval hook; current tests show writes only after approved exact request; forged/denied/expired/revalidation attempts leave no file and audit events recorded. Interactive UI modal click-through not automated.
- **Remaining limitations:** CLI interactive shell does not yet render terminal approval prompts in Default mode (legacy behavior retained); UI graphical click-through unverified; pending requests are in-memory only.
- **Final status:** **Closed for desktop UI + registry engine; CLI interactive approval UI pending as future enhancement**.

## UI-03 — Git Retry triggered Freefall registration (P1)

- **Expected behavior:** Environment/Git Retry refreshes repository status; Freefall reconnection only via explicit Freefall controls.
- **Actual behavior (historical):** Retry button called `app.reconnect_freefall(ctx)`, registering Freefall tools instead of refreshing Git/review info.
- **Reproduction steps:** click Retry in Environment card when Git/status stale; code path invoked `reconnect_freefall`.
- **Verified root cause:** callback routing coupled Git refresh to Freefall service registration.
- **Affected source files:** `src/ui_layer/chat.rs` (`draw_env_card`), existing `refresh_review_summary` in `src/ui_layer.rs`.
- **Affected functions:** `draw_env_card`, `IdeApp::refresh_review_summary`, `IdeApp::reconnect_freefall` (now separate).
- **Existing algorithm:** Retry callback directly triggered Freefall reconnection.
- **Proposed algorithm:** route Retry to repository status refresh method; leave Freefall reconnect bound only to Plugins/Settings controls.
- **Implemented changes:** `retry_clicked` calls `refresh_review_summary()` and sets status "Refreshed repository status"; never calls `reconnect_freefall`.
- **Complexity analysis:** `refresh_review_summary` runs bounded local `git status --short` and `git diff --stat` processes.
- **Regression coverage:** code inspection and full compile/build; no graphical click test. Existing settings/plugins Freefall reconnect controls remain separate.
- **Before and after evidence:** before source called `reconnect_freefall` from Environment Retry; after source calls only `refresh_review_summary` and status update.
- **Remaining limitations:** `refresh_review_summary` currently uses synchronous local `std::process::Command` (existing behavior) rather than a background task; should be moved to worker in a later UI responsiveness milestone.
- **Final status:** **Closed in source/build; graphical click-through unverified**.

## UI-04 — Delayed responses after cancellation / inconsistent terminal messages (P1)

- **Expected behavior:** cancellation propagates across stream, tool loop, worker and rendering; stale events rejected; one consistent terminal state; no subsequent mutations.
- **Actual behavior (historical):** delayed responses appeared after cancellation; partial turn state could persist; terminal messaging could duplicate/inconsistent.
- **Reproduction steps:** start a slow streaming response or multi-tool turn in UI and cancel; earlier stream kept emitting and UI lacked turn identity filtering.
- **Verified root cause:** provider streaming lacked cancellation token; ChatSession returned cancelled after retaining partial messages; UI events had no turn_id and cancel rendering did not suppress late text/tools; UI persisted message records even for cancelled/error turns.
- **Affected source files:** `src/tools/harness.rs`, `src/chat.rs`, `src/ui_layer.rs`, `src/ui_layer/chat.rs`, `tests/chat_agent.rs`.
- **Affected functions:** `DeepSeekHarness::chat_stream_cancellable`, `wait_for_cancel`, `ChatSession::run_turn`, `ChatSession::send`, UI `send_chat`, `drain_events`, turn_id event handling, cancel button handler.
- **Existing algorithm:** cooperative flag checked only between completed steps; no stream cancel; no stale event identity; cancellation persisted partial messages.
- **Proposed algorithm:** `tokio::select!` cancel against fetch/read/SSE next with 20 ms poll; delta suppression after cancel; check before each tool call and after each tool; rollback partial ChatSession messages on cancelled/error; UI turn_id monotonic per turn; ignore stale or post-cancel text/tool events; exactly one terminal "Stopped by user." info entry/status; cancel denies pending approvals; persist only committed turns or terminal event.
- **Implemented changes:** cancellable streaming method and original `chat_stream` wrapper; send rollback; tool loop cancellation checks; UI event structs carry turn_id; drain filters stale/cancelled streaming events; approval events arriving after cancel are auto-denied so a racing tool cannot reopen a modal; terminal ChatDone handling single state; cancel denies approvals; session persistence only committed messages/usage or `turn_cancelled`/`turn_error` event.
- **Complexity analysis:** cancellation polling O(1) every 20 ms while waiting; stream processing remains O(bytes/deltas); message rollback O(k truncated tail).
- **Regression coverage:** `cancellation_aborts_delayed_stream_quickly_and_rolls_back_turn` (5 s delayed server, cancels at 150 ms, returns <2 s, no late delta, messages empty); `cancellation_between_tool_calls_prevents_subsequent_mutation` (second tool never runs, marker absent); existing chat tests pass.
- **Before and after evidence:** before delayed stream could emit after cancel and retain partial state; current tests show prompt cancel, late-delta suppression, rollback and no second mutation. Graphical UI click-through not automated.
- **Remaining limitations:** a tool process already running mid-syscall is not killed; UI stale-event filter is compiled/unit-exercised only via adapter logic, not egui click-through; active model request cancellation depends on dropping HTTP future and server handling disconnect.
- **Final status:** **Closed in engine + UI wiring; interactive GUI acceptance unverified**.

## Additional investigations

| Item | Finding | Disposition |
|---|---|---|
| Token count inconsistencies after reopening sessions | `SessionRecord` lacked usage; REPL/UI reset counts to zero on load and new UI sessions could carry counters across sessions. | **Fixed:** persisted `usage` field, `SessionStore::set_usage`, load restores usage, new/fork resets; integration test `session_reopen_preserves_token_usage_and_metadata`. |
| Duplicate tool registration | Registry map already prevents duplicate names; repeated connector/Freefall refreshes overwrite names and may emit warnings. | **Partially addressed / residual:** map uniqueness and freefall status single-name preserved; explicit lifecycle/deregistration/version checks not fully implemented. |
| Missing file-level rollback | GAP-01 prior phase. | **Closed:** checkpoints/rollback verified in `audit_regressions`. |
| Incomplete lifecycle hook support | Only four events existed; now ten events parse/diagnose and are wired. | **Core done; extended trigger E2E partly unverified.** |
| Session restoration accuracy | Conversation rollback/undo/redo now persist; UI cancel/error no longer persists dangling messages; usage persists. | **Improved and verified**; interactive UI resume click-through unverified. |
| Context exhaustion and compaction reliability | Token usage/estimates exist and compaction fallback works; original history archive/progressive non-shrinking guards incomplete. | **Partially implemented; future work.** |
