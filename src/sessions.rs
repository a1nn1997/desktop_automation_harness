//! Persistent session records and the DeepSeek Harness session query/control
//! tools: `list_session`, `list_workspace`, `session_search`, `session_trace`,
//! `session_event_read`, `session_event_search`, `session_event_trace` and
//! `session_send_message`.
//!
//! Sessions are stored as pretty JSON files under `<data_dir>/sessions/`.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(unix)]
use std::os::unix::io::AsRawFd;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::chat::SessionUsage;
use crate::context::{CommittedTurn, ContextManager};
use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, opt_bool, opt_str, opt_u64, req_str, ToolRegistry};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMessage {
    /// Stable unique message identifier (legacy files are normalized on read).
    #[serde(default)]
    pub id: String,
    pub role: String,
    /// Text or structured content.
    pub content: Value,
    pub timestamp: DateTime<Utc>,
    /// Operation/turn identifier for idempotent turn reservation and recovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
}

impl SessionMessage {
    pub fn text(&self) -> String {
        match &self.content {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEvent {
    pub seq: u64,
    /// Stable unique event identifier (legacy files are normalized on read).
    #[serde(default)]
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub timestamp: DateTime<Utc>,
    #[serde(default)]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
}

impl SessionEvent {
    pub fn searchable(&self) -> String {
        if self.data.is_null() {
            self.kind.clone()
        } else {
            format!("{}\n{}", self.kind, self.data)
        }
        .to_lowercase()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub workspace_id: String,
    pub workspace_root: String,
    #[serde(default)]
    pub title: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub messages: Vec<SessionMessage>,
    #[serde(default)]
    pub events: Vec<SessionEvent>,
    #[serde(default = "default_next_seq")]
    pub next_seq: u64,
    #[serde(default)]
    pub inbox: Vec<Value>,
    /// Persisted provider-reported token usage and turn counters so reopening a
    /// session keeps `/usage`, `/stats` and one-shot result metadata consistent.
    #[serde(default)]
    pub usage: SessionUsage,
    /// Shared recoverable context manager state: committed history, bounded
    /// projection spans, compaction records and backend/degraded metadata.
    #[serde(default)]
    pub context: ContextManager,
    /// Monotonic committed revision. Every successful mutation increments it.
    #[serde(default = "default_revision")]
    pub revision: u64,
}

fn default_next_seq() -> u64 {
    1
}

fn default_revision() -> u64 {
    1
}

/// Durable reservation returned by [`SessionStore::begin_turn`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnReservation {
    pub session_id: String,
    pub operation_id: String,
    pub user_message_id: String,
    /// Revision observed immediately before reserving this turn.
    pub base_revision: u64,
    /// Revision committed by the reservation transaction.
    pub reserved_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnToolEvent {
    pub step: usize,
    pub tool: String,
    pub arguments: Value,
    pub output: String,
    pub is_error: bool,
}

/// Finalization payload for a reserved turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnFinalize {
    pub assistant_content: Value,
    #[serde(default)]
    pub tool_events: Vec<TurnToolEvent>,
    pub outcome: String,
    pub stop_reason: String,
    #[serde(default)]
    pub provider_finish_reason: Option<String>,
    #[serde(default)]
    pub usage_delta: Option<SessionUsage>,
    /// Optional context manager snapshot committed atomically with the turn so
    /// context persistence does not add a separate revision or race another
    /// writer's finalized turn.
    #[serde(default)]
    pub context: Option<ContextManager>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnCommit {
    pub session_id: String,
    pub operation_id: String,
    pub assistant_message_id: String,
    pub revision: u64,
    /// True when a retried finalize/abort observed an already terminal turn.
    pub duplicate: bool,
    /// True when another writer advanced the session during model execution and
    /// this turn merged onto the newer committed state.
    pub merged: bool,
    /// Committed context when it differs from the snapshot the writer passed in
    /// (other turns were merged or recovered). Live sessions must adopt it.
    #[serde(default)]
    pub context: Option<ContextManager>,
    #[serde(default)]
    pub context_revision: u64,
    /// Cumulative session usage after this commit.
    #[serde(default)]
    pub usage: SessionUsage,
}

/// Result of committing a context-only change such as a compaction.
#[derive(Debug, Clone)]
pub struct ContextCommit {
    /// Context now stored for the session.
    pub context: ContextManager,
    /// False when the submitted snapshot was obsolete and was discarded.
    pub applied: bool,
}

/// Group the authoritative messages into turns, ordered by when each turn was
/// committed. Reserved turns still waiting for a reply are left out.
fn committed_turns(record: &SessionRecord) -> Vec<(CommittedTurn, Vec<usize>)> {
    let mut started = HashSet::new();
    let mut completed = HashSet::new();
    let mut tools: HashMap<&str, Vec<&SessionEvent>> = HashMap::new();
    for event in &record.events {
        let Some(op) = event.operation_id.as_deref() else {
            continue;
        };
        match event.kind.as_str() {
            "turn_started" => {
                started.insert(op);
            }
            "turn_completed" => {
                completed.insert(op);
            }
            "tool_call" => tools.entry(op).or_default().push(event),
            _ => {}
        }
    }
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    let mut by_op: HashMap<&str, usize> = HashMap::new();
    let mut open: Option<usize> = None;
    for (i, message) in record.messages.iter().enumerate() {
        if let Some(op) = message.operation_id.as_deref() {
            open = None;
            if started.contains(op) && !completed.contains(op) {
                continue;
            }
            let at = *by_op.entry(op).or_insert_with(|| {
                groups.push((op.to_string(), Vec::new()));
                groups.len() - 1
            });
            groups[at].1.push(i);
        } else if let Some(at) = open.filter(|_| message.role != "user") {
            groups[at].1.push(i);
        } else {
            groups.push((format!("msg:{}", message.id), vec![i]));
            open = Some(groups.len() - 1);
        }
    }
    groups.sort_by_key(|(_, indexes)| indexes.last().copied());
    groups
        .into_iter()
        .map(|(turn_ref, indexes)| {
            let mut messages = Vec::new();
            for &i in &indexes {
                let message = &record.messages[i];
                if message.role == "assistant" {
                    if let Some(events) = tools.remove(turn_ref.as_str()) {
                        messages.extend(recorded_tool_exchange(&turn_ref, &events));
                    }
                }
                let blank = match &message.content {
                    Value::Null => true,
                    Value::String(text) => text.trim().is_empty(),
                    _ => false,
                };
                if !blank {
                    messages.push(json!({"role": message.role, "content": message.content}));
                }
            }
            let complete = indexes
                .iter()
                .any(|&i| record.messages[i].role == "assistant");
            (
                CommittedTurn {
                    turn_ref,
                    messages,
                    complete,
                },
                indexes,
            )
        })
        .collect()
}

/// Rebuild the provider-visible tool calls and results of a turn from its
/// recorded events. Nothing is executed.
fn recorded_tool_exchange(turn_ref: &str, events: &[&SessionEvent]) -> Vec<Value> {
    let mut out = Vec::new();
    for step in events.chunk_by(|a, b| a.data["step"] == b.data["step"]) {
        let id = |n: usize| format!("recorded-{turn_ref}-{}-{n}", step[0].seq);
        let calls: Vec<Value> = step
            .iter()
            .enumerate()
            .map(|(n, event)| {
                let arguments = match &event.data["arguments"] {
                    Value::Null => "{}".to_string(),
                    other => other.to_string(),
                };
                json!({
                    "id": id(n),
                    "type": "function",
                    "function": {"name": event.data["tool"], "arguments": arguments},
                })
            })
            .collect();
        out.push(json!({"role": "assistant", "content": null, "tool_calls": calls}));
        for (n, event) in step.iter().enumerate() {
            out.push(json!({
                "role": "tool",
                "tool_call_id": id(n),
                "content": event.data["output"].as_str().unwrap_or_default(),
            }));
        }
    }
    out
}

/// Rebuild any committed turn the context projection is missing. Returns true
/// when the projection had to be repaired.
fn reconcile_context(record: &mut SessionRecord) -> bool {
    if record.messages.is_empty() {
        return false;
    }
    let started = std::time::Instant::now();
    tracing::debug!(
        event = "context_reconciliation_started",
        session = %record.id,
        session_revision = record.revision,
        context_revision = record.context.context_revision,
    );
    let turns: Vec<CommittedTurn> = committed_turns(record)
        .into_iter()
        .map(|(turn, _)| turn)
        .collect();
    let legacy = record.context.is_empty();
    let rebuilt = record.context.reconcile(&turns);
    tracing::debug!(
        event = "context_reconciliation_completed",
        session = %record.id,
        committed_turns = turns.len(),
        rebuilt_turns = rebuilt,
        context_rebuild_duration_ms = started.elapsed().as_millis() as u64,
    );
    if rebuilt > 0 && !legacy {
        tracing::info!(
            event = "context_projection_rebuilt",
            session = %record.id,
            session_revision = record.revision,
            context_revision = record.context.context_revision,
            rebuilt_turns = rebuilt,
            context_rebuild_duration_ms = started.elapsed().as_millis() as u64,
            "rebuilt committed turns missing from the model context"
        );
    }
    rebuilt > 0
}

/// Commit one finalized turn into the stored context. The caller's snapshot
/// replaces the stored context only if nobody changed it since the snapshot was
/// taken; otherwise just this turn's entries are appended to the newer context.
/// Returns true when the stored result differs from the caller's snapshot.
fn commit_turn_context(
    record: &mut SessionRecord,
    operation_id: &str,
    snapshot: Option<ContextManager>,
) -> bool {
    let next_revision = record.context.context_revision.saturating_add(1);
    let mut differs = snapshot.is_none();
    if let Some(snapshot) = snapshot {
        if snapshot.context_revision == record.context.context_revision {
            record.context = snapshot;
        } else {
            differs = true;
            tracing::info!(
                event = "context_revision_conflict",
                session = %record.id,
                session_revision = record.revision,
                context_revision = record.context.context_revision,
                snapshot_revision = snapshot.context_revision,
                revision_conflict_count = crate::metrics::record_revision_conflict(),
                "appending turn to newer committed context"
            );
            let own = snapshot.turn_entries(operation_id);
            record.context.append_entries(&own);
            record.context.projection_version += 1;
        }
    }
    differs |= reconcile_context(record);
    record.context.context_revision = next_revision;
    differs
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub id: String,
    pub title: String,
    pub path: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct WorkspaceFile {
    #[serde(default)]
    workspaces: Vec<WorkspaceRecord>,
}

/// Stable short workspace id derived from the canonical path.
fn validate_session_id(id: &str) -> Result<String> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        bail!("session id must not be empty");
    }
    if trimmed.len() > 96 {
        bail!("session id `{trimmed}` is too long (max 96 characters)");
    }
    if trimmed.starts_with('.')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        bail!("session id `{trimmed}` may only contain letters, digits, '-', '_' and '.'");
    }
    Ok(trimmed.to_string())
}

pub fn workspace_id_for(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut hasher = DefaultHasher::new();
    canonical.to_string_lossy().hash(&mut hasher);
    format!("ws-{:016x}", hasher.finish())
}

fn workspace_title(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
const MAX_OPERATION_ID_CHARS: usize = 200;

/// Advisory cross-process lock backed by `flock` (released automatically on
/// process exit/crash). The lock is held only for short JSON transactions, never
/// across model inference or tool execution.
struct FileLock {
    file: File,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let _ = &self.file;
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = &self.file;
        }
    }
}

fn acquire_file_lock(path: &Path, exclusive: bool) -> Result<FileLock> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating lock directory {}", parent.display()))?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("opening lock file {}", path.display()))?;
    #[cfg(unix)]
    {
        let op = if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH
        };
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), op) };
            if rc == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(anyhow!("locking {}: {err}", path.display()));
            }
        }
    }
    Ok(FileLock { file })
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("path {} has no parent directory", path.display()))?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("invalid path {}", path.display()))?;
    let tmp = parent.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let write_result = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts
            .open(&tmp)
            .with_context(|| format!("creating temp file {}", tmp.display()))?;
        // Stream compact JSON: no session-sized buffer and no indentation to sync.
        let mut writer = BufWriter::with_capacity(64 * 1024, &file);
        serde_json::to_writer(&mut writer, value).context("serializing JSON state")?;
        writer
            .flush()
            .with_context(|| format!("writing temp file {}", tmp.display()))?;
        drop(writer);
        file.sync_all()
            .with_context(|| format!("syncing temp file {}", tmp.display()))?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)
                .ok()
                .map(|m| m.permissions().mode() & 0o777)
                .filter(|m| *m & 0o077 == 0)
                .unwrap_or(0o600);
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode));
        }
        std::fs::rename(&tmp, path)
            .with_context(|| format!("atomically replacing {}", path.display()))?;
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_result
}

