//! Regression tests for MEM-08: every committed turn must reach the model
//! context, whatever other writers did in the meantime.

use std::sync::Arc;

use ann_harness::chat::{ChatSession, SessionUsage};
use ann_harness::context::{CompactionRecord, ContextManager, ProjectionSpan, SourceRange};
use ann_harness::sessions::{SessionStore, TurnCommit, TurnFinalize, TurnToolEvent};
use serde_json::{json, Value};

struct Fixture {
    _dir: tempfile::TempDir,
    store: Arc<SessionStore>,
    id: String,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let store = SessionStore::open(&dir.path().join("data"), &ws).unwrap();
    let id = store.create_session(&ws, None).unwrap().id;
    Fixture {
        _dir: dir,
        store,
        id,
    }
}

/// A live client holding its own copy of the conversation.
fn open(f: &Fixture) -> ChatSession {
    let record = f.store.get(&f.id).unwrap();
    let mut chat = ChatSession::default();
    chat.restore_context(record.context, &[]);
    chat
}

/// Run a turn against the client's current copy without refreshing it first,
/// i.e. exactly what a concurrent writer does.
fn turn(f: &Fixture, chat: &mut ChatSession, text: &str) -> TurnCommit {
    let op = format!("op-{text}");
    let reservation = f.store.begin_turn(&f.id, &op, json!(text)).unwrap();
    chat.context.active_turn = Some(op);
    for message in [
        json!({"role": "user", "content": text}),
        json!({"role": "assistant", "content": format!("reply {text}")}),
    ] {
        chat.context.sync_message(message.clone(), 1, "turn");
        chat.messages.push(message);
    }
    chat.context.active_turn = None;
    let commit = f
        .store
        .finalize_turn(&reservation, finalize(text, Some(chat.context.clone())))
        .unwrap();
    chat.apply_commit(&commit);
    commit
}

fn finalize(text: &str, context: Option<ContextManager>) -> TurnFinalize {
    TurnFinalize {
        assistant_content: json!(format!("reply {text}")),
        tool_events: Vec::new(),
        outcome: "completed".into(),
        stop_reason: "completed".into(),
        provider_finish_reason: None,
        usage_delta: Some(SessionUsage {
            total_tokens: 14,
            requests: 1,
            ..Default::default()
        }),
        context,
    }
}

fn users(messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].as_str().unwrap().to_string())
        .collect()
}

/// Replace the first `count` projection messages with a summary.
fn compact(context: &mut ContextManager, count: usize) {
    let end = context.projection_spans[count - 1].end;
    let range = SourceRange { start: 1, end };
    context
        .projection
        .splice(..count, [json!({"role": "user", "content": "SUMMARY"})]);
    context.projection_spans.splice(
        ..count,
        [ProjectionSpan {
            start: 1,
            end,
            summary_id: Some("cmp".into()),
        }],
    );
    context.compactions.push(CompactionRecord {
        id: "cmp".into(),
        requested_backend: Default::default(),
        backend: Default::default(),
        fallback_reason: None,
        degraded: false,
        source_range: range,
        retained_range: None,
        projection_version: 1,
        before_tokens: 0,
        after_tokens: 0,
        summary: "SUMMARY".into(),
        model: String::new(),
        provider: String::new(),
        usage: Default::default(),
        package_version: None,
        remote_id: None,
        timestamp: chrono::Utc::now(),
    });
}

#[test]
fn stale_writers_merge_instead_of_replacing_the_context() {
    let f = fixture();
    let mut a = open(&f);
    turn(&f, &mut a, "base");
    let (mut b, mut c) = (open(&f), open(&f));
    assert!(turn(&f, &mut a, "from-a").context.is_none());
    assert!(turn(&f, &mut b, "from-b").context.is_some());
    turn(&f, &mut c, "from-c");
    let expected = ["base", "from-a", "from-b", "from-c"];
    let record = f.store.get(&f.id).unwrap();
    assert_eq!(users(&record.context.projection), expected);
    assert_eq!(users(&c.messages), expected, "live copy adopts the merge");
    assert_eq!(record.usage.total_tokens, 14 * 4);
    // A stale client catches up before its next request.
    assert!(a.refresh_from(&record.context, &record.usage));
    assert_eq!(users(&a.messages), expected);
    assert!(!a.refresh_from(&record.context, &record.usage));
}

#[test]
fn retried_finalize_does_not_duplicate_messages_or_usage() {
    let f = fixture();
    let reservation = f.store.begin_turn(&f.id, "op", json!("once")).unwrap();
    f.store
        .finalize_turn(&reservation, finalize("once", None))
        .unwrap();
    let again = f
        .store
        .finalize_turn(&reservation, finalize("once", None))
        .unwrap();
    assert!(again.duplicate);
    let record = f.store.get(&f.id).unwrap();
    assert_eq!(record.messages.len(), 2);
    assert_eq!(record.usage.total_tokens, 14);
    assert_eq!(users(&record.context.projection), ["once"]);
}

