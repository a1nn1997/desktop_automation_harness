# Session Persistence Design

## Storage model

- Session files: `<data_dir>/sessions/<session-id>.json` (pretty JSON, atomically replaced).
- Lock files: `<data_dir>/sessions/.locks/<session-id>.lock` (`flock` advisory locks; released automatically on process exit/crash).
- Workspace registry: `<data_dir>/workspaces.json` guarded by `.locks/workspaces.lock` and atomic writes.
- Orphan hidden temp files (`.{name}.tmp-{pid}-{counter}`) are ignored on reads; the last atomically renamed file remains valid after a crash.

## Record schema (backward compatible additions marked ★)

```json
{
  "id": "ses-...",
  "workspace_id": "ws-...",
  "workspace_root": "/path",
  "title": "...",
  "created_at": "...",
  "updated_at": "...",
  "archived": false,
  "messages": [
    { "id": "msg-...★", "role": "user|assistant|system", "content": "...",
      "timestamp": "...", "operation_id": "turn-...★" }
  ],
  "events": [
    { "seq": 1, "id": "evt-...★", "type": "message|turn_started|turn_completed|tool_call|turn_error|turn_cancelled|checkpoint|...",
      "timestamp": "...", "data": {}, "operation_id": "turn-...★" }
  ],
  "next_seq": 10,
  "inbox": [],
  "usage": { "prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0,
             "requests": 0, "turns": 0, "tool_calls": 0 },
  "revision": 7★
}
```

Legacy files missing IDs, revision, usage, or monotonic sequences are normalized in memory on read and persisted with normalized IDs/sequence on the next write. No destructive migration is required.

## Transaction protocol

1. **Canonical identity:** validate session ID (`validate_session_id`) and resolve workspace canonical path/ID.
2. **Begin turn:** lock session exclusively; read latest disk record; reject duplicate operation ID explicitly; assign UUID `msg-...` user message + `turn_started` event with `base_revision`; bump revision; atomic write; read back & verify revision/counts/next_seq; release lock before any model/tool work.
3. **Execute model/tools:** no session lock held across provider inference or tool effects.
4. **Finalize turn:** lock session; read latest committed record; if `turn_completed` already exists return idempotent duplicate result; if aborted return explicit conflict; verify `turn_started` and reserved `user_message_id` still exist (conversation replacement/rollback/delete invalidates it → explicit `session conflict`); append tool events, assistant message, `turn_completed` event with outcome/stop reason/raw finish reason; merge per-turn usage delta; bump revision; atomic write + verification; release.
5. **Abort turn:** lock; if already terminal return idempotent no-op; verify `turn_started`; remove only this turn's reserved user message; append `turn_cancelled`/`turn_error`/`turn_aborted` event; merge usage delta; bump revision; atomic commit + verify.
6. **Replace conversation (undo/redo/rollback):** locked transaction replaces messages with fresh IDs; future finalizers detect missing reservations and reject stale overwrite.
7. **Fork:** read latest source snapshot under shared lock; create new session with copied messages/message events in one atomic commit.
8. **Export:** `get` acquires shared lock and reads committed disk record, so exports are consistent snapshots; concurrent delete yields explicit unknown-session error.

## Invariants verified

- Every acknowledged turn is committed exactly once (`two`/`ten` simultaneous CLI writers, desktop+CLI merge).
- Duplicate operation IDs rejected before model execution; duplicate finalize/abort idempotent.
- Concurrent append-only turns merge onto latest revision; stale reservation after rollback rejected explicitly.
- Event `seq` strictly monotonic; message/event/operation IDs unique.
- Persistence verification failure returns an error; no success acknowledgement on failed write.
- Read-only directory failure leaves last committed revision/messages intact.
- Orphan partial temp/truncated committed JSON/orphan temp recovery and legacy migration verified.
- 100 concurrent store transactions and independent sessions preserve all events/revisions.