fn normalize_record(session_id: &str, record: &mut SessionRecord) {
    if record.id.trim().is_empty() {
        record.id = session_id.to_string();
    }
    if record.revision == 0 {
        record.revision = 1;
    }
    // Legacy inbox entries predate stable inbox ids; give every pending entry a
    // durable identity so claim/acknowledge can be idempotent across turns.
    let mut inbox_ids = HashSet::new();
    for (idx, entry) in record.inbox.iter_mut().enumerate() {
        let Some(obj) = entry.as_object_mut() else {
            continue;
        };
        let valid = obj
            .get("id")
            .and_then(Value::as_str)
            .map(|id| !id.trim().is_empty() && inbox_ids.insert(id.to_string()))
            .unwrap_or(false);
        if !valid {
            let mut candidate = format!("msgq-legacy-{idx:08}");
            let mut n = 0usize;
            while !inbox_ids.insert(candidate.clone()) {
                n += 1;
                candidate = format!("msgq-legacy-{idx:08}-{n}");
            }
            obj.insert("id".into(), json!(candidate));
        }
        obj.entry("from".to_string())
            .or_insert_with(|| json!("lead"));
        obj.entry("delivered".to_string())
            .or_insert_with(|| json!(false));
    }
    let mut message_ids = HashSet::new();
    for (idx, message) in record.messages.iter_mut().enumerate() {
        let valid = !message.id.trim().is_empty() && message_ids.insert(message.id.clone());
        if !valid {
            let mut candidate = format!("msg-legacy-{idx:08}");
            let mut n = 0usize;
            while !message_ids.insert(candidate.clone()) {
                n += 1;
                candidate = format!("msg-legacy-{idx:08}-{n}");
            }
            message.id = candidate;
        }
    }
    let mut event_ids = HashSet::new();
    let mut max_seq = 0u64;
    for (idx, event) in record.events.iter_mut().enumerate() {
        if event.seq == 0 || event.seq <= max_seq {
            event.seq = max_seq.saturating_add(1);
        }
        max_seq = event.seq;
        let valid = !event.id.trim().is_empty() && event_ids.insert(event.id.clone());
        if !valid {
            let mut candidate = format!("evt-legacy-{idx:08}");
            let mut n = 0usize;
            while !event_ids.insert(candidate.clone()) {
                n += 1;
                candidate = format!("evt-legacy-{idx:08}-{n}");
            }
            event.id = candidate;
        }
    }
    if record.next_seq <= max_seq {
        record.next_seq = max_seq.saturating_add(1);
    }
}

fn new_message(
    role: &str,
    content: Value,
    operation_id: Option<String>,
    now: DateTime<Utc>,
) -> SessionMessage {
    SessionMessage {
        id: format!("msg-{}", Uuid::new_v4().simple()),
        role: role.to_string(),
        content,
        timestamp: now,
        operation_id,
    }
}

fn push_event_locked(
    record: &mut SessionRecord,
    kind: &str,
    operation_id: Option<String>,
    data: Value,
    now: DateTime<Utc>,
) -> SessionEvent {
    let seq = record.next_seq;
    record.next_seq = record.next_seq.saturating_add(1);
    let event = SessionEvent {
        seq,
        id: format!("evt-{}", Uuid::new_v4().simple()),
        kind: kind.to_string(),
        timestamp: now,
        data,
        operation_id,
    };
    record.events.push(event.clone());
    event
}

fn unix_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) only probes existence/permission; no signal is sent.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            true
        } else {
            matches!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::EPERM)
            )
        }
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn clear_inbox_claim(obj: &mut serde_json::Map<String, Value>) {
    obj.remove("claimed_by");
    obj.remove("claimed_pid");
    obj.remove("claimed_at");
}

fn inbox_claim_is_stale(
    events: &[SessionEvent],
    messages: &[SessionMessage],
    obj: &serde_json::Map<String, Value>,
) -> bool {
    let Some(owner) = obj.get("claimed_by").and_then(Value::as_str) else {
        return false;
    };
    let terminal = events.iter().any(|e| {
        e.operation_id.as_deref() == Some(owner)
            && matches!(
                e.kind.as_str(),
                "turn_completed"
                    | "turn_aborted"
                    | "turn_cancelled"
                    | "turn_error"
                    | "turn_incomplete"
            )
    });
    let started = events
        .iter()
        .any(|e| e.kind == "turn_started" && e.operation_id.as_deref() == Some(owner));
    let reserved_message = messages
        .iter()
        .any(|m| m.operation_id.as_deref() == Some(owner));
    if terminal || !started || !reserved_message {
        return true;
    }
    match obj.get("claimed_pid").and_then(Value::as_u64) {
        Some(pid) => !unix_process_alive(pid as u32),
        None => true,
    }
}

fn release_inbox_claims_locked(record: &mut SessionRecord, operation_id: &str) -> usize {
    let mut released = 0usize;
    for entry in record.inbox.iter_mut() {
        let Some(obj) = entry.as_object_mut() else {
            continue;
        };
        if obj.get("claimed_by").and_then(Value::as_str) == Some(operation_id) {
            clear_inbox_claim(obj);
            released += 1;
        }
    }
    released
}

fn acknowledge_inbox_locked(
    record: &mut SessionRecord,
    operation_id: &str,
    now: DateTime<Utc>,
) -> Vec<Value> {
    let mut delivered = Vec::new();
    record.inbox.retain(|entry| {
        let owned = entry.get("claimed_by").and_then(Value::as_str) == Some(operation_id);
        if owned {
            delivered.push(entry.clone());
        }
        !owned
    });
    for entry in &delivered {
        push_event_locked(
            record,
            "session_message_delivered",
            Some(operation_id.to_string()),
            json!({
                "inbox_id": entry.get("id").cloned().unwrap_or(Value::Null),
                "from": entry.get("from").cloned().unwrap_or_else(|| json!("lead")),
                "message": entry.get("message").cloned().unwrap_or(Value::Null),
                "queued_at": entry.get("timestamp").cloned().unwrap_or(Value::Null),
                "delivered_at": now,
                "operation_id": operation_id,
            }),
            now,
        );
    }
    delivered
}

fn maybe_set_title(record: &mut SessionRecord, role: &str, content: &Value) {
    if record.title.is_none() && role == "user" {
        let text = match content {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            record.title = Some(trimmed.chars().take(80).collect());
        }
    }
}

fn validate_operation_id(operation_id: &str) -> Result<String> {
    let trimmed = operation_id.trim();
    if trimmed.is_empty() {
        bail!("operation identifier must not be empty");
    }
    if trimmed.chars().count() > MAX_OPERATION_ID_CHARS {
        bail!(
            "operation identifier exceeds {} characters",
            MAX_OPERATION_ID_CHARS
        );
    }
    Ok(trimmed.to_string())
}

/// What a commit verifies. The whole file is still read and checked as JSON, but
/// without building a second copy of the conversation.
#[derive(Deserialize)]
struct PersistedCheck<'a> {
    #[serde(borrow)]
    id: std::borrow::Cow<'a, str>,
    revision: u64,
    next_seq: u64,
    messages: Vec<serde::de::IgnoredAny>,
    events: Vec<serde::de::IgnoredAny>,
}

/// Small, immutable sidebar/list data only. Full conversations are always
/// loaded from the authoritative file under the session lock.
#[derive(Serialize)]
pub(crate) struct SessionSummary {
    pub(crate) id: String,
    pub(crate) title: Option<String>,
    workspace_id: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    last_activity_at: DateTime<Utc>,
    archived: bool,
    message_count: usize,
    event_count: usize,
    revision: u64,
}