#[test]
fn turn_without_snapshot_is_rebuilt_with_its_tool_exchange() {
    let f = fixture();
    let reservation = f.store.begin_turn(&f.id, "op", json!("use tools")).unwrap();
    let mut done = finalize("use tools", None);
    for (step, tool) in [(1, "read_file"), (1, "list_dir"), (2, "grep")] {
        done.tool_events.push(TurnToolEvent {
            step,
            tool: tool.into(),
            arguments: json!({"path": tool}),
            output: format!("out {tool}"),
            is_error: false,
        });
    }
    f.store.finalize_turn(&reservation, done).unwrap();
    let messages = f.store.get(&f.id).unwrap().context.projection;
    let roles: Vec<&str> = messages
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        [
            "user",
            "assistant",
            "tool",
            "tool",
            "assistant",
            "tool",
            "assistant"
        ]
    );
    assert_eq!(
        messages[1]["tool_calls"][1]["id"],
        messages[3]["tool_call_id"]
    );
    assert_eq!(messages[5]["content"], "out grep");
}

#[test]
fn reserved_and_aborted_turns_stay_out_of_the_context() {
    let f = fixture();
    let mut a = open(&f);
    turn(&f, &mut a, "base");
    let pending = f.store.begin_turn(&f.id, "op-x", json!("pending")).unwrap();
    assert_eq!(
        users(&f.store.get(&f.id).unwrap().context.projection),
        ["base"]
    );
    f.store
        .abort_turn(&pending, "turn_cancelled", json!({}), None)
        .unwrap();
    assert_eq!(
        users(&f.store.get(&f.id).unwrap().context.projection),
        ["base"]
    );
}

#[test]
fn compaction_is_rebased_onto_newer_turns_and_obsolete_ones_are_discarded() {
    let f = fixture();
    let mut a = open(&f);
    turn(&f, &mut a, "one");
    turn(&f, &mut a, "two");
    let mut b = open(&f);
    let mut stale = open(&f);
    compact(&mut a.context, 2);
    turn(&f, &mut b, "during");
    let commit = f.store.set_context_state(&f.id, &a.context).unwrap();
    assert!(commit.applied);
    assert_eq!(
        users(&commit.context.projection),
        ["SUMMARY", "two", "during"]
    );
    assert_eq!(commit.context.history.len(), 6);
    // A second compaction computed from before that one lost the race.
    stale.context.compactions.clear();
    compact(&mut stale.context, 4);
    stale.context.compactions[0].id = "other".into();
    let commit = f.store.set_context_state(&f.id, &stale.context).unwrap();
    assert!(!commit.applied);
    assert_eq!(
        users(&commit.context.projection),
        ["SUMMARY", "two", "during"]
    );
}

#[test]
fn turn_finishing_after_a_compaction_keeps_the_compaction() {
    let f = fixture();
    let mut a = open(&f);
    turn(&f, &mut a, "one");
    turn(&f, &mut a, "two");
    let mut slow = open(&f);
    compact(&mut a.context, 2);
    f.store.set_context_state(&f.id, &a.context).unwrap();
    turn(&f, &mut slow, "late");
    let context = f.store.get(&f.id).unwrap().context;
    assert_eq!(users(&context.projection), ["SUMMARY", "two", "late"]);
    assert_eq!(context.compactions.len(), 1);
}

#[test]
fn missing_turn_is_restored_in_order_and_never_attributed_to_a_summary() {
    let f = fixture();
    let mut a = open(&f);
    for text in ["one", "two", "three", "four"] {
        turn(&f, &mut a, text);
    }
    let turns: Vec<_> = ["one", "two", "three", "four"]
        .iter()
        .map(|text| ann_harness::context::CommittedTurn {
            turn_ref: format!("op-{text}"),
            messages: vec![
                json!({"role": "user", "content": text}),
                json!({"role": "assistant", "content": format!("reply {text}")}),
            ],
            complete: true,
        })
        .collect();
    // Plain loss in the middle.
    let mut plain = ContextManager::default();
    plain.append_entries(
        &a.context
            .history
            .iter()
            .filter(|e| e.turn_ref.as_deref() != Some("op-two"))
            .cloned()
            .collect::<Vec<_>>(),
    );
    // The same loss, hidden below a summary of "one" and "three".
    let mut summarized = plain.clone();
    compact(&mut summarized, 4);
    assert_eq!(plain.reconcile(&turns), 1);
    assert_eq!(users(&plain.projection), ["one", "two", "three", "four"]);
    assert_eq!(summarized.reconcile(&turns), 1);
    assert_eq!(users(&summarized.projection), ["SUMMARY", "two", "four"]);
    assert_eq!(summarized.projection_spans[0].end, 4);
    for context in [&mut plain, &mut summarized] {
        assert!(context.history.windows(2).all(|w| w[0].seq < w[1].seq));
        assert_eq!(context.history.len(), 8);
        assert_eq!(
            context.history.last().unwrap().seq + 1,
            context.history_next_seq
        );
        let before = context.clone();
        assert_eq!(context.reconcile(&turns), 0, "repair is idempotent");
        assert_eq!(*context, before);
    }
}

