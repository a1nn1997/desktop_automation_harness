# Performance and optimization

How Harness keeps CLI turns, the desktop app and model requests fast: what was
changed, which data structures are used, and what each change costs or assumes.

This describes the working tree compared with commit `b7ffbbd`. For older
numbers see [PERFORMANCE_REPORT.md](PERFORMANCE_REPORT.md).

## Contents

1. [Results](#1-results)
2. [Design rules](#2-design-rules)
3. [Undo snapshots](#3-undo-snapshots)
4. [Sessions](#4-sessions)
5. [Model requests and the KV cache](#5-model-requests-and-the-kv-cache)
6. [Context management](#6-context-management)
7. [Streaming, jobs and shell output](#7-streaming-jobs-and-shell-output)
8. [Desktop app](#8-desktop-app)
9. [Resource lifetime](#9-resource-lifetime)
10. [Complexity summary](#10-complexity-summary)
11. [Rust techniques used](#11-rust-techniques-used)
12. [Compatibility](#12-compatibility)
13. [Limits and work not done](#13-limits-and-work-not-done)
14. [Checking a change](#14-checking-a-change)

## 1. Results

The work was done in two phases. The table compares the end of phase 1 with the
end of phase 2, so **it shows the effect of phase 2 only**. Phase 1 was not
measured separately against `b7ffbbd`; its changes are described below by what
they avoid, not by a speedup figure. Headings and tables mark the phase as
**P1** or **P2**.

| Case | Before P2 | After P2 |
|---|---:|---:|
| CLI turn after 62 turns in a 5 MB workspace, without the model | 0.88 s | 0.03 s |
| Peak memory of that turn | 875 MB | 23 MB |
| Undo data of that session | 799 MB | 12 MB |
| CLI turn in a 5,000-turn session, empty workspace | 0.26 s | 0.21 s |
| Session file of 5,000 turns | 9.9 MB | 8.4 MB |
| Desktop, 500 turns open and idle: main-thread CPU | 8.3 % | 2.0 % |
| Desktop, 60 scroll steps: main-thread CPU time | 5.6 s | 2.4 s |
| First request, default system prompt | 22,160 bytes | 21,558 bytes |
| qwen3.5:4b, tokens processed on the turn after a one-off topic | 1,083 | 22 |

Conditions: release builds on the development laptop (14 GiB RAM, heavy swap
use) with other programs running, so treat times as indicative. Sessions were
synthetic and the model was a loopback server, except for the last row, which
used a real local model.

One case became slower; see [first use of a new tool](#first-use-of-a-new-tool).

## 2. Design rules

- **Do work in proportion to what changed**, not to the size of the workspace or
  the conversation.
- **The file on disk is authoritative.** Several processes can use the same data
  directory, so caches hold derived data and are checked against file metadata.
- **Cache schemas and summaries, never permissions, arguments or tool results.**
- **No session file lock is held while waiting** for a model. The running turn
  does keep its own in-memory conversation locked, so turns in one conversation
  run one at a time.
- **No tool runs again to rebuild context.**
- **Safety checks stay.** Commits are still read back, and undo contents are
  verified before they are restored.

## 3. Undo snapshots

*P2, [`src/checkpoints.rs`](../src/checkpoints.rs)*

**Problem.** Every turn takes a snapshot of the workspace before and after it
runs. Each snapshot held every file in full as Base64 inside its JSON. Pruning
old checkpoints then parsed all of them. Cost grew with
*workspace size × number of checkpoints* and dominated each CLI turn.

**Change: content-addressed storage.** Each distinct file content is stored once
per session, named by its SHA-256. A checkpoint only lists names.

```text
<data_dir>/checkpoints/<session>/
├── <checkpoint>.json      path → {sha256, mode}, plus conversation state
├── blobs/<sha256>         file contents, stored once
└── .swept                 time of the last cleanup
```

| Part | Structure | Effect |
|---|---|---|
| Snapshot | `BTreeMap<path, FileEntry>` | Sorted, deterministic; entries compare by hash and mode, without reading contents |
| Contents | `Body::Inline(Arc<[u8]>)` or `Body::Blob(Arc<Path>)` | The workspace is no longer held in memory |
| Known files | `HashMap<PathBuf, (FileStamp, hash)>` | A file with unchanged metadata is not read again in the same process |
| Pruning | Sort by file modification time | Old checkpoints are removed without parsing them |
| Cleanup | `HashSet` of hashes still in use | Finds unused contents in one pass |

`FileStamp` is device, inode, mode, size, mtime and ctime.

**Safeguards**

- A file is remembered only if it last changed more than two seconds ago and its
  stamp is the same before and after reading. This covers writes that are too
  close together to get different timestamps.
- Contents are hashed again, and must match, before a restore writes anything.
- Unused contents are kept for at least an hour, so a snapshot being written by
  another process does not lose a file. Cleanup runs at most every ten minutes
  and deletes nothing if any checkpoint is unreadable.

## 4. Sessions

*[`src/sessions.rs`](../src/sessions.rs)*

| Change | Phase | What it avoids |
|---|---|---|
| No in-memory copy of all sessions; files are read one at a time | P1 | Memory for every conversation at startup, and stale copies when another process writes |
| `SessionSummary` cache keyed by session, checked with `FileStamp` | P1 | Parsing full conversations to draw a list |
| Partial selection (`select_nth_unstable_by`) for pages | P1 | Sorting all sessions to show one page |
| Search filters by session ID before reading, and builds a result only if it beats the current best | P1 | Reading excluded sessions and building discarded JSON |
| Listing and searching skip context reconciliation | P1 | Work needed only when a conversation is opened |
| JSON streamed through a 64 KiB `BufWriter` | P1 | A second buffer the size of the session |
| Compact instead of indented JSON | P2 | About 15 % of the file in the 5,000-turn case |
| `PersistedCheck` with `IgnoredAny` for the read-back after a commit | P2 | Building a second copy of the conversation |
| Early return when the inbox is empty | P2 | Cloning all events and messages on every turn |

The summary cache holds at most 4,096 rows and skips unusually long titles. A
session is written by replacing its file, which changes the inode, so a write by
another process is detected even if the size is the same.

The read-back still parses the whole file as JSON and compares the ID, revision
and counts. The file is still synced to disk before it replaces the old one.

## 5. Model requests and the KV cache

The KV cache belongs to the inference server (Ollama, llama.cpp or a hosted
provider). It can reuse work only for the part of a prompt that is **identical
from the first token**. Harness cannot decode faster; it can keep that prefix
unchanged and avoid sending text the model does not need.

```text
┌───────────────┬────────────┬───────────────┬──────────────┬─────────────┐
│ system prompt │ core tools │ matched tools │ conversation │ new message │
└───────────────┴────────────┴───────────────┴──────────────┴─────────────┘
 ◄──────────────── reused while unchanged ─────────────────► ◄─ processed ─►
```

The order in which the server places tools and system text depends on the
model's template. Both come before the conversation, so a change in either makes
the server process the conversation again.

### Keeping the prefix stable

*[`src/chat.rs`](../src/chat.rs)*

- **Tools stay in place (P2).** `conversation_tools` applies to local models. It
  sends the core tools, then the tools matched by any request in the
  conversation, in order of first appearance. Previously only the latest message
  counted, so tools came and went. Over budget (26,000 bytes, or 14 extra tools)
  the latest requests win.
- **The same after a restart (P2).** The selection depends only on the
  conversation, not on process state.
- **Fewer accidental matches (P1).** Tools are matched by whole words instead of
  substrings. Words such as "first", "again" or "file" no longer select tools.
  An exact tool name always ranks first.
- **Only the start of a message is matched (P2)**, up to 4,000 bytes, so an
  attached file does not select tools.

### Sending less

- **Repeated reads (P1).** If the model reads the same file with the same
  arguments and the output is identical, `wire_messages` sends a short reference
  to the earlier result. It applies only to complete results of 1 KiB or more
  that are still in the request. The stored conversation is not changed.
- **Shorter system prompt (P2).** Tools already sent as schemas are no longer
  listed by name as well. The desktop-control text is sent only when those
  tools are connected. When tools are left out, their names are listed so the
  model can still call them through `run_code`.

### Building requests cheaply

- **Catalog snapshot (P1).** `ToolRegistry::model_catalog` in
  [`src/tools/mod.rs`](../src/tools/mod.rs) returns a shared `Arc<[ModelTool]>`
  with schemas, search words and sizes already computed. Registering, removing,
  enabling or disabling a tool clears it.
- **Borrowed request body (P1).** `post_chat` in
  [`src/tools/harness.rs`](../src/tools/harness.rs) serializes
  `&[Cow<Value>]` directly into the HTTP buffer. Messages and schemas are not
  cloned for each step or retry.
- **Redaction on demand (P1).** Fragments to remove from error messages are
  collected only when there is an error.

### Measuring reuse

- **Token usage (P2).** Local servers, OpenAI and DeepSeek are asked for usage
  while streaming. With Ollama it was always 0 before. Other providers are not
  asked, because some reject unknown fields.
- **Cached tokens (P1).** If the provider reports them, they are logged at debug
  level as `provider_prefix_usage`.

With qwen3.5:4b, follow-up turns processed about 22 new tokens of roughly 4,000
and took about 0.13 s.

### First use of a new tool

When a request first matches another tool, that tool is added before the
conversation, and the server may process the whole prompt once. In the test this
was 4,282 tokens in 1.6 s, against 1,296 tokens before P2. Later turns reuse the
new prefix. This trades one slower turn for stable turns afterwards.

## 6. Context management

*P1, [`src/context.rs`](../src/context.rs) and [`src/chat.rs`](../src/chat.rs)*

- **Pruning with a heap.** `prune_projection` shortens the largest messages until
  the request fits. It used to estimate every message again for each of up to 32
  cuts. It now estimates each message once, keeps the sizes in a `BinaryHeap`
  and updates only the one it shortened. Content is edited in place.
- **Compact history matching.** Matching saved turns to an older history uses a
  longest-common-subsequence table. It now keeps one row of scores and two bits
  per cell. At the limit of 4 million cells (2,000 × 2,000), that is about
  1 MB instead of about 20 MB (calculated, not measured). Ties are resolved as
  before.
- **Fitting tool schemas.** `fit_schemas` uses a `Vec<bool>` instead of searching
  a list of chosen indices.
- **Turn rollback.** History only grows during a turn, so `turn_checkpoint` saves
  its length instead of a copy. A failed turn truncates it.
- **Token estimates** are passed along while preparing a request instead of
  being recomputed at each step.

Pruning affects only what is sent to the model. The full history stays stored.

## 7. Streaming, jobs and shell output

*P1*

- **Model stream** ([`src/tools/harness.rs`](../src/tools/harness.rs)). Bytes are
  collected in a `BytesMut` and split at line ends before decoding. The scan
  resumes where it stopped. This also fixes characters that were damaged when a
  network chunk ended in the middle of one.
- **Background job output** ([`src/tools/exec_tools.rs`](../src/tools/exec_tools.rs)).
  `JobBuffer` keeps the last million characters. Its start and read positions are
  byte offsets and its character count is maintained, so appending no longer
  recounts the whole buffer. Old text is removed in blocks of at least 64 KiB.
- **Waiting for a job** uses `tokio::sync::Notify` instead of checking every
  25 ms.
- **Shell output** ([`src/tools/shell.rs`](../src/tools/shell.rs)). `run_command`
  keeps only the 60,000 characters it can show. It continues reading the rest so
  the command does not block.
- **Long lines** in error output appear as they arrive, not only at the line end.

## 8. Desktop app

*[`src/ui_layer.rs`](../src/ui_layer.rs) and
[`src/ui_layer/chat.rs`](../src/ui_layer/chat.rs)*

egui draws the interface again on every frame, so any work in a frame repeats.

| Change | Phase | Effect |
|---|---|---|
| Off-screen entries are skipped (`show_entry`) | P2 | A long chat lays out only the visible part and a margin around it |
| Context estimate refreshed once per second | P2 | It scanned the skill folders on every frame |
| Messages looked up through a `HashMap` when opening a chat | P2 | A search through all messages for each event |
| Streamed text collected in `TextBatch` | P1 | One event and repaint per burst instead of per token; the first token is still sent at once |
| Session list loaded with `spawn_blocking` | P1 | File access on the interface thread |

`show_entry` keeps the height of each entry with a `LayoutKey`: width, display
scale, text lengths and display flags. If the key is unchanged and the entry is
out of view, it reserves the height and draws nothing. While text is selected,
all entries are drawn so that copying includes the parts out of view.

Screenshots before and after P2 had the same layout, apart from rounding of at
most one pixel.

## 9. Resource lifetime

*P1. These changes prevent leaks and stalls in long-running processes.*

- Tools that call other tools, and the scheduler timer, hold `Weak` references.
  Before, they kept the whole tool registry alive after shutdown.
- Reader tasks use `AbortOnDropHandle`, so they end with their owner.
- `ProcessGroup` stops a command's child processes when it is dropped.
- A cancelled MCP request removes its entry from the waiting list
  (`PendingRequest`).
- Calls to HTTP MCP servers release the transport lock before network I/O, so
  independent calls run in parallel.

Image validation ([design](IMAGE_VALIDATION_ARCHITECTURE.md)) is a correctness
change in the same diff. Its performance-related parts are a limit of two
simultaneous decodes, decoding outside the async threads, and remembering images
already validated in a live session.

## 10. Complexity summary

*n* is the number of items named in the row.

| Operation | Before | After | Phase |
|---|---|---|---|
| Undo storage | All files in every snapshot | Each distinct content once | P2 |
| Snapshot, file unchanged since last read in this process | Read and encode | Compare metadata | P2 |
| Prune *c* checkpoints | Parse all contents | Sort by time, O(*c* log *c*) | P2 |
| List sessions, files unchanged | Parse every conversation | One metadata check per session | P1 |
| Show a page of *k* from *n* sessions | O(*n* log *n*) | O(*n* + *k* log *k*) on average | P1 |
| Prune context, *n* messages, up to 32 cuts | Estimate all messages per cut | Estimate all once, then one per cut | P1 |
| Match histories, *r* × *c* | 4-byte score and 1-byte flag per cell | 2 bits per cell and one row | P1 |
| Append to a full job buffer | Recount up to 1 M characters | Proportional to new text, amortized | P1 |
| Open a chat, *e* events and *m* messages | O(*e* × *m*) | O(*e* + *m*) | P2 |
| Draw a frame, *n* entries | Lay out all | Constant work per hidden entry | P2 |

## 11. Rust techniques used

| Technique | Where | Purpose |
|---|---|---|
| `Cow<Value>` | `wire_messages`, `post_chat` | Borrow messages; allocate only replaced ones |
| `Arc<[T]>`, `Arc<Path>` | Tool catalog, undo contents | Share immutable data without copying |
| `#[serde(borrow)]`, `IgnoredAny` | `PersistedCheck` | Validate JSON without building it |
| `std::mem::take` | Turn rollback, `TextBatch` | Move data out instead of cloning |
| Editing through `&mut Value` | Context pruning | Avoid cloning message content |
| Generic function with a closure | `fit_schemas` | One implementation for owned and borrowed tools |
| `Drop` guards | `ProcessGroup`, `PendingRequest` | Clean up on every exit path, including cancellation |
| `Weak` | Tool registry, scheduler | Break reference cycles |
| `select_nth_unstable_by`, `BinaryHeap` | Session pages, pruning | Avoid full sorts and rescans |

Release builds already used `opt-level = 3` and `lto = true`; the profile was not
changed. The only added direct dependency is `ring`, for SHA-256. It was already
part of the build through `rustls`. No `unsafe` code was added for these
optimizations.

## 12. Compatibility

- **Sessions:** the format is the same; only whitespace differs.
- **Undo, older to newer:** checkpoints with embedded contents stay readable.
  This was tested with a checkpoint written by the previous build.
- **Undo, newer to older:** an older build cannot use checkpoints written by this
  one. Conversations are not affected. See [ROLLBACK_GUIDE.md](ROLLBACK_GUIDE.md).
- **Platforms:** the `FileStamp` caches are compiled only on Unix. Elsewhere
  files are read each time.

## 13. Limits and work not done

- **First message.** Loading the model and processing the first prompt took about
  10 s in the test. Harness does not control this.
- **Open input pipe.** `harness -p` waits 3 s for piped text if its input is open
  but silent. Use `</dev/null` or set `HARNESS_STDIN_TIMEOUT_MS`.
- **Session writes.** Each write replaces the whole file, about 20 ms at 5,000
  turns. An append-only journal or SQLite would avoid this but change the storage
  format, for a small gain at this size.
- **Search** reads the sessions it covers; there is no text index.
- **Separate CLI runs** start with empty caches, so the first snapshot in each
  process reads the whole workspace.
- **Power loss.** As before, checkpoint files are replaced atomically but not
  synced to disk. Damaged contents are detected on restore, not repaired.

## 14. Checking a change

```bash
cargo fmt --check
cargo test
cargo test --no-default-features
cargo clippy --all-targets
cargo build --release
```

Run commands with different features one after another, not at the same time.
Some tests have time limits and can fail on an overloaded machine.

For the measured build, all 261 Rust tests passed in three consecutive runs. An
earlier run had 7 failures, all time limits reached under heavy load.

Tests that protect these optimizations:

| Behavior | Test |
|---|---|
| Tools keep their place | `matched_tools_stay_at_the_same_place_for_the_whole_conversation` |
| Common words do not select tools | `ordinal_words_and_substrings_do_not_change_tool_prefix` |
| Only identical reads are shortened | `only_identical_complete_reads_can_reference_an_earlier_result` |
| Catalog is refreshed after changes | `model_catalog_reuses_immutable_snapshot_and_invalidates_on_mutation` |
| Failed turns restore the context | `rollback_restores_projection_without_copying_the_archive` |
| Session list follows other processes | `summary_pages_track_cross_process_updates_and_deletes` |
| Job output survives trimming | `rolling_job_cursor_survives_unicode_and_eviction` |
| Streamed text keeps its order | `streaming_bursts_wake_once_and_preserve_tool_boundaries` |
| Runtime is released | [`tests/resource_lifecycle.rs`](../tests/resource_lifecycle.rs) |

The benchmark scripts are not part of the repository. When measuring again, use
release builds, keep the workspace and session the same for both builds, and
record the machine load.