impl From<SessionRecord> for SessionSummary {
    fn from(s: SessionRecord) -> Self {
        Self {
            id: s.id,
            title: s.title,
            workspace_id: s.workspace_id,
            created_at: s.created_at,
            updated_at: s.updated_at,
            last_activity_at: s
                .messages
                .iter()
                .rev()
                .find(|m| m.role == "user")
                .map(|m| m.timestamp)
                .unwrap_or(s.created_at),
            archived: s.archived,
            message_count: s.messages.len(),
            event_count: s.events.len(),
            revision: s.revision,
        }
    }
}

#[cfg(unix)]
#[derive(PartialEq, Eq)]
pub(crate) struct FileStamp {
    device: u64,
    inode: u64,
    mode: u32,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
#[cfg(unix)]
impl FileStamp {
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    pub(crate) fn mode(&self) -> u32 {
        self.mode
    }

    /// Last changed long enough ago that another write would get a new time.
    pub(crate) fn is_settled(&self) -> bool {
        let now = Utc::now();
        let (secs, nanos) = self.changed.max(self.modified);
        (now.timestamp(), i64::from(now.timestamp_subsec_nanos())) > (secs + 2, nanos)
    }

    pub(crate) fn read(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = path.metadata().ok()?;
        Some(Self {
            device: m.dev(),
            inode: m.ino(),
            mode: m.mode(),
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
}

pub struct SessionStore {
    #[cfg(unix)]
    summaries: Mutex<HashMap<String, (FileStamp, Arc<SessionSummary>)>>,
    sessions_dir: PathBuf,
    workspace_path: PathBuf,
    workspaces: Mutex<Vec<WorkspaceRecord>>,
    current_session: Mutex<Option<String>>,
}

impl SessionStore {
    pub fn open(data_dir: &Path, current_workspace: &Path) -> Result<Arc<Self>> {
        let sessions_dir = data_dir.join("sessions");
        std::fs::create_dir_all(&sessions_dir)
            .with_context(|| format!("creating {}", sessions_dir.display()))?;
        std::fs::create_dir_all(sessions_dir.join(".locks"))
            .with_context(|| format!("creating {}", sessions_dir.join(".locks").display()))?;
        let workspace_path = data_dir.join("workspaces.json");
        let store = Arc::new(Self {
            sessions_dir,
            #[cfg(unix)]
            summaries: Mutex::new(HashMap::new()),
            workspace_path,
            workspaces: Mutex::new(Vec::new()),
            current_session: Mutex::new(None),
        });
        store.remove_interrupted_writes();
        store.ensure_workspace(current_workspace)?;
        Ok(store)
    }

    pub fn sessions_dir(&self) -> &Path {
        &self.sessions_dir
    }

    fn locks_dir(&self) -> PathBuf {
        self.sessions_dir.join(".locks")
    }

    fn session_lock_path(&self, session_id: &str) -> PathBuf {
        self.locks_dir().join(format!("{session_id}.lock"))
    }

    fn lock_session(&self, session_id: &str, exclusive: bool) -> Result<FileLock> {
        let id = validate_session_id(session_id)?;
        acquire_file_lock(&self.session_lock_path(&id), exclusive)
    }

    fn lock_workspaces(&self, exclusive: bool) -> Result<FileLock> {
        acquire_file_lock(&self.locks_dir().join("workspaces.lock"), exclusive)
    }

    fn session_path(&self, session_id: &str) -> Result<PathBuf> {
        let id = validate_session_id(session_id)?;
        Ok(self.sessions_dir.join(format!("{id}.json")))
    }

    /// Delete temporary files left by a process that died while saving. Writers
    /// hold the exclusive lock from creating such a file until renaming it, so
    /// any that exist while this holds the lock are abandoned. The committed
    /// session next to them is complete and is not touched.
    fn remove_interrupted_writes(&self) {
        let abandoned = |dir: &Path| -> Vec<(PathBuf, String)> {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().to_str()?.to_string();
                    let (target, _) = name.strip_prefix('.')?.split_once(".json.tmp-")?;
                    Some((entry.path(), target.to_string()))
                })
                .collect()
        };
        let mut removed = 0;
        for (path, id) in abandoned(&self.sessions_dir) {
            if let Ok(_lock) = self.lock_session(&id, true) {
                removed += usize::from(std::fs::remove_file(path).is_ok());
            }
        }
        for (path, target) in abandoned(self.workspace_path.parent().unwrap_or(Path::new("."))) {
            if target != "workspaces" {
                continue;
            }
            if let Ok(_lock) = self.lock_workspaces(true) {
                removed += usize::from(std::fs::remove_file(path).is_ok());
            }
        }
        if removed > 0 {
            tracing::info!(
                event = "session_recovery_completed",
                removed_partial_files = removed,
                "removed partial files of interrupted session writes"
            );
        }
    }

    fn read_record_unlocked(&self, session_id: &str) -> Result<SessionRecord> {
        let mut record = self.read_history_unlocked(session_id)?;
        reconcile_context(&mut record);
        Ok(record)
    }

    // Listing and searching inspect history, never the model projection.
    fn read_history_unlocked(&self, session_id: &str) -> Result<SessionRecord> {
        let id = validate_session_id(session_id)?;
        let path = self.session_path(&id)?;
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                bail!("unknown session `{id}`")
            }
            Err(err) => {
                return Err(anyhow!(err)).with_context(|| format!("reading {}", path.display()))
            }
        };
        let mut record: SessionRecord = serde_json::from_str(&text).with_context(|| {
            format!(
                "session `{id}` is corrupt or truncated ({})",
                path.display()
            )
        })?;
        if record.id != id {
            bail!(
                "session file {} declares mismatched id `{}` (expected `{id}`)",
                path.display(),
                record.id
            );
        }
        normalize_record(&id, &mut record);
        Ok(record)
    }

    /// True when the session is still stored.
    pub fn exists(&self, session_id: &str) -> bool {
        self.session_path(session_id).is_ok_and(|p| p.exists())
    }

    fn commit_record(&self, record: &SessionRecord) -> Result<()> {
        let id = validate_session_id(&record.id)?;
        if record.id != id {
            bail!("session id mismatch while committing `{}`", record.id);
        }
        let path = self.session_path(&id)?;
        let started = std::time::Instant::now();
        write_json_atomic(&path, record)?;
        // Verify the committed file by reading and parsing it back before
        // acknowledging success.
        let persisted_text = std::fs::read_to_string(&path)
            .with_context(|| format!("verifying persisted {}", path.display()))?;
        let persisted: PersistedCheck = serde_json::from_str(&persisted_text)
            .with_context(|| format!("verifying persisted JSON {}", path.display()))?;
        if persisted.id != record.id
            || persisted.revision != record.revision
            || persisted.messages.len() != record.messages.len()
            || persisted.events.len() != record.events.len()
            || persisted.next_seq != record.next_seq
        {
            bail!(
                "persistence verification failed for session `{}` (expected revision {}, found {})",
                record.id,
                record.revision,
                persisted.revision
            );
        }
        tracing::debug!(
            event = "session_committed",
            session = %record.id,
            session_revision = record.revision,
            context_revision = record.context.context_revision,
            session_commit_duration_ms = started.elapsed().as_millis() as u64,
        );
        Ok(())
    }

