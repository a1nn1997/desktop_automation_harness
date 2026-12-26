# Session migration guide

No manual step is needed. New fields are optional: `context.context_revision`, `context.history[].turn_ref` and checkpoint `turn_refs`.

- Older sessions are linked and repaired in memory when opened, and saved with the next write.
- Turns lost from model context by MEM-08 come back if their messages are still in the session file.
- History already erased by the old `/undo` after `/compact` cannot be recovered.
- The previous binary can read new sessions. Turns it loses are repaired when the new version opens the session again (tested).

Back up the sessions directory before upgrading.
