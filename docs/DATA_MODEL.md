# Data Model

## 1. Storage overview

Harness currently uses JSON files under `<data_dir>` (default resolved by `Config`), with process-local locks. Workspaces are referenced by canonical path and hashed `workspace_id`. There is no SQL database; an optional SQLite/PostgreSQL layer is proposed for enterprise deployments. All schema additions are backward compatible via serde defaults; writes use temp/rename or private atomic writes where implemented.

## 2. Configuration and preferences

- Config JSON (search path documented in README): provider/model settings, shell toggle, Freefall config, agents config, `permission_mode`, HTTP addr/token, UI/plugin/skills/etc. `Config::validate` rejects invalid `permission_mode` and other malformed settings; `Config::save` writes effective config.
- `<data_dir>/ui.json`: desktop preferences (`theme`, `font_px`, `permission` label, work details/collapse, language, model roster, review settings, agent preset/model). Approval state is **not** persisted; pending requests are in-memory only and expire.
- `<data_dir>/tools.json`: disabled tool names; registry re-registers names deterministically.
- `<data_dir>/skills.json`, `plugins` state, `custom_tools.json`, `connectors.json`, `agent_presets.json`, `projects.json`, `work.json`, `designs.json`, `cowork.json`, `goals.json`, `team_tasks.json`, `schedules.json`, `workspaces.json`: management surfaces shared by CLI, UI and tools.

## 3. Sessions — `<data_dir>/sessions/<id>.json`

`SessionRecord` fields:
- `id`, `workspace_id`, `workspace_root`, `title`, `created_at`, `updated_at`, `archived`
- `messages: Vec<SessionMessage { role, content: Value, timestamp }>`
- `events: Vec<SessionEvent { seq, type, timestamp, data }>` (includes `message`, `tool_call`, `turn_error`, `turn_cancelled`, `undo`, `redo`, `compaction`, `rollback`, `checkpoint`, etc.)
- `next_seq` (default 1), `inbox: Vec<Value>`
- `usage: SessionUsage` (serde default: prompt/completion/total_tokens, requests, turns, tool_calls) — added this phase; older session files load with zero usage.

Conversation replacement (`replace_conversation_messages`) persists user/assistant/system content snapshots for rollback/undo/redo; tool protocol messages are reconstructed by the agent loop. Cancelled/failed UI turns do not append dangling user/assistant messages; they record terminal events only.

## 4. Checkpoints — `<data_dir>/checkpoints/<session>/<cp-id>.json`

- `Checkpoint { id, session_id, label, auto, completed, created_at, pre: Snapshot, post: Option<Snapshot>, messages: Vec<Value>, skipped: Vec<String> }`
- `Snapshot = BTreeMap<rel_path, FileEntry { data: base64, mode: Option<u32> }>`; bounds 2000 files, 2 MiB/file, 32 MiB total.
- Restore journal `<cp-id>.restore.json`: `{checkpoint_id, status: in_progress|partial|failed, error, completed, total, actions}`; removed on success. A leftover journal blocks restore unless `--force`.
- Permissions: directories `0700`, files `0600`; atomic temp writes.
- Known skipped entries (symlinks, special files, heavy dirs, oversize/count limits) are recorded in `skipped` for preview diagnostics.

## 5. Hooks and approvals

- Trust file `<data_dir>/hooks_trust.json`: `{trusted_workspaces: [canonical path strings]}`, `0600`, atomic temp rename.
- Hook config is project-local `.claude/settings.json` / `.harness/settings.json` (`hooks` object keyed by event names). Nested arrays use `{matcher, hooks:[{type:"command", command, timeout}]}`; flat entries `{matcher, command, timeout}` also accepted.
- Audited events: `<data_dir>/audit.jsonl` (JSON lines; fields include timestamp, event, tool, mode, effect, reason, request_id, argument_keys only).
- Approval requests/decisions exist only in memory/UI event channels: request id `apr-<uuid>`, tool/effect/mode/scope/arguments/timestamps; decision request_id/approved/scope/decided_at/reason. They are consumed once and expire; no persistent approval grant table exists.

## 6. Audit and observability data

- `audit.jsonl` append-only JSONL, `0600`.
- Session events/timelines provide per-session execution history; tracing logs go to stderr.
- No metrics database, OpenTelemetry exporter config, backup catalog or distributed tracing storage yet.

## 7. Migration and compatibility

- No destructive migration. Old session files without `usage` deserialize with default zero counters; JSON management stores use serde defaults.
- New filesystem artifacts: `checkpoints/`, `hooks_trust.json`, `audit.jsonl` (created when events occur).
- Behavior change: invalid `permission_mode` values in config/env/CLI now fail startup; operators must fix them before upgrade.
- Untrusted project hook files never execute automatically after upgrade; explicit trust is required.
- Rollback of data artifacts can remove additive directories/files without touching sessions/settings, subject to retention policy.