    // Read the authoritative files lazily. A desktop process may share these
    // with many CLI writers, so a retained copy would also go stale.
    fn record_ids(&self) -> impl Iterator<Item = String> + '_ {
        std::fs::read_dir(&self.sessions_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension()? != "json" || path.is_dir() {
                    return None;
                }
                let id = path.file_stem()?.to_str()?;
                if id.starts_with('.') || validate_session_id(id).is_err() {
                    return None;
                }
                Some(id.to_owned())
            })
    }

    fn read_for_scan(&self, id: &str) -> Option<SessionRecord> {
        self.lock_session(id, false)
            .and_then(|_lock| self.read_history_unlocked(id))
            .map_err(|err| tracing::warn!(session_id = id, error = %err, "skipping unreadable session record"))
            .ok()
    }

    fn records(&self) -> impl Iterator<Item = SessionRecord> + '_ {
        self.record_ids().filter_map(|id| self.read_for_scan(&id))
    }

    #[cfg(not(unix))]
    fn summary(&self, id: String) -> Option<Arc<SessionSummary>> {
        Some(Arc::new(self.read_for_scan(&id)?.into()))
    }

    #[cfg(unix)]
    fn summary(&self, id: String) -> Option<Arc<SessionSummary>> {
        // Atomic replacement changes the inode even for same-size writes
        // from a different CLI process. Never hold this mutex over file I/O.
        let path = self.session_path(&id).ok()?;
        let before = FileStamp::read(&path)?;
        if let Some((stamp, row)) = self.summaries.lock().ok()?.get(&id) {
            if *stamp == before {
                return Some(Arc::clone(row));
            }
        }
        let row = Arc::new(SessionSummary::from(self.read_for_scan(&id)?));
        if row.title.as_ref().map_or(0, String::len) + row.workspace_id.len() <= 2048
            && FileStamp::read(&path).as_ref() == Some(&before)
        {
            let mut cache = self.summaries.lock().ok()?;
            if cache.len() < 4096 || cache.contains_key(&id) {
                cache.insert(id, (before, Arc::clone(&row)));
            }
        }
        Some(row)
    }

    fn read_workspaces_file(&self) -> Result<WorkspaceFile> {
        match std::fs::read(&self.workspace_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing {}", self.workspace_path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(WorkspaceFile::default()),
            Err(err) => Err(anyhow!(err))
                .with_context(|| format!("reading {}", self.workspace_path.display())),
        }
    }

    pub fn ensure_workspace(&self, path: &Path) -> Result<WorkspaceRecord> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let id = workspace_id_for(&canonical);
        let path_str = canonical.to_string_lossy().to_string();
        let mut cache = self.workspaces.lock().expect("workspaces poisoned");
        let _file_lock = self.lock_workspaces(true)?;
        let mut file = self.read_workspaces_file()?;
        if let Some(idx) = file.workspaces.iter().position(|w| w.id == id) {
            let changed = file.workspaces[idx].path != path_str;
            if changed {
                file.workspaces[idx].path = path_str;
                file.workspaces[idx].updated_at = Utc::now();
                write_json_atomic(&self.workspace_path, &file)?;
            }
            let rec = file.workspaces[idx].clone();
            *cache = file.workspaces.clone();
            return Ok(rec);
        }
        let now = Utc::now();
        let record = WorkspaceRecord {
            id,
            title: workspace_title(&canonical),
            path: path_str,
            created_at: now,
            updated_at: now,
        };
        file.workspaces.push(record.clone());
        write_json_atomic(&self.workspace_path, &file)?;
        *cache = file.workspaces.clone();
        Ok(record)
    }

    pub fn create_session(
        &self,
        workspace_root: &Path,
        title: Option<&str>,
    ) -> Result<SessionRecord> {
        let id = format!("ses-{}", &Uuid::new_v4().to_string()[..12]);
        self.create_session_with_id(workspace_root, &id, title)
    }

    /// Create a session with an explicit caller-chosen ID (used by the CLI
    /// `--session <id>` / OpenCode-compatible session resume-or-create flow).
    pub fn create_session_with_id(
        &self,
        workspace_root: &Path,
        id: &str,
        title: Option<&str>,
    ) -> Result<SessionRecord> {
        let id = validate_session_id(id)?;
        let _lock = self.lock_session(&id, true)?;
        let path = self.session_path(&id)?;
        if path.exists() {
            bail!("session `{id}` already exists");
        }
        let workspace = self.ensure_workspace(workspace_root)?;
        let now = Utc::now();
        let record = SessionRecord {
            id: id.clone(),
            workspace_id: workspace.id,
            workspace_root: workspace_root.to_string_lossy().to_string(),
            title: title.map(str::to_string),
            created_at: now,
            updated_at: now,
            archived: false,
            messages: Vec::new(),
            events: Vec::new(),
            next_seq: 1,
            inbox: Vec::new(),
            usage: SessionUsage::default(),
            context: ContextManager::default(),
            revision: 1,
        };
        self.commit_record(&record)?;
        Ok(record)
    }

    /// Fork a session atomically from its latest committed snapshot. The source
    /// session is read under lock; the new session is written in one atomic file
    /// commit so concurrent forks cannot observe partial message copies.
    pub fn fork_session(
        &self,
        source_id: &str,
        workspace_root: &Path,
        title: Option<&str>,
    ) -> Result<SessionRecord> {
        let source = self.get(source_id)?;
        let workspace = self.ensure_workspace(workspace_root)?;
        let now = Utc::now();
        let copied_context = source.context.clone();
        // Keep turn references so the copied context stays linked to the copied
        // messages. A turn still in flight in the source is not a turn here.
        let turn_refs: HashMap<usize, String> = committed_turns(&source)
            .into_iter()
            .flat_map(|(turn, indexes)| {
                indexes.into_iter().map(move |i| (i, turn.turn_ref.clone()))
            })
            .collect();
        let mut record = SessionRecord {
            id: format!("ses-{}", &Uuid::new_v4().to_string()[..12]),
            workspace_id: workspace.id,
            workspace_root: workspace_root.to_string_lossy().to_string(),
            title: title.map(str::to_string),
            created_at: now,
            updated_at: now,
            archived: false,
            messages: Vec::new(),
            events: Vec::new(),
            next_seq: 1,
            inbox: Vec::new(),
            usage: SessionUsage::default(),
            context: ContextManager::default(),
            revision: 1,
        };
        record.context = copied_context;
        let _lock = self.lock_session(&record.id, true)?;
        for (i, message) in source.messages.iter().enumerate() {
            let copied = new_message(
                &message.role,
                message.content.clone(),
                turn_refs.get(&i).cloned(),
                now,
            );
            let event_data = json!({ "role": copied.role, "content": copied.content });
            record.messages.push(copied);
            push_event_locked(&mut record, "message", None, event_data, now);
        }
        self.commit_record(&record)?;
        Ok(record)
    }

    /// Delete a persisted session (OpenCode `session delete`).
    pub fn delete_session(&self, id: &str) -> Result<SessionRecord> {
        let id = validate_session_id(id)?;
        let _lock = self.lock_session(&id, true)?;
        let record = self.read_record_unlocked(&id)?;
        let path = self.session_path(&id)?;
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                bail!("unknown session `{id}`")
            }
            Err(err) => {
                return Err(anyhow!(err)).with_context(|| format!("removing {}", path.display()))
            }
        }
        if path.exists() {
            bail!("session `{id}` still exists after delete");
        }
        if self.current_session().as_deref() == Some(id.as_str()) {
            *self
                .current_session
                .lock()
                .expect("current session poisoned") = None;
        }
        Ok(record)
    }

    /// Import a previously exported session record (OpenCode `session import`).
    pub fn import_session(&self, mut record: SessionRecord) -> Result<SessionRecord> {
        let id = if record.id.trim().is_empty() {
            format!("ses-{}", &Uuid::new_v4().to_string()[..12])
        } else {
            validate_session_id(&record.id)?
        };
        let _lock = self.lock_session(&id, true)?;
        let path = self.session_path(&id)?;
        if path.exists() {
            bail!("session `{id}` already exists");
        }
        let workspace_root = if record.workspace_root.trim().is_empty() {
            std::env::current_dir()?
        } else {
            PathBuf::from(&record.workspace_root)
        };
        let workspace = self.ensure_workspace(&workspace_root)?;
        let now = Utc::now();
        record.id = id.clone();
        record.workspace_id = workspace.id;
        if record.workspace_root.trim().is_empty() {
            record.workspace_root = workspace_root.to_string_lossy().to_string();
        }
        if record.created_at.timestamp() == 0 {
            record.created_at = now;
        }
        record.updated_at = now;
        if record.revision == 0 {
            record.revision = 1;
        }
        normalize_record(&id, &mut record);
        self.commit_record(&record)?;
        Ok(record)
    }

    /// Create a session at startup or reuse the newest existing one for this
    /// workspace (used by the CLI/UI to keep a persistent chat history).
    pub fn open_or_create_current(&self, workspace_root: &Path) -> Result<SessionRecord> {
        let ws_id = workspace_id_for(workspace_root);
        let newest = self
            .records()
            .filter(|s| s.workspace_id == ws_id && !s.archived)
            .min_by_key(|s| std::cmp::Reverse(s.updated_at));
        let record = match newest {
            Some(mut record) => {
                reconcile_context(&mut record);
                record
            }
            None => self.create_session(workspace_root, None)?,
        };
        self.set_current_session(&record.id);
        Ok(record)
    }

    pub fn set_current_session(&self, id: &str) {
        *self
            .current_session
            .lock()
            .expect("current session poisoned") = Some(id.to_string());
    }

    pub fn current_session(&self) -> Option<String> {
        self.current_session
            .lock()
            .expect("current session poisoned")
            .clone()
    }

    pub fn get(&self, id: &str) -> Result<SessionRecord> {
        let _lock = self.lock_session(id, false)?;
        self.read_record_unlocked(id)
    }

    fn with_session_tx<T>(
        &self,
        session_id: &str,
        f: impl FnOnce(&mut SessionRecord, DateTime<Utc>) -> Result<T>,
    ) -> Result<T> {
        let id = validate_session_id(session_id)?;
        let _lock = self.lock_session(&id, true)?;
        let mut record = self.read_record_unlocked(&id)?;
        let now = Utc::now();
        let result = f(&mut record, now)?;
        record.updated_at = now;
        record.revision = record.revision.saturating_add(1);
        self.commit_record(&record)?;
        Ok(result)
    }

    pub fn append_message(
        &self,
        session_id: &str,
        role: &str,
        content: Value,
    ) -> Result<SessionEvent> {
        self.with_session_tx(session_id, |record, now| {
            let msg = new_message(role, content.clone(), None, now);
            maybe_set_title(record, role, &content);
            record.messages.push(msg);
            let event_data = json!({ "role": role, "content": content });
            Ok(push_event_locked(record, "message", None, event_data, now))
        })
    }

    /// Reserve a durable user turn before model inference. The user message is
    /// committed under the cross-process session lock; duplicate operation IDs
    /// are rejected explicitly so retries cannot execute a model/tool turn twice.
    pub fn begin_turn(
        &self,
        session_id: &str,
        operation_id: &str,
        user_content: Value,
    ) -> Result<TurnReservation> {
        let id = validate_session_id(session_id)?;
        let operation_id = validate_operation_id(operation_id)?;
        let _lock = self.lock_session(&id, true)?;
        let mut record = self.read_record_unlocked(&id)?;
        if record
            .events
            .iter()
            .any(|e| e.kind == "turn_started" && e.operation_id.as_deref() == Some(&operation_id))
            || record
                .messages
                .iter()
                .any(|m| m.operation_id.as_deref() == Some(&operation_id))
        {
            tracing::warn!(
                event = "duplicate_operation_detected",
                session = %id,
                session_revision = record.revision,
                "rejected a turn that was already started"
            );
            bail!("session conflict: duplicate operation_id `{operation_id}` for session `{id}`");
        }
        let now = Utc::now();
        let base_revision = record.revision;
        let msg = new_message(
            "user",
            user_content.clone(),
            Some(operation_id.clone()),
            now,
        );
        let user_message_id = msg.id.clone();
        maybe_set_title(&mut record, "user", &user_content);
        record.messages.push(msg);
        let event = push_event_locked(
            &mut record,
            "turn_started",
            Some(operation_id.clone()),
            json!({
                "operation_id": operation_id,
                "message_id": user_message_id,
                "base_revision": base_revision,
            }),
            now,
        );
        debug_assert_eq!(event.operation_id.as_deref(), Some(operation_id.as_str()));
        record.updated_at = now;
        record.revision = record.revision.saturating_add(1);
        self.commit_record(&record)?;
        Ok(TurnReservation {
            session_id: id,
            operation_id,
            user_message_id,
            base_revision,
            reserved_revision: record.revision,
        })
    }

    /// Atomically commit the assistant/tool outcome for a reserved turn. If
    /// another process appended compatible history while inference was running,
    /// this turn merges onto the latest committed revision. If the reservation
    /// was invalidated by deletion or conversation replacement/rollback, the
    /// conflict is rejected explicitly and the newer history is not overwritten.
    pub fn finalize_turn(
        &self,
        reservation: &TurnReservation,
        finalize: TurnFinalize,
    ) -> Result<TurnCommit> {
        let id = validate_session_id(&reservation.session_id)?;
        let operation_id = validate_operation_id(&reservation.operation_id)?;
        let _lock = self.lock_session(&id, true)?;
        let mut record = self.read_record_unlocked(&id)?;
        if let Some(done) = record.events.iter().find(|e| {
            e.kind == "turn_completed" && e.operation_id.as_deref() == Some(operation_id.as_str())
        }) {
            tracing::warn!(
                event = "duplicate_operation_detected",
                session = %id,
                session_revision = record.revision,
                "turn was already committed; nothing written"
            );
            return Ok(TurnCommit {
                session_id: id,
                operation_id,
                assistant_message_id: done
                    .data
                    .get("assistant_message_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                revision: record.revision,
                duplicate: true,
                merged: false,
                context_revision: record.context.context_revision,
                context: Some(record.context),
                usage: record.usage,
            });
        }
        if record.events.iter().any(|e| {
            matches!(
                e.kind.as_str(),
                "turn_aborted" | "turn_cancelled" | "turn_error"
            ) && e.operation_id.as_deref() == Some(operation_id.as_str())
        }) {
            bail!(
                "session conflict: operation `{operation_id}` was already aborted and cannot be finalized"
            );
        }
        let has_started = record.events.iter().any(|e| {
            e.kind == "turn_started" && e.operation_id.as_deref() == Some(operation_id.as_str())
        });
        let has_reserved_user = record.messages.iter().any(|m| {
            m.id == reservation.user_message_id
                && m.operation_id.as_deref() == Some(operation_id.as_str())
        });
        if !has_started || !has_reserved_user {
            bail!(
                "session conflict: turn reservation `{operation_id}` is no longer valid for session `{id}` (concurrent rollback, deletion, or conflicting modification)"
            );
        }
        let merged = record.revision > reservation.reserved_revision;
        if merged {
            tracing::debug!(
                session = %id,
                operation = %operation_id,
                reserved_revision = reservation.reserved_revision,
                current_revision = record.revision,
                "merging append-only turn outcome onto newer session revision"
            );
        }
        let now = Utc::now();
        for step in &finalize.tool_events {
            push_event_locked(
                &mut record,
                "tool_call",
                Some(operation_id.clone()),
                json!({
                    "step": step.step,
                    "tool": step.tool,
                    "arguments": step.arguments,
                    "output": step.output,
                    "is_error": step.is_error,
                }),
                now,
            );
        }
        let assistant = new_message(
            "assistant",
            finalize.assistant_content,
            Some(operation_id.clone()),
            now,
        );
        let assistant_message_id = assistant.id.clone();
        let completed_turn = finalize.outcome == "completed";
        record.messages.push(assistant);
        push_event_locked(
            &mut record,
            "turn_completed",
            Some(operation_id.clone()),
            json!({
                "operation_id": operation_id,
                "assistant_message_id": assistant_message_id,
                "outcome": finalize.outcome,
                "stop_reason": finalize.stop_reason,
                "provider_finish_reason": finalize.provider_finish_reason,
                "tool_calls": finalize.tool_events.len(),
                "usage_delta": finalize.usage_delta,
            }),
            now,
        );
        if let Some(delta) = &finalize.usage_delta {
            record.usage.accumulate(delta);
        }
        let context_differs = commit_turn_context(&mut record, &operation_id, finalize.context);
        // Inbox delivery is acknowledged only inside this successful turn
        // finalization transaction. Cancellation/errors/incomplete outcomes
        // leave the message pending (and release the claim) so it reaches a
        // later successful request; restart recovers stale claims without
        // losing or duplicating the message.
        if completed_turn {
            let _delivered_now = acknowledge_inbox_locked(&mut record, &operation_id, now);
        } else {
            release_inbox_claims_locked(&mut record, &operation_id);
        }
        record.updated_at = now;
        record.revision = record.revision.saturating_add(1);
        self.commit_record(&record)?;
        Ok(TurnCommit {
            session_id: id,
            operation_id,
            assistant_message_id,
            revision: record.revision,
            duplicate: false,
            merged,
            context_revision: record.context.context_revision,
            context: context_differs.then_some(record.context),
            usage: record.usage,
        })
    }

    /// Abort a reserved turn (error/cancellation/empty invalid response). The
    /// reserved user message is removed while the operational terminal event
    /// remains durable; other writers' messages are preserved. Repeated aborts
    /// or aborting an already completed turn are idempotent no-ops.
    pub fn abort_turn(
        &self,
        reservation: &TurnReservation,
        event_kind: &str,
        mut data: Value,
        usage_delta: Option<&SessionUsage>,
    ) -> Result<u64> {
        if !matches!(
            event_kind,
            "turn_aborted" | "turn_cancelled" | "turn_error" | "turn_incomplete"
        ) {
            bail!("unsupported turn abort event kind `{event_kind}`");
        }
        let id = validate_session_id(&reservation.session_id)?;
        let operation_id = validate_operation_id(&reservation.operation_id)?;
        let _lock = self.lock_session(&id, true)?;
        let mut record = self.read_record_unlocked(&id)?;
        if record.events.iter().any(|e| {
            e.operation_id.as_deref() == Some(operation_id.as_str())
                && matches!(
                    e.kind.as_str(),
                    "turn_completed" | "turn_aborted" | "turn_cancelled" | "turn_error"
                )
        }) {
            if release_inbox_claims_locked(&mut record, &operation_id) > 0 {
                record.updated_at = Utc::now();
                record.revision = record.revision.saturating_add(1);
                self.commit_record(&record)?;
            }
            return Ok(record.revision);
        }
        let has_started = record.events.iter().any(|e| {
            e.kind == "turn_started" && e.operation_id.as_deref() == Some(operation_id.as_str())
        });
        if !has_started {
            bail!(
                "session conflict: turn reservation `{operation_id}` no longer exists for session `{id}`"
            );
        }
        let before = record.messages.len();
        record.messages.retain(|m| {
            !(m.id == reservation.user_message_id
                && m.operation_id.as_deref() == Some(operation_id.as_str()))
        });
        let removed = before.saturating_sub(record.messages.len());
        if let Some(obj) = data.as_object_mut() {
            obj.entry("operation_id".to_string())
                .or_insert_with(|| json!(operation_id));
            obj.entry("removed_messages".to_string())
                .or_insert_with(|| json!(removed));
        } else {
            data = json!({
                "detail": data,
                "operation_id": operation_id,
                "removed_messages": removed,
            });
        }
        let now = Utc::now();
        if let Some(delta) = usage_delta {
            if let Some(obj) = data.as_object_mut() {
                obj.entry("usage_delta".to_string())
                    .or_insert_with(|| serde_json::to_value(delta).unwrap_or(Value::Null));
            }
        }
        push_event_locked(
            &mut record,
            event_kind,
            Some(operation_id.clone()),
            data,
            now,
        );
        if let Some(delta) = usage_delta {
            record.usage.accumulate(delta);
        }
        release_inbox_claims_locked(&mut record, &operation_id);
        record.updated_at = now;
        record.revision = record.revision.saturating_add(1);
        self.commit_record(&record)?;
        Ok(record.revision)
    }

    /// Replace the persisted conversation messages with a snapshot from the live
    /// chat history (used by `/rollback --conversation` and `/undo`/`/redo`).
    pub fn replace_conversation_messages(
        &self,
        session_id: &str,
        messages: &[Value],
    ) -> Result<()> {
        self.with_session_tx(session_id, |record, now| {
            let mut next = Vec::new();
            for message in messages {
                let role = message.get("role").and_then(Value::as_str).unwrap_or("");
                if !matches!(role, "user" | "assistant" | "system") {
                    continue;
                }
                let Some(content) = message.get("content").cloned() else {
                    continue;
                };
                if content.is_null()
                    || content
                        .as_str()
                        .map(|s| s.trim().is_empty())
                        .unwrap_or(false)
                {
                    continue;
                }
                next.push(new_message(role, content, None, now));
            }
            record.messages = next;
            // Conversation replacement (rewind/rollback) invalidates old
            // reservations; pending inbox messages become claimable again.
            for entry in record.inbox.iter_mut() {
                if let Some(obj) = entry.as_object_mut() {
                    clear_inbox_claim(obj);
                }
            }
            // Conversation replacement (rewind/rollback) invalidates old
            // compaction projection references; committed history is rebuilt
            // from the restored conversation on the next load.
            let revision = record.context.context_revision;
            record.context = ContextManager::default();
            reconcile_context(record);
            record.context.context_revision = revision.saturating_add(1);
            Ok(())
        })
    }

    /// Rewind or redo the conversation from `before` to `target`. Only turns the
    /// caller knew about are removed, so turns committed meanwhile by other
    /// processes survive. `restore` supplies messages removed by an earlier
    /// rewind, keyed by turn; only those belonging to `target` are used. Returns the committed context and the removed messages.
    pub fn rewind_conversation(
        &self,
        session_id: &str,
        before: &ContextManager,
        target: &ContextManager,
        restore: &[(String, SessionMessage)],
    ) -> Result<(ContextManager, Vec<(String, SessionMessage)>)> {
        self.with_session_tx(session_id, |record, _now| {
            let keep: HashSet<String> = target.turn_refs().into_iter().collect();
            let drop: HashSet<String> = before
                .turn_refs()
                .into_iter()
                .filter(|r| !keep.contains(r))
                .collect();
            let present: HashSet<String> = record.messages.iter().map(|m| m.id.clone()).collect();
            let mut gone = HashMap::new();
            for (turn, indexes) in committed_turns(record) {
                if drop.contains(&turn.turn_ref) {
                    gone.extend(indexes.into_iter().map(|i| (i, turn.turn_ref.clone())));
                }
            }
            let mut removed = Vec::new();
            let mut messages = Vec::with_capacity(record.messages.len());
            for (i, message) in std::mem::take(&mut record.messages).into_iter().enumerate() {
                if let Some(turn_ref) = gone.remove(&i) {
                    removed.push((turn_ref, message));
                } else {
                    messages.push(message);
                }
            }
            messages.extend(
                restore
                    .iter()
                    .filter(|(r, m)| keep.contains(r) && !present.contains(&m.id))
                    .map(|(_, m)| m.clone()),
            );
            record.messages = messages;
            let revision = record.context.context_revision;
            record.context = target.clone();
            reconcile_context(record);
            record.context.context_revision = revision.saturating_add(1);
            Ok((record.context.clone(), removed))
        })
    }

    /// Persist the shared context manager state (committed history, bounded
    /// projection spans, compaction summary/range/version/usage metadata).
    pub fn set_context_state(
        &self,
        session_id: &str,
        context: &ContextManager,
    ) -> Result<ContextCommit> {
        self.with_session_tx(session_id, |record, _now| {
            let revision = record.context.context_revision;
            let next = if context.context_revision == revision {
                Some(context.clone())
            } else {
                context.rebase_onto(&record.context)
            };
            let applied = next.is_some();
            if let Some(next) = next {
                record.context = next;
                reconcile_context(record);
                record.context.context_revision = revision.saturating_add(1);
            } else {
                tracing::info!(
                    event = "context_projection_invalidated",
                    session = %record.id,
                    context_revision = revision,
                    snapshot_revision = context.context_revision,
                    revision_conflict_count = crate::metrics::record_revision_conflict(),
                    "discarded obsolete context snapshot"
                );
            }
            Ok(ContextCommit {
                context: record.context.clone(),
                applied,
            })
        })
    }

    /// Persist cumulative token/activity counters for a session.
    pub fn set_usage(&self, session_id: &str, usage: &SessionUsage) -> Result<()> {
        self.with_session_tx(session_id, |record, _now| {
            record.usage = usage.clone();
            Ok(())
        })
    }

    /// Change a persisted session's display title (CLI `/rename`).
    pub fn rename_session(&self, id: &str, title: &str) -> Result<SessionRecord> {
        let title = title.trim();
        if title.is_empty() {
            bail!("session title must not be empty");
        }
        let id = validate_session_id(id)?;
        let _lock = self.lock_session(&id, true)?;
        let mut record = self.read_record_unlocked(&id)?;
        let now = Utc::now();
        record.title = Some(title.chars().take(160).collect());
        record.updated_at = now;
        record.revision = record.revision.saturating_add(1);
        self.commit_record(&record)?;
        Ok(record)
    }

    pub fn append_event(&self, session_id: &str, kind: &str, data: Value) -> Result<SessionEvent> {
        self.with_session_tx(session_id, |record, now| {
            Ok(push_event_locked(record, kind, None, data, now))
        })
    }

    pub fn send_message(&self, session_id: &str, message: &str) -> Result<Value> {
        let message = message.trim();
        if message.is_empty() {
            bail!("`message` must not be blank");
        }
        self.with_session_tx(session_id, |record, now| {
            let entry = json!({
                "id": format!("msgq-{}", Uuid::new_v4().simple()),
                "from": "lead",
                "message": message,
                "timestamp": now,
                "delivered": false,
            });
            record.inbox.push(entry);
            let event = push_event_locked(
                record,
                "session_message",
                None,
                json!({ "from": "lead", "message": message }),
                now,
            );
            let seq = event.seq;
            Ok(json!({
                "session_id": session_id,
                "delivered": false,
                "queued": true,
                "seq": seq,
                "message": message,
                "note": "Message queued in the target session inbox and recorded as an event. It is delivered on that session's next turn and acknowledged only after the turn succeeds.",
            }))
        })
    }

    /// Drain pending inbox entries for a live session (newest last). Kept for
    /// explicit administrative/test callers; conversation turns use
    /// [`Self::claim_inbox`] and acknowledge only after successful processing.
    pub fn take_inbox(&self, session_id: &str) -> Vec<Value> {
        let Ok(id) = validate_session_id(session_id) else {
            return Vec::new();
        };
        let Ok(_lock) = self.lock_session(&id, true) else {
            return Vec::new();
        };
        let Ok(mut record) = self.read_record_unlocked(&id) else {
            return Vec::new();
        };
        if record.inbox.is_empty() {
            return Vec::new();
        }
        let pending: Vec<Value> = record.inbox.drain(..).collect();
        let now = Utc::now();
        record.updated_at = now;
        record.revision = record.revision.saturating_add(1);
        if let Err(err) = self.commit_record(&record) {
            tracing::warn!(session = %id, error = %err, "failed to persist inbox drain");
        }
        pending
    }

    /// Atomically claim undelivered inbox entries for one reserved turn.
    /// Concurrent turns observe an active claim and receive nothing, so a
    /// queued message is injected into at most one model request. Entries stay
    /// in the durable inbox until `finalize_turn` acknowledges them after the
    /// turn is committed successfully; failed/cancelled turns release their
    /// claims and crashed owners are recovered by process liveness checks.
    pub fn claim_inbox(&self, session_id: &str, operation_id: &str) -> Result<Vec<Value>> {
        let id = validate_session_id(session_id)?;
        let operation_id = validate_operation_id(operation_id)?;
        let _lock = self.lock_session(&id, true)?;
        let mut record = self.read_record_unlocked(&id)?;
        let now = Utc::now();
        let pid = std::process::id();
        let mut changed = false;
        let mut claimed = Vec::new();
        if record.inbox.is_empty() {
            return Ok(Vec::new());
        }
        let events = record.events.clone();
        let messages = record.messages.clone();
        for entry in record.inbox.iter_mut() {
            let Some(obj) = entry.as_object_mut() else {
                continue;
            };
            if obj
                .get("delivered")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                continue;
            }
            let owner = obj
                .get("claimed_by")
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(owner) = owner.as_deref() {
                if owner != operation_id {
                    if !inbox_claim_is_stale(&events, &messages, obj) {
                        continue;
                    }
                    clear_inbox_claim(obj);
                } else {
                    claimed.push(entry.clone());
                    continue;
                }
            }
            obj.insert("claimed_by".into(), json!(operation_id));
            obj.insert("claimed_pid".into(), json!(pid));
            obj.insert("claimed_at".into(), json!(now));
            changed = true;
            claimed.push(entry.clone());
        }
        if changed {
            record.updated_at = now;
            record.revision = record.revision.saturating_add(1);
            self.commit_record(&record)?;
        }
        Ok(claimed)
    }

    /// Release inbox claims for a failed/cancelled turn so the next turn can
    /// deliver the same messages. Idempotent; does not bump the revision when
    /// there is nothing to release.
    pub fn release_inbox_claims(&self, session_id: &str, operation_id: &str) -> Result<usize> {
        let id = validate_session_id(session_id)?;
        let operation_id = validate_operation_id(operation_id)?;
        let _lock = self.lock_session(&id, true)?;
        let mut record = self.read_record_unlocked(&id)?;
        let released = release_inbox_claims_locked(&mut record, &operation_id);
        if released > 0 {
            record.updated_at = Utc::now();
            record.revision = record.revision.saturating_add(1);
            self.commit_record(&record)?;
        }
        Ok(released)
    }

    fn resolve_session(&self, session_id: Option<&str>) -> Result<SessionRecord> {
        if let Some(id) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
            return self.get(id);
        }
        if let Some(id) = self.current_session() {
            if let Ok(record) = self.get(&id) {
                return Ok(record);
            }
        }
        self.records()
            .min_by_key(|s| std::cmp::Reverse(s.updated_at))
            .map(|mut record| {
                reconcile_context(&mut record);
                record
            })
            .ok_or_else(|| {
                anyhow!(
                    "no session is selected; provide `session_id` (create one by chatting first)"
                )
            })
    }

    fn ensure_session_marker(&self, session_id: &str) {
        self.set_current_session(session_id);
    }

    pub fn list_sessions(
        &self,
        workspace_id: Option<&str>,
        archived: bool,
        limit: usize,
        offset: usize,
    ) -> Vec<Value> {
        self.session_summaries(workspace_id, archived, limit, offset)
            .into_iter()
            .map(|row| {
                let mut value = json!(row.as_ref());
                value["session_id"] = Value::String(row.id.clone());
                value
            })
            .collect()
    }

    pub(crate) fn session_summaries(
        &self,
        workspace_id: Option<&str>,
        archived: bool,
        limit: usize,
        offset: usize,
    ) -> Vec<Arc<SessionSummary>> {
        if limit == 0 {
            return Vec::new();
        }
        let mut rows: Vec<_> = self
            .record_ids()
            .filter_map(|id| self.summary(id))
            .filter(|s| s.archived == archived && workspace_id.is_none_or(|w| s.workspace_id == w))
            .collect();
        if offset >= rows.len() {
            return Vec::new();
        }
        let order = |a: &Arc<SessionSummary>, b: &Arc<SessionSummary>| {
            b.last_activity_at
                .cmp(&a.last_activity_at)
                .then_with(|| a.id.cmp(&b.id))
        };
        let end = offset.saturating_add(limit);
        if end < rows.len() {
            rows.select_nth_unstable_by(end, order);
            rows.truncate(end);
        }
        if offset > 0 {
            rows.select_nth_unstable_by(offset, order);
            rows.drain(..offset);
        }
        rows.sort_unstable_by(order);
        rows
    }

    pub fn list_workspaces(&self, limit: usize, offset: usize) -> Vec<Value> {
        let file = match self.lock_workspaces(false) {
            Ok(_lock) => self.read_workspaces_file().unwrap_or_default(),
            Err(_) => WorkspaceFile::default(),
        };
        file.workspaces
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|w| {
                json!({
                    "id": w.id,
                    "workspace_id": w.id,
                    "title": w.title,
                    "path": w.path,
                    "created_at": w.created_at,
                    "updated_at": w.updated_at,
                })
            })
            .collect()
    }

    pub fn search_sessions(
        &self,
        query: &str,
        session_ids: Option<&[String]>,
        limit: usize,
    ) -> Vec<Value> {
        let q = query.to_lowercase();
        if limit == 0 || q.trim().is_empty() {
            return Vec::new();
        }
        let wanted = session_ids.map(|ids| ids.iter().map(String::as_str).collect::<HashSet<_>>());
        let records = self
            .record_ids()
            .filter(|id| wanted.as_ref().is_none_or(|ids| ids.contains(id.as_str())))
            .filter_map(|id| self.read_for_scan(&id));
        let mut results: Vec<(usize, DateTime<Utc>, Value)> = Vec::new();
        for record in records {
            let mut best: Option<(usize, DateTime<Utc>, Value)> = None;
            for msg in &record.messages {
                let text = msg.text();
                let lower = text.to_lowercase();
                let count = lower.matches(&q).count();
                if count == 0 || best.as_ref().is_some_and(|(c, _, _)| *c >= count) {
                    continue;
                }
                let candidate = (
                    count,
                    msg.timestamp,
                    json!({
                        "session_id": record.id,
                        "title": record.title,
                        "workspace_id": record.workspace_id,
                        "kind": "message",
                        "role": msg.role,
                        "timestamp": msg.timestamp,
                        "snippet": snippet(&text, &q, 240),
                        "occurrences": count,
                    }),
                );
                best = Some(candidate);
            }
            for event in &record.events {
                let hay = event.searchable();
                let count = hay.matches(&q).count();
                if count == 0 || best.as_ref().is_some_and(|(c, _, _)| *c >= count) {
                    continue;
                }
                let text = if event.data.is_null() {
                    event.kind.clone()
                } else {
                    event.data.to_string()
                };
                let candidate = (
                    count,
                    event.timestamp,
                    json!({
                        "session_id": record.id,
                        "title": record.title,
                        "workspace_id": record.workspace_id,
                        "kind": "event",
                        "event_type": event.kind,
                        "seq": event.seq,
                        "timestamp": event.timestamp,
                        "snippet": snippet(&text, &q, 240),
                        "occurrences": count,
                    }),
                );
                best = Some(candidate);
            }
            if let Some(hit) = best {
                results.push(hit);
            }
        }
        results.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        results.into_iter().take(limit).map(|(_, _, v)| v).collect()
    }

    pub fn trace_session(&self, session_id: Option<&str>) -> Result<Value> {
        let record = self.resolve_session(session_id)?;
        let events_by_kind: HashMap<&str, usize> =
            record.events.iter().fold(HashMap::new(), |mut acc, e| {
                *acc.entry(e.kind.as_str()).or_insert(0) += 1;
                acc
            });
        Ok(json!({
            "session": {
                "id": record.id,
                "title": record.title,
                "workspace_id": record.workspace_id,
                "workspace_root": record.workspace_root,
                "created_at": record.created_at,
                "updated_at": record.updated_at,
                "archived": record.archived,
                "revision": record.revision,
            },
            "lineage": {
                "parent_session_id": null,
                "ancestors": [],
                "descendants": [],
            },
            "summary": {
                "message_count": record.messages.len(),
                "event_count": record.events.len(),
                "inbox_pending": record.inbox.len(),
                "event_types": events_by_kind,
                "first_user_prompt": record.messages.iter().find(|m| m.role == "user").map(|m| snippet(&m.text(), "", 200)),
            },
        }))
    }

    pub fn event_read(
        &self,
        session_id: Option<&str>,
        seq: u64,
        before: usize,
        after: usize,
    ) -> Result<Value> {
        let record = self.resolve_session(session_id)?;
        self.ensure_session_marker(&record.id);
        let Some(idx) = record.events.iter().position(|e| e.seq == seq) else {
            bail!("event seq {seq} does not exist in session `{}`", record.id);
        };
        let event = &record.events[idx];
        let summary = |e: &SessionEvent| {
            json!({
                "seq": e.seq,
                "type": e.kind,
                "timestamp": e.timestamp,
                "preview": snippet(&e.data.to_string(), "", 120),
            })
        };
        let start = idx.saturating_sub(before);
        let end = (idx + after + 1).min(record.events.len());
        let neighbors: Vec<Value> = record.events[start..end].iter().map(summary).collect();
        Ok(json!({
            "session_id": record.id,
            "event": event,
            "neighbors": neighbors,
            "event_count": record.events.len(),
        }))
    }

    pub fn event_search(
        &self,
        session_id: Option<&str>,
        query: &str,
        seq_from: Option<u64>,
        seq_to: Option<u64>,
        event_types: Option<&[String]>,
        limit: usize,
    ) -> Result<Value> {
        let record = self.resolve_session(session_id)?;
        self.ensure_session_marker(&record.id);
        let q = query.to_lowercase();
        if q.trim().is_empty() {
            bail!("`query` must not be blank");
        }
        let mut matches = Vec::new();
        for event in &record.events {
            if let Some(from) = seq_from {
                if event.seq < from {
                    continue;
                }
            }
            if let Some(to) = seq_to {
                if event.seq > to {
                    continue;
                }
            }
            if let Some(types) = event_types {
                if !types.iter().any(|t| t == &event.kind) {
                    continue;
                }
            }
            let hay = event.searchable();
            let count = hay.matches(&q).count();
            if count == 0 {
                continue;
            }
            let text = if event.data.is_null() {
                event.kind.clone()
            } else {
                event.data.to_string()
            };
            matches.push(json!({
                "seq": event.seq,
                "type": event.kind,
                "timestamp": event.timestamp,
                "snippet": snippet(&text, &q, 240),
                "occurrences": count,
            }));
        }
        let total = matches.len();
        let page: Vec<Value> = matches.into_iter().take(limit).collect();
        Ok(json!({
            "session_id": record.id,
            "query": query,
            "total": total,
            "matches": page,
        }))
    }

    pub fn event_trace(&self, session_id: Option<&str>, seq: u64) -> Result<Value> {
        let record = self.resolve_session(session_id)?;
        self.ensure_session_marker(&record.id);
        let Some(event) = record.events.iter().find(|e| e.seq == seq) else {
            bail!("event seq {seq} does not exist in session `{}`", record.id);
        };
        let mut relationships = Vec::new();
        if let Some(replaces) = event.data.get("replaces").and_then(Value::as_u64) {
            if let Some(orig) = record.events.iter().find(|e| e.seq == replaces) {
                relationships.push(json!({ "relation": "replaces", "event": orig }));
            }
        }
        for other in &record.events {
            if other.seq == seq {
                continue;
            }
            if other.data.get("replaces").and_then(Value::as_u64) == Some(seq) {
                relationships.push(json!({ "relation": "replaced_by", "event": other }));
            }
        }
        Ok(json!({
            "session_id": record.id,
            "event": event,
            "relationships": relationships,
        }))
    }
}

