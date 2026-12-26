# Context reconciliation

**Commit.** Under the session lock, reload the record. A repeated operation returns the existing result. If `context_revision` still matches, store the writer's context; otherwise append the writer's own entries to the newer context. Then reconcile, increment the revision and write atomically.

**Reconcile** (on every read and commit)
1. Group messages into turns, ordered by commit. Reserved turns without a reply are excluded.
2. Link entries from older versions by exact user text, then by equal reply for expanded slash commands.
3. Insert missing turns at their committed position. A turn is never placed inside a summary that did not cover it.
4. Rebuild tool calls and results from recorded events. No tool is executed again. Recorded outputs may be truncated.

It is deterministic and idempotent. Repairs reach disk with the next write to the session.

**Events logged** (no conversation content): `context_revision_conflict`, `context_projection_rebuilt`, `context_projection_invalidated`, `context_compaction_completed`, `context_compaction_failed`.