#[test]
fn entries_without_references_are_linked_not_duplicated() {
    let f = fixture();
    let mut a = open(&f);
    for text in ["same", "same2", "/greet Ann"] {
        turn(&f, &mut a, text);
    }
    let path = f.store.sessions_dir().join(format!("{}.json", f.id));
    let mut raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for entry in raw["context"]["history"].as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("turn_ref");
    }
    // The prompt the model saw was expanded from a slash command.
    raw["context"]["history"][4]["message"]["content"] = json!("Say hello to Ann");
    raw["context"]["projection"][4]["content"] = json!("Say hello to Ann");
    std::fs::write(&path, raw.to_string()).unwrap();
    let record = f.store.get(&f.id).unwrap();
    assert_eq!(
        users(&record.context.projection),
        ["same", "same2", "Say hello to Ann"]
    );
    assert!(record.context.fully_referenced());
}

#[test]
fn rewind_keeps_foreign_turns_and_redo_restores_only_its_target() {
    let f = fixture();
    let mut a = open(&f);
    turn(&f, &mut a, "base");
    let s0 = a.context.clone();
    turn(&f, &mut a, "own-1");
    let s1 = a.context.clone();
    turn(&f, &mut a, "own-2");
    let s2 = a.context.clone();
    let mut b = open(&f);
    turn(&f, &mut b, "foreign");
    let messages = || {
        let record = f.store.get(&f.id).unwrap();
        let stored: Vec<Value> = record
            .messages
            .iter()
            .map(|m| json!({"role": m.role, "content": m.content}))
            .collect();
        let mut projected = users(&record.context.projection);
        let mut stored = users(&stored);
        projected.sort();
        stored.sort();
        assert_eq!(projected, stored, "history and context agree");
        stored
    };
    let (_, removed) = f.store.rewind_conversation(&f.id, &s2, &s0, &[]).unwrap();
    assert_eq!(removed.len(), 4);
    assert_eq!(messages(), ["base", "foreign"]);
    f.store
        .rewind_conversation(&f.id, &s0, &s1, &removed)
        .unwrap();
    assert_eq!(messages(), ["base", "foreign", "own-1"]);
}

#[test]
fn undo_into_a_compacted_range_expands_the_remaining_originals() {
    let f = fixture();
    let mut a = open(&f);
    for text in ["one", "two", "three"] {
        turn(&f, &mut a, text);
    }
    compact(&mut a.context, 4);
    assert_eq!(a.context.rewind_turns(2), 2);
    assert_eq!(users(&a.context.projection), ["one"]);
    assert_eq!(a.context.history.len(), 2);
}

#[test]
fn fork_copies_history_and_context_consistently() {
    let f = fixture();
    let mut a = open(&f);
    turn(&f, &mut a, "base");
    f.store
        .begin_turn(&f.id, "op-inflight", json!("inflight"))
        .unwrap();
    let ws = std::path::PathBuf::from(f.store.get(&f.id).unwrap().workspace_root);
    let fork = f.store.fork_session(&f.id, &ws, None).unwrap();
    let loaded = f.store.get(&fork.id).unwrap();
    assert_eq!(users(&loaded.context.projection), ["base"]);
    assert!(loaded.context.fully_referenced());
}

/// A process killed while saving leaves a partial temporary file behind.
#[test]
fn partial_files_of_interrupted_saves_are_removed_on_open() {
    let mut f = fixture();
    let mut chat = open(&f);
    turn(&f, &mut chat, "KEPT");
    let dir = f.store.sessions_dir().to_path_buf();
    let partial = dir.join(format!(".{}.json.tmp-99999-1", f.id));
    let orphan = dir.join(".ses-never-committed.json.tmp-99999-2");
    let workspaces = dir.parent().unwrap().join(".workspaces.json.tmp-99999-3");
    let unrelated = dir.join(".note.txt");
    for path in [&partial, &orphan, &workspaces, &unrelated] {
        std::fs::write(path, "{\"messages\": [\"PRIVATE").unwrap();
    }
    let before = std::fs::read(dir.join(format!("{}.json", f.id))).unwrap();

    let ws = f._dir.path().join("ws");
    f.store = SessionStore::open(&f._dir.path().join("data"), &ws).unwrap();
    assert!(!partial.exists() && !orphan.exists() && !workspaces.exists());
    assert!(
        unrelated.exists(),
        "only our own temporary files are touched"
    );
    assert_eq!(
        std::fs::read(dir.join(format!("{}.json", f.id))).unwrap(),
        before
    );
    assert_eq!(f.store.get(&f.id).unwrap().messages.len(), 2);
}