fn snippet(text: &str, query_lower: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if query_lower.is_empty() {
        return collapsed.chars().take(max_chars).collect();
    }
    let lower = collapsed.to_lowercase();
    let Some(pos) = lower.find(query_lower) else {
        return collapsed.chars().take(max_chars).collect();
    };
    // Map the byte position in the lowercase string back to a char index.
    let char_pos = lower[..pos].chars().count();
    let start_char = char_pos.saturating_sub(max_chars / 4);
    let total_chars = collapsed.chars().count();
    if total_chars <= max_chars && start_char == 0 {
        return collapsed;
    }
    let mut out = String::new();
    if start_char > 0 {
        out.push('…');
    }
    let take = max_chars.saturating_sub(if start_char > 0 { 1 } else { 0 });
    let piece: String = collapsed.chars().skip(start_char).take(take).collect();
    out.push_str(&piece);
    if start_char + take < total_chars {
        out.push('…');
    }
    out
}

fn parse_opt_string_array(args: &Value, key: &str) -> Result<Option<Vec<String>>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let s = item
                    .as_str()
                    .ok_or_else(|| anyhow!("{key}[{i}] must be a string"))?;
                out.push(s.to_string());
            }
            Ok(Some(out))
        }
        Some(_) => bail!("`{key}` must be an array of strings"),
    }
}

