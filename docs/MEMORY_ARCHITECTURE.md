# Memory architecture

- **History is authoritative.** `SessionRecord.messages` and `events` hold every committed turn (`src/sessions.rs`).
- **Context is derived.** `SessionRecord.context` holds recoverable entries plus the bounded projection sent to the model (`src/context.rs`). It can be rebuilt from history.
- **Turn references link the two.** Each context entry carries `turn_ref`: the operation ID, or `msg:<id>` for messages stored without one.
- **`context_revision`** increases on every committed context change and is the compare-and-swap token. `revision` still counts every session write.
- **Locks** cover only read-modify-write of one session file, never model inference or tools.
- **Drafts** live in desktop memory only, keyed by workspace and session (`src/ui_layer.rs`).

The desktop composer has no attachment, image or autocomplete state; `@` mentions are plain draft text, so they follow the draft.