/// Register session list/query/trace/control tools.
pub fn register_tools(registry: &Arc<ToolRegistry>, store: Arc<SessionStore>) {
    {
        let store = store.clone();
        registry.register_fn(
            "list_session",
            "List non-subagent sessions by latest human prompt time, newest first. Returns IDs, available titles, and ISO creation and update times.",
            object_schema(
                json!({
                    "workspace_id": {"type": "string", "description": "Workspace ID from list_workspace. Lists only its member sessions. Omit to list sessions in every workspace."},
                    "archived": {"type": "boolean", "description": "Return only archived sessions when true, otherwise only unarchived sessions. Defaults to false."},
                    "limit": {"type": "integer", "description": "Maximum entries to return, from 1 to 100. Defaults to 20."},
                    "offset": {"type": "integer", "description": "Number of matching entries to skip. Defaults to 0."}
                }),
                &[],
            ),
            move |args| {
                let store = store.clone();
                async move {
                    let archived = opt_bool(&args, "archived")?.unwrap_or(false);
                    let limit = opt_u64(&args, "limit")?.unwrap_or(20).clamp(1, 100) as usize;
                    let offset = opt_u64(&args, "offset")?.unwrap_or(0) as usize;
                    let sessions = store.list_sessions(opt_str(&args, "workspace_id"), archived, limit, offset);
                    Ok(CallToolResult::json(&json!({ "sessions": sessions, "count": sessions.len() })))
                }
            },
        );
    }
    {
        let store = store.clone();
        registry.register_fn(
            "list_workspace",
            "List workspaces in registry order, including empty workspaces. Returns IDs, titles, paths, and creation and update times.",
            object_schema(
                json!({
                    "limit": {"type": "integer", "description": "Maximum entries to return, from 1 to 100. Defaults to 20."},
                    "offset": {"type": "integer", "description": "Number of matching entries to skip. Defaults to 0."}
                }),
                &[],
            ),
            move |args| {
                let store = store.clone();
                async move {
                    let limit = opt_u64(&args, "limit")?.unwrap_or(20).clamp(1, 100) as usize;
                    let offset = opt_u64(&args, "offset")?.unwrap_or(0) as usize;
                    let workspaces = store.list_workspaces(limit, offset);
                    Ok(CallToolResult::json(&json!({ "workspaces": workspaces, "count": workspaces.len() })))
                }
            },
        );
    }
    {
        let store = store.clone();
        registry.register_fn(
            "session_search",
            "Search prior sessions in the caller workspace and return the strongest matching event from each session.",
            object_schema(
                json!({
                    "query": {"type": "string", "description": "Literal full-text query over prior session history."},
                    "session_ids": {"type": "array", "items": {"type": "string"}, "description": "Optional session ids to include."},
                    "limit": {"type": "integer", "description": "Maximum sessions to return (default 20, max 100)."}
                }),
                &["query"],
            ),
            move |args| {
                let store = store.clone();
                async move {
                    let query = req_str(&args, "query")?;
                    let ids = parse_opt_string_array(&args, "session_ids")?;
                    let limit = opt_u64(&args, "limit")?.unwrap_or(20).clamp(1, 100) as usize;
                    let results = store.search_sessions(query, ids.as_deref(), limit);
                    Ok(CallToolResult::json(&json!({ "query": query, "results": results, "count": results.len() })))
                }
            },
        );
    }
    {
        let store = store.clone();
        registry.register_fn(
            "session_trace",
            "Read the session lineage and summary around one session.",
            object_schema(
                json!({"session_id": {"type": "string", "description": "Target session id. Omit for the current session."}}),
                &[],
            ),
            move |args| {
                let store = store.clone();
                async move {
                    let value = store.trace_session(opt_str(&args, "session_id"))?;
                    Ok(CallToolResult::json(&value))
                }
            },
        );
    }
    {
        let store = store.clone();
        registry.register_fn(
            "session_event_read",
            "Read one full unabridged event and optional neighboring raw-event summaries from an authorized session.",
            object_schema(
                json!({
                    "session_id": {"type": "string", "description": "Target session id. Omit for the current session."},
                    "seq": {"type": "integer", "description": "Target event sequence number."},
                    "before": {"type": "integer", "description": "Number of preceding raw events to summarize. Omit for none."},
                    "after": {"type": "integer", "description": "Number of following raw events to summarize. Omit for none."}
                }),
                &["seq"],
            ),
            move |args| {
                let store = store.clone();
                async move {
                    let seq = opt_u64(&args, "seq")?.ok_or_else(|| anyhow!("missing required integer argument `seq`"))?;
                    if seq == 0 {
                        bail!("`seq` is 1-based and must be positive");
                    }
                    let before = opt_u64(&args, "before")?.unwrap_or(0).min(50) as usize;
                    let after = opt_u64(&args, "after")?.unwrap_or(0).min(50) as usize;
                    let value = store.event_read(opt_str(&args, "session_id"), seq, before, after)?;
                    Ok(CallToolResult::json(&value))
                }
            },
        );
    }
    {
        let store = store.clone();
        registry.register_fn(
            "session_event_search",
            "Search prior events in one authorized session with optional sequence range and event type filters.",
            object_schema(
                json!({
                    "session_id": {"type": "string", "description": "Target session id. Omit for the current session."},
                    "query": {"type": "string", "description": "Literal full-text query over the target session."},
                    "seq_from": {"type": "integer", "description": "Inclusive event sequence lower bound."},
                    "seq_to": {"type": "integer", "description": "Inclusive event sequence upper bound."},
                    "event_types": {"type": "array", "items": {"type": "string"}, "description": "Event types to include."},
                    "limit": {"type": "integer", "description": "Maximum matches to return (default 50, max 500)."}
                }),
                &["query"],
            ),
            move |args| {
                let store = store.clone();
                async move {
                    let query = req_str(&args, "query")?;
                    let types = parse_opt_string_array(&args, "event_types")?;
                    let limit = opt_u64(&args, "limit")?.unwrap_or(50).clamp(1, 500) as usize;
                    let value = store.event_search(
                        opt_str(&args, "session_id"),
                        query,
                        opt_u64(&args, "seq_from")?,
                        opt_u64(&args, "seq_to")?,
                        types.as_deref(),
                        limit,
                    )?;
                    Ok(CallToolResult::json(&value))
                }
            },
        );
    }
    {
        let store = store.clone();
        registry.register_fn(
            "session_event_trace",
            "Read every direct replacement and relationship to a cited source event for one event in an authorized session.",
            object_schema(
                json!({
                    "session_id": {"type": "string", "description": "Target session id. Omit for the current session."},
                    "seq": {"type": "integer", "description": "Target event sequence number."}
                }),
                &["seq"],
            ),
            move |args| {
                let store = store.clone();
                async move {
                    let seq = opt_u64(&args, "seq")?.ok_or_else(|| anyhow!("missing required integer argument `seq`"))?;
                    let value = store.event_trace(opt_str(&args, "session_id"), seq)?;
                    Ok(CallToolResult::json(&value))
                }
            },
        );
    }
    {
        let store = store.clone();
        registry.register_fn(
            "session_send_message",
            "Send a message to an independent session. Use this tool only when the user explicitly asks you to send a message to another session.",
            object_schema(
                json!({
                    "session_id": {"type": "string", "description": "The target session ID."},
                    "message": {"type": "string", "description": "Nonblank message to deliver."}
                }),
                &["session_id", "message"],
            ),
            move |args| {
                let store = store.clone();
                async move {
                    let id = req_str(&args, "session_id")?;
                    let message = req_str(&args, "message")?;
                    let value = store.send_message(id, message)?;
                    Ok(CallToolResult::json(&value))
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn summary_pages_track_cross_process_updates_and_deletes() {
        let dir = tempdir().unwrap();
        let reader = SessionStore::open(dir.path(), dir.path()).unwrap();
        let writer = SessionStore::open(dir.path(), dir.path()).unwrap();
        for id in ["d", "a", "b", "c"] {
            writer
                .create_session_with_id(dir.path(), id, Some("before"))
                .unwrap();
        }
        let all = reader.list_sessions(None, false, 10, 0);
        assert_eq!(reader.list_sessions(None, false, 2, 1), all[1..3]);
        assert!(reader.list_sessions(None, false, 1, usize::MAX).is_empty());
        assert!(reader.list_sessions(None, false, 0, 0).is_empty());
        #[cfg(unix)]
        {
            let a = reader.summary("a".into()).unwrap();
            assert!(Arc::ptr_eq(&a, &reader.summary("a".into()).unwrap()));
        }
        writer.rename_session("a", "edited").unwrap();
        writer.append_message("a", "user", json!("needle")).unwrap();
        let rows = reader.list_sessions(None, false, 3, 0);
        assert_eq!(rows[0]["id"], "a");
        assert_eq!(rows[0]["title"], "edited");
        assert_eq!(rows[0]["message_count"], 1);
        assert_eq!(
            reader
                .search_sessions("needle", Some(&["a".into()]), 2)
                .len(),
            1
        );
        assert!(reader
            .search_sessions("needle", Some(&["d".into()]), 2)
            .is_empty());
        writer.delete_session("a").unwrap();
        assert_eq!(reader.list_sessions(None, false, 10, 0).len(), 3);
        writer
            .create_session_with_id(dir.path(), "a", Some("reused"))
            .unwrap();
        assert_eq!(
            reader.summary("a".into()).unwrap().title.as_deref(),
            Some("reused")
        );
    }

    #[tokio::test]
    async fn session_records_query_and_send_message() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("ws");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&ws).unwrap();
        let store = SessionStore::open(&data, &ws).unwrap();
        let rec = store.create_session(&ws, None).unwrap();
        store.set_current_session(&rec.id);
        store
            .append_message(&rec.id, "user", json!("Please fix the login retry bug"))
            .unwrap();
        store
            .append_event(
                &rec.id,
                "tool",
                json!({"name": "read", "path": "src/login.rs", "summary": "login retry logic"}),
            )
            .unwrap();
        store
            .append_message(
                &rec.id,
                "assistant",
                json!("Fixed the retry bug in src/login.rs"),
            )
            .unwrap();

        let reg = Arc::new(ToolRegistry::new());
        register_tools(&reg, store.clone());

        let sessions = reg.call("list_session", json!({})).await.unwrap();
        let v: Value = serde_json::from_str(&sessions.joined_text()).unwrap();
        assert_eq!(v["sessions"][0]["id"], rec.id);
        assert!(v["sessions"][0]["title"]
            .as_str()
            .unwrap()
            .contains("login retry"));

        let workspaces = reg.call("list_workspace", json!({})).await.unwrap();
        let v: Value = serde_json::from_str(&workspaces.joined_text()).unwrap();
        assert_eq!(
            v["workspaces"][0]["path"],
            std::fs::canonicalize(&ws)
                .unwrap()
                .to_string_lossy()
                .to_string()
        );

        let search = reg
            .call("session_search", json!({"query": "retry"}))
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&search.joined_text()).unwrap();
        assert!(v["results"].as_array().unwrap().len() == 1);
        assert!(v["results"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("retry"));

        let trace = reg.call("session_trace", json!({})).await.unwrap();
        assert!(trace.joined_text().contains(&rec.id));
        assert!(trace.joined_text().contains("message_count"));

        let ev = reg
            .call(
                "session_event_read",
                json!({"seq": 2, "before": 1, "after": 1}),
            )
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&ev.joined_text()).unwrap();
        assert_eq!(v["event"]["seq"], 2);
        assert_eq!(v["event"]["type"], "tool");
        assert_eq!(v["neighbors"].as_array().unwrap().len(), 3);

        let es = reg
            .call(
                "session_event_search",
                json!({"query": "login.rs", "event_types": ["tool"]}),
            )
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&es.joined_text()).unwrap();
        assert_eq!(v["total"], 1);
        assert_eq!(v["matches"][0]["seq"], 2);

        let et = reg
            .call("session_event_trace", json!({"seq": 2}))
            .await
            .unwrap();
        assert!(et.joined_text().contains("\"relationships\""));

        let sent = reg
            .call(
                "session_send_message",
                json!({"session_id": rec.id, "message": "Please continue with tests"}),
            )
            .await
            .unwrap();
        assert!(!sent.is_error, "{}", sent.joined_text());
        assert!(sent.joined_text().contains("queued"));
        let inbox = store.take_inbox(&rec.id);
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0]["message"], "Please continue with tests");

        // Persistence across reopen
        let reopened = SessionStore::open(&data, &ws).unwrap();
        let rec2 = reopened.get(&rec.id).unwrap();
        assert_eq!(rec2.messages.len(), 2);
        assert!(rec2.events.iter().any(|e| e.kind == "session_message"));
        let _ = Path::new(&rec.workspace_root);

        // bad event seq
        let bad = reg
            .call("session_event_read", json!({"seq": 999}))
            .await
            .unwrap();
        assert!(bad.is_error);
        let blank = reg
            .call(
                "session_send_message",
                json!({"session_id": rec.id, "message": "   "}),
            )
            .await
            .unwrap();
        assert!(blank.is_error);
    }
}
