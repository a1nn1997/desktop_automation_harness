//! DeepSeek Harness-compatible execution tools: `bash` with background jobs
//! (`job_list`, `job_output`, `job_kill`) and persistent terminals
//! (`terminal_open`, `terminal_send`, `terminal_read`, `terminal_close`,
//! `terminal_signal`, `terminal_list`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio_util::task::AbortOnDropHandle;

use super::fs::Workspace;
use super::{object_schema, opt_bool, opt_str, opt_u64, req_str, truncate_chars, ToolRegistry};
use crate::mcp::protocol::CallToolResult;

const MAX_JOB_OUTPUT_CHARS: usize = 1_000_000;
const MAX_TERMINAL_BUFFER_BYTES: usize = 512 * 1024;
const DEFAULT_BASH_TIMEOUT_MS: u64 = 120_000;
const MAX_BASH_TIMEOUT_MS: u64 = 600_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobState {
    Running,
    Exited {
        exit_code: Option<i32>,
        success: bool,
    },
    Killed,
}

impl JobState {
    pub fn is_terminal(&self) -> bool {
        !matches!(self, JobState::Running)
    }
}

pub struct Job {
    id: String,
    kind: String,
    description: String,
    command: String,
    cwd: PathBuf,
    state: Mutex<JobState>,
    stdout: Arc<Mutex<JobBuffer>>,
    stderr: Arc<Mutex<JobBuffer>>,
    finished: tokio::sync::Notify,
    cancel: tokio_util::sync::CancellationToken,
    started_at: DateTime<Utc>,
    finished_at: Mutex<Option<DateTime<Utc>>>,
    kill_reason: Mutex<Option<String>>,
}

impl Job {
    fn snapshot(&self) -> Value {
        let state = self.state.lock().expect("job state poisoned").clone();
        let (exit_code, success) = match &state {
            JobState::Exited { exit_code, success } => (json!(exit_code), json!(success)),
            _ => (Value::Null, Value::Null),
        };
        json!({
            "id": self.id,
            "job_id": self.id,
            "kind": self.kind,
            "description": self.description,
            "command": truncate_chars(&self.command, 500),
            "cwd": self.cwd,
            "state": state,
            "status": match &state {
                JobState::Running => "running",
                JobState::Exited { success: true, .. } => "completed",
                JobState::Exited { .. } => "failed",
                JobState::Killed => "killed",
            },
            "exit_code": exit_code,
            "success": success,
            "started_at": self.started_at,
            "finished_at": self.finished_at.lock().expect("finished_at poisoned").clone(),
            "stdout_chars": self.stdout.lock().map(|s| s.chars).unwrap_or(0),
            "stderr_chars": self.stderr.lock().map(|s| s.chars).unwrap_or(0),
            "kill_reason": self.kill_reason.lock().expect("kill_reason poisoned").clone(),
        })
    }

    /// Take output accumulated since the previous read (per stream).
    fn take_unread(&self) -> (String, String) {
        let take =
            |stream: &Mutex<JobBuffer>| stream.lock().expect("stream poisoned").take_unread();
        (take(&self.stdout), take(&self.stderr))
    }

    fn format_exec_output(&self) -> (String, bool) {
        let render = |stream: &Mutex<JobBuffer>| {
            let buf = stream.lock().expect("stream poisoned");
            let text = buf.retained();
            (!text.is_empty()).then(|| truncate_chars(text.trim_end(), 60_000))
        };
        let stdout = render(&self.stdout);
        let stderr = render(&self.stderr);
        let state = self.state.lock().expect("job state poisoned").clone();
        let (code, ok) = match state {
            JobState::Exited { exit_code, success } => (
                exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".into()),
                success,
            ),
            JobState::Running => ("running".to_string(), true),
            JobState::Killed => ("killed".to_string(), false),
        };
        let mut text = format!("exit code: {code}\n");
        if let Some(out) = stdout {
            text.push_str(&format!("\n--- stdout ---\n{out}\n"));
        }
        if let Some(err) = stderr {
            text.push_str(&format!("\n--- stderr ---\n{err}\n"));
        }
        (text, !ok)
    }
}

/// Byte offsets are always UTF-8 boundaries. Keep the cursor under the same
/// lock as the text so rolling the window cannot hide new output.
#[derive(Default)]
struct JobBuffer {
    text: String,
    head: usize,
    unread: usize,
    chars: usize,
}

impl JobBuffer {
    fn retained(&self) -> &str {
        &self.text[self.head..]
    }

    fn push(&mut self, chunk: &str) {
        self.text.push_str(chunk);
        self.chars += chunk.chars().count();
        if self.chars > MAX_JOB_OUTPUT_CHARS {
            let excess = self.chars - MAX_JOB_OUTPUT_CHARS;
            self.head += self.retained().char_indices().nth(excess).unwrap().0;
            self.chars = MAX_JOB_OUTPUT_CHARS;
            self.unread = self.unread.max(self.head);
            // Amortize moves instead of shifting a megabyte on every read.
            if self.head >= 64 * 1024 {
                self.text.drain(..self.head);
                self.unread -= self.head;
                self.head = 0;
            }
        }
    }

    fn take_unread(&mut self) -> String {
        let result = self.text[self.unread..].to_owned();
        self.unread = self.text.len();
        result
    }
}

/// Stream partial lines immediately. A subprocess may emit arbitrarily long
/// lines, so the prefix state must not retain the line itself.
pub(super) async fn drain_reader<R: AsyncRead + Unpin>(
    mut reader: R,
    prefix: &str,
    mut push: impl FnMut(&str),
) -> std::io::Result<()> {
    let mut bytes = [0u8; 4096];
    let mut line_start = true;
    let mut formatted = String::new();
    let mut carry = 0;
    loop {
        let n = reader.read(&mut bytes[carry..]).await?;
        let len = carry + n;
        if len == 0 {
            break;
        }
        // Preserve partial multibyte characters split across reads.
        let end = if n == 0 {
            len
        } else {
            match std::str::from_utf8(&bytes[..len]) {
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                _ => len,
            }
        };
        if end > 0 {
            let text = String::from_utf8_lossy(&bytes[..end]);
            if prefix.is_empty() {
                push(&text);
            } else {
                formatted.clear();
                for part in text.split_inclusive('\n') {
                    if line_start {
                        formatted.push_str(prefix);
                    }
                    formatted.push_str(part);
                    line_start = part.ends_with('\n');
                }
                push(&formatted);
            }
        }
        carry = len - end;
        bytes.copy_within(end..len, 0);
        if n == 0 {
            break;
        }
    }
    Ok(())
}

fn spawn_job_reader(
    reader: impl AsyncRead + Unpin + Send + 'static,
    buf: Arc<Mutex<JobBuffer>>,
    prefix: &'static str,
) -> AbortOnDropHandle<std::io::Result<()>> {
    AbortOnDropHandle::new(tokio::spawn(drain_reader(reader, prefix, move |chunk| {
        buf.lock().expect("stream poisoned").push(chunk);
    })))
}

// A runtime can drop the monitor without ever polling its cancellation branch.
// Tokio clears Child::id after reaping, so never signal a completed job's PID.
pub(super) struct ProcessGroup(pub(super) Child);

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        kill_process_group(self.0.id());
    }
}

pub struct JobManager {
    jobs: Mutex<HashMap<String, Arc<Job>>>,
}

impl Drop for JobManager {
    fn drop(&mut self) {
        for job in self
            .jobs
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            job.cancel.cancel();
        }
    }
}

impl JobManager {
    pub fn new(_workspace: Arc<Workspace>) -> Arc<Self> {
        Arc::new(Self {
            jobs: Mutex::new(HashMap::new()),
        })
    }

    fn spawn_job(
        self: &Arc<Self>,
        kind: &str,
        description: &str,
        command: &str,
        program: &str,
        args: &[String],
        cwd: PathBuf,
    ) -> Result<Arc<Job>> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child: Child = cmd
            .spawn()
            .with_context(|| format!("spawning shell for `{command}`"))?;
        let pid = child.id();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("child stdout unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("child stderr unavailable"))?;
        let out_buf = Arc::new(Mutex::new(JobBuffer::default()));
        let err_buf = Arc::new(Mutex::new(JobBuffer::default()));
        let out_task = spawn_job_reader(stdout, out_buf.clone(), "");
        let err_task = spawn_job_reader(stderr, err_buf.clone(), "[stderr] ");

        let id = format!("job-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        let cancel = tokio_util::sync::CancellationToken::new();
        let job = Arc::new(Job {
            id: id.clone(),
            kind: kind.to_string(),
            description: description.to_string(),
            command: command.to_string(),
            cwd: cwd.clone(),
            state: Mutex::new(JobState::Running),
            stdout: out_buf,
            stderr: err_buf,
            finished: tokio::sync::Notify::new(),
            cancel: cancel.clone(),
            started_at: Utc::now(),
            finished_at: Mutex::new(None),
            kill_reason: Mutex::new(None),
        });
        {
            let mut jobs = self.jobs.lock().expect("jobs poisoned");
            // Bound memory: discard finished jobs beyond the newest 20.
            let mut finished: Vec<(chrono::DateTime<Utc>, String)> = jobs
                .iter()
                .filter_map(|(job_id, job)| {
                    job.finished_at
                        .lock()
                        .ok()
                        .and_then(|f| *f)
                        .map(|t| (t, job_id.clone()))
                })
                .collect();
            if finished.len() >= 20 {
                finished.sort_by_key(|(t, _)| *t);
                let remove_count = finished.len().saturating_sub(19);
                for (_, old_id) in finished.into_iter().take(remove_count) {
                    jobs.remove(&old_id);
                }
            }
            jobs.insert(id.clone(), job.clone());
        }

        let job_monitor = job.clone();
        let mut group = ProcessGroup(child);
        tokio::spawn(async move {
            let child = &mut group.0;
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    kill_process_group(pid);
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    None
                }
                res = child.wait() => Some(res),
            };
            // A grandchild may keep a pipe open indefinitely. On timeout
            // AbortOnDropHandle cancels the reader instead of detaching it.
            let _ = tokio::time::timeout(Duration::from_millis(400), out_task).await;
            let _ = tokio::time::timeout(Duration::from_millis(400), err_task).await;
            {
                let mut state = job_monitor.state.lock().expect("job state poisoned");
                if *state == JobState::Running {
                    *state = match outcome {
                        None => JobState::Killed,
                        Some(Ok(status)) => JobState::Exited {
                            exit_code: status.code(),
                            success: status.success(),
                        },
                        Some(Err(_)) => JobState::Exited {
                            exit_code: None,
                            success: false,
                        },
                    };
                }
            }
            *job_monitor
                .finished_at
                .lock()
                .expect("finished_at poisoned") = Some(Utc::now());
            job_monitor.finished.notify_waiters();
        });

        Ok(job)
    }

    pub fn spawn_bash(
        self: &Arc<Self>,
        description: &str,
        command: &str,
        cwd: PathBuf,
    ) -> Result<Arc<Job>> {
        self.spawn_job(
            "bash",
            description,
            command,
            "bash",
            &["-c".to_string(), command.to_string()],
            cwd,
        )
    }

    fn get(&self, id: &str) -> Result<Arc<Job>> {
        self.jobs
            .lock()
            .expect("jobs poisoned")
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown job id `{id}`"))
    }

    pub fn list(&self) -> Vec<Value> {
        let jobs: Vec<Arc<Job>> = self
            .jobs
            .lock()
            .expect("jobs poisoned")
            .values()
            .cloned()
            .collect();
        let mut rows: Vec<Value> = jobs.iter().map(|j| j.snapshot()).collect();
        rows.sort_by(|a, b| b["started_at"].as_str().cmp(&a["started_at"].as_str()));
        rows
    }

    pub async fn wait_terminal(
        &self,
        id: &str,
        timeout: Duration,
    ) -> Result<(Arc<Job>, JobState, bool)> {
        let job = self.get(id)?;
        // Subscribe before inspecting state to cover a concurrent exit.
        let finished = job.finished.notified();
        let running = !job.state.lock().expect("job state poisoned").is_terminal();
        if running {
            let _ = tokio::time::timeout(timeout, finished).await;
        } else {
            drop(finished);
        }
        let state = job.state.lock().expect("job state poisoned").clone();
        let terminal = state.is_terminal();
        Ok((job, state, terminal))
    }

    pub async fn output(&self, id: &str, wait: bool, timeout: Duration) -> Result<Value> {
        let job = if wait {
            self.wait_terminal(id, timeout).await?.0
        } else {
            self.get(id)?
        };
        let state = job.state.lock().expect("job state poisoned").clone();
        let (out, err) = job.take_unread();
        let mut snap = job.snapshot();
        snap["output"] = json!(out);
        snap["stderr"] = json!(err);
        snap["stdout"] = json!(out);
        snap["running"] = json!(matches!(state, JobState::Running));
        Ok(snap)
    }

    pub async fn kill(&self, id: &str, reason: Option<&str>) -> Result<Value> {
        let job = self.get(id)?;
        let already = job.state.lock().expect("job state poisoned").is_terminal();
        if !already {
            *job.kill_reason.lock().expect("kill_reason poisoned") = reason.map(str::to_string);
            job.cancel.cancel();
            // Wait briefly for the monitor to reap the process and flush output.
            let _ = self.wait_terminal(id, Duration::from_secs(3)).await;
        }
        let mut snap = job.snapshot();
        snap["already_terminal"] = json!(already);
        snap["cancelled"] = json!(true);
        Ok(snap)
    }
}

fn kill_process_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

// ---------------------------------------------------------------------------
// Persistent terminals (piped `bash --norc --noprofile` sessions)
// ---------------------------------------------------------------------------

struct TerminalBuffer {
    text: String,
    /// Total bytes ever appended (monotonic, used to read output since a marker).
    written: usize,
    /// Number of bytes trimmed from the front.
    dropped: usize,
}

impl TerminalBuffer {
    fn push(&mut self, chunk: &str) {
        self.text.push_str(chunk);
        self.written += chunk.len();
        if self.text.len() > MAX_TERMINAL_BUFFER_BYTES {
            let mut cut = self.text.len() - MAX_TERMINAL_BUFFER_BYTES;
            while cut < self.text.len() && !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
            self.dropped += cut;
        }
    }

    fn since(&self, marker: usize) -> String {
        let start = marker.max(self.dropped);
        if start >= self.written {
            return String::new();
        }
        let from = start - self.dropped;
        let from = from.min(self.text.len());
        let mut from = from;
        while from < self.text.len() && !self.text.is_char_boundary(from) {
            from += 1;
        }
        self.text[from..].to_string()
    }
}

struct TerminalSession {
    id: String,
    name: Option<String>,
    backend_type: String,
    cwd: PathBuf,
    stdin: tokio::sync::Mutex<ChildStdin>,
    child: Mutex<Child>,
    _readers: [AbortOnDropHandle<std::io::Result<()>>; 2],
    pid: Option<u32>,
    buffer: Arc<Mutex<TerminalBuffer>>,
    closed: AtomicBool,
    created_at: DateTime<Utc>,
}

impl TerminalSession {
    fn refresh_closed(&self) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let exited = {
            let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
            matches!(child.try_wait(), Ok(Some(_)) | Err(_))
        };
        if exited {
            self.closed.store(true, Ordering::SeqCst);
        }
    }

    fn snapshot(&self) -> Value {
        self.refresh_closed();
        json!({
            "sessionId": self.id,
            "id": self.id,
            "name": self.name,
            "type": self.backend_type,
            "cwd": self.cwd,
            "pid": self.pid,
            "closed": self.closed.load(Ordering::SeqCst),
            "created_at": self.created_at,
        })
    }
}

#[cfg(unix)]
fn descendant_pids(root: u32) -> Vec<i32> {
    use std::collections::HashMap;
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Ok(pid) = name.parse::<u32>() else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some(after_comm) = stat.rsplit_once(')').map(|(_, rest)| rest) else {
                continue;
            };
            let mut fields = after_comm.split_whitespace();
            let _state = fields.next();
            let Some(ppid) = fields.next().and_then(|v| v.parse::<u32>().ok()) else {
                continue;
            };
            children.entry(ppid).or_default().push(pid);
        }
    }
    let mut out = Vec::new();
    let mut stack = children.get(&root).cloned().unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        out.push(pid as i32);
        if let Some(next) = children.get(&pid) {
            stack.extend(next.iter().copied());
        }
    }
    out
}

#[cfg(not(unix))]
fn descendant_pids(_root: u32) -> Vec<i32> {
    Vec::new()
}

pub struct TerminalManager {
    sessions: Mutex<HashMap<String, Arc<TerminalSession>>>,
    workspace: Arc<Workspace>,
}

impl TerminalManager {
    pub fn new(workspace: Arc<Workspace>) -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(HashMap::new()),
            workspace,
        })
    }

    fn get(&self, id: &str) -> Result<Arc<TerminalSession>> {
        self.sessions
            .lock()
            .expect("terminals poisoned")
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown terminal session `{id}`"))
    }

    pub fn open(
        &self,
        backend_type: &str,
        name: Option<String>,
        cwd: Option<&str>,
    ) -> Result<Value> {
        let ty = backend_type.trim().to_ascii_lowercase();
        if !matches!(ty.as_str(), "shell" | "bash" | "sh") {
            bail!("unknown terminal backend type `{backend_type}` (available: shell)");
        }
        let cwd = self.workspace.resolve(cwd.unwrap_or("."))?;
        if !cwd.is_dir() {
            bail!("cwd {} is not a directory", self.workspace.relative(&cwd));
        }
        let program = if ty == "sh" { "sh" } else { "bash" };
        let mut cmd = Command::new(program);
        if program == "bash" {
            cmd.arg("--norc").arg("--noprofile");
        }
        cmd.current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("TERM", "dumb")
            .env("PS1", "")
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawning terminal `{program}`"))?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("terminal stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("terminal stdout unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("terminal stderr unavailable"))?;
        let buffer = Arc::new(Mutex::new(TerminalBuffer {
            text: String::new(),
            written: 0,
            dropped: 0,
        }));

        let readers = [
            spawn_terminal_reader(stdout, buffer.clone(), ""),
            spawn_terminal_reader(stderr, buffer.clone(), "[stderr] "),
        ];

        let id = format!("term-{}", &uuid::Uuid::new_v4().to_string()[..8]);
        let session = Arc::new(TerminalSession {
            id: id.clone(),
            name,
            backend_type: "shell".into(),
            cwd,
            stdin: tokio::sync::Mutex::new(stdin),
            child: Mutex::new(child),
            _readers: readers,
            pid,
            buffer,
            closed: AtomicBool::new(false),
            created_at: Utc::now(),
        });
        self.sessions
            .lock()
            .expect("terminals poisoned")
            .insert(id, session.clone());
        Ok(session.snapshot())
    }

    pub fn list(&self) -> Vec<Value> {
        let sessions: Vec<Arc<TerminalSession>> = self
            .sessions
            .lock()
            .expect("terminals poisoned")
            .values()
            .cloned()
            .collect();
        sessions.iter().map(|s| s.snapshot()).collect()
    }

    pub async fn send(
        &self,
        id: &str,
        text: &str,
        submit: bool,
        run_in_background: bool,
    ) -> Result<Value> {
        let session = self.get(id)?;
        session.refresh_closed();
        if session.closed.load(Ordering::SeqCst) {
            bail!("terminal session `{id}` is closed");
        }
        let marker = {
            let buf = session.buffer.lock().expect("terminal buffer poisoned");
            buf.written
        };
        {
            let mut stdin = session.stdin.lock().await;
            let mut payload = text.to_string();
            if submit {
                payload.push('\n');
            }
            if let Err(err) = stdin.write_all(payload.as_bytes()).await {
                session.closed.store(true, Ordering::SeqCst);
                return Err(err).context("writing to terminal stdin");
            }
            if let Err(err) = stdin.flush().await {
                session.closed.store(true, Ordering::SeqCst);
                return Err(err).context("flushing terminal stdin");
            }
        }
        if run_in_background {
            return Ok(json!({
                "sessionId": session.id,
                "submitted": true,
                "running": true,
                "note": "Input sent; poll terminal_read to collect output.",
            }));
        }
        // Wait for output: return once output appears and then stays quiet, or
        // after a short grace period with no output.
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut last_written = marker;
        let mut last_change = Instant::now();
        let mut saw_output = false;
        loop {
            let written = session
                .buffer
                .lock()
                .expect("terminal buffer poisoned")
                .written;
            if written != last_written {
                last_written = written;
                last_change = Instant::now();
                if written > marker {
                    saw_output = true;
                }
            }
            let quiet_for = last_change.elapsed();
            if saw_output && quiet_for >= Duration::from_millis(140) {
                break;
            }
            if !saw_output && last_change.elapsed() >= Duration::from_millis(600) {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let output = session
            .buffer
            .lock()
            .expect("terminal buffer poisoned")
            .since(marker);
        Ok(json!({
            "sessionId": session.id,
            "output": output,
            "running": !session.closed.load(Ordering::SeqCst),
        }))
    }

    pub fn read(&self, id: &str, offset: usize, count: usize) -> Result<String> {
        let session = self.get(id)?;
        let buf = session.buffer.lock().expect("terminal buffer poisoned");
        let lines: Vec<&str> = buf.text.lines().collect();
        let total = lines.len();
        let count = count.max(1);
        // offset is newest-relative: 0 means start from the tail.
        let end = total.saturating_sub(offset.min(total));
        let start = end.saturating_sub(count);
        let selected = lines[start..end].join("\n");
        if selected.is_empty() {
            Ok(format!("(no output; {total} line(s) retained)"))
        } else {
            Ok(format!(
                "[lines {}-{} of {total}]\n{selected}",
                start + 1,
                end
            ))
        }
    }

    pub fn signal(&self, id: &str, signal: &str) -> Result<Value> {
        let session = self.get(id)?;
        #[cfg(unix)]
        {
            let sig = match signal {
                "SIGINT" => libc::SIGINT,
                "SIGTERM" => libc::SIGTERM,
                "SIGKILL" => libc::SIGKILL,
                "SIGTSTP" => libc::SIGTSTP,
                "SIGHUP" => libc::SIGHUP,
                other => bail!("unsupported signal `{other}`"),
            };
            if sig == libc::SIGKILL {
                // Reject killing the shell itself; users should use terminal_close.
                // We cannot reliably distinguish foreground jobs from the shell with
                // piped I/O, so reject SIGKILL with guidance.
                bail!("SIGKILL targeted at the terminal shell is rejected; use terminal_close to close the session");
            }
            let Some(pid) = session.pid else {
                bail!("terminal session has no pid")
            };
            // Signal only descendants (the foreground command and its
            // children), never the interactive shell itself, so Ctrl+C does
            // not close the whole shell session.
            let targets = descendant_pids(pid);
            if targets.is_empty() {
                return Ok(json!({
                    "sessionId": session.id,
                    "signal": signal,
                    "delivered": false,
                    "note": "no foreground command is running"
                }));
            }
            for target in &targets {
                unsafe {
                    libc::kill(*target, sig);
                }
            }
            Ok(json!({
                "sessionId": session.id,
                "signal": signal,
                "delivered": true,
                "targets": targets.len()
            }))
        }
        #[cfg(not(unix))]
        {
            let _ = (session, signal);
            bail!("terminal_signal is only supported on Unix")
        }
    }

    pub fn close(&self, id: &str) -> Result<Value> {
        let session = self
            .sessions
            .lock()
            .expect("terminals poisoned")
            .remove(id)
            .ok_or_else(|| anyhow!("unknown terminal session `{id}`"))?;
        session.closed.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        if let Some(pid) = session.pid {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGHUP);
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        if let Ok(mut child) = session.child.try_lock() {
            let _ = child.start_kill();
            let _ = child.try_wait();
        }
        Ok(json!({"sessionId": session.id, "closed": true}))
    }

    /// Close every terminal session (called on runtime shutdown/tests).
    pub fn close_all(&self) {
        let ids: Vec<String> = self
            .sessions
            .lock()
            .expect("terminals poisoned")
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let _ = self.close(&id);
        }
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        self.close_all();
    }
}

fn spawn_terminal_reader<R: AsyncRead + Unpin + Send + 'static>(
    reader: R,
    buffer: Arc<Mutex<TerminalBuffer>>,
    prefix: &'static str,
) -> AbortOnDropHandle<std::io::Result<()>> {
    AbortOnDropHandle::new(tokio::spawn(drain_reader(reader, prefix, move |chunk| {
        buffer.lock().expect("terminal buffer poisoned").push(chunk);
    })))
}

/// Register `bash`, background job tools and persistent terminal tools.
pub fn register(registry: &ToolRegistry, workspace: Arc<Workspace>) {
    let jobs = JobManager::new(workspace.clone());
    let terminals = TerminalManager::new(workspace.clone());

    // bash
    {
        let jobs = jobs.clone();
        let ws = workspace.clone();
        registry.register_fn(
            "bash",
            "Execute a bash command (`bash -c`) and return its stdout/stderr. Each call runs in a fresh shell; pass `workdir` instead of using `cd`. Long output is truncated to its tail. On timeout the command moves to the background as a job instead of being killed; use job_output and job_kill to collect or stop it. Set `run_in_background` to start a job immediately.",
            object_schema(
                json!({
                    "description": {"type": "string", "description": "Clear, concise description of what this command does in active voice, 5-10 words (shown in the UI)."},
                    "command": {"type": "string", "description": "The bash command to execute."},
                    "timeoutMs": {"type": "number", "description": "Timeout in milliseconds. On expiry the command continues in the background as a job."},
                    "workdir": {"type": "string", "description": "Working directory for this command. Defaults to the session workspace; a relative path is resolved against it."},
                    "run_in_background": {"type": "boolean", "description": "Run in the background and return a job id immediately."}
                }),
                &["description", "command"],
            ),
            move |args| {
                let jobs = jobs.clone();
                let ws = ws.clone();
                async move {
                    let description = req_str(&args, "description")?;
                    let command = req_str(&args, "command")?;
                    let cwd = ws.resolve(opt_str(&args, "workdir").unwrap_or("."))?;
                    if !cwd.is_dir() {
                        bail!("workdir {} is not a directory", ws.relative(&cwd));
                    }
                    let run_in_background = opt_bool(&args, "run_in_background")?.unwrap_or(false);
                    let timeout_ms = opt_u64(&args, "timeoutMs")?.unwrap_or(DEFAULT_BASH_TIMEOUT_MS).clamp(100, MAX_BASH_TIMEOUT_MS);
                    let job = jobs.spawn_bash(description, command, cwd)?;
                    if run_in_background {
                        return Ok(CallToolResult::json(&json!({
                            "job_id": job.id,
                            "status": "running",
                            "description": description,
                            "note": "Started in the background. Use job_output to read output and job_kill to stop it.",
                        })));
                    }
                    let (job, state, finished) = jobs.wait_terminal(&job.id, Duration::from_millis(timeout_ms)).await?;
                    if !finished {
                        return Ok(CallToolResult::text(format!(
                            "Command exceeded timeoutMs ({timeout_ms}ms) and continues in the background as job `{}`.\nUse job_output(job_id=\"{}\", wait=true) to collect output and job_kill to stop it.\n{}",
                            job.id,
                            job.id,
                            job.format_exec_output().0
                        )));
                    }
                    let _ = state;
                    let (text, is_error) = job.format_exec_output();
                    let result = CallToolResult::text(text);
                    Ok(if is_error { CallToolResult { is_error: true, ..result } } else { result })
                }
            },
        );
    }

    // job_list
    {
        let jobs = jobs.clone();
        registry.register_fn(
            "job_list",
            "List your background jobs (running and finished) with their ids, kinds, and statuses.",
            object_schema(json!({}), &[]),
            move |_args| {
                let jobs = jobs.clone();
                async move {
                    let rows = jobs.list();
                    Ok(CallToolResult::json(
                        &json!({ "jobs": rows, "count": rows.len() }),
                    ))
                }
            },
        );
    }

    // job_output
    {
        let jobs = jobs.clone();
        registry.register_fn(
            "job_output",
            "Read a background job: output since the previous read for stream jobs, or the result of a finished final-output job. With wait=true it blocks until the job finishes or timeout_ms elapses.",
            object_schema(
                json!({
                    "job_id": {"type": "string", "description": "Job id returned by the tool that started the background work."},
                    "wait": {"type": "boolean", "description": "Block until the job finishes or the timeout expires. Defaults to false."},
                    "timeout_ms": {"type": "number", "description": "Max wait in milliseconds with wait: true. Defaults to 30000 and is capped at 600000."}
                }),
                &["job_id"],
            ),
            move |args| {
                let jobs = jobs.clone();
                async move {
                    let id = req_str(&args, "job_id")?;
                    let wait = opt_bool(&args, "wait")?.unwrap_or(false);
                    let timeout_ms = opt_u64(&args, "timeout_ms")?.unwrap_or(30_000).clamp(1, 600_000);
                    let snap = jobs.output(id, wait, Duration::from_millis(timeout_ms)).await?;
                    Ok(CallToolResult::json(&snap))
                }
            },
        );
    }

    // job_kill
    {
        let jobs = jobs.clone();
        registry.register_fn(
            "job_kill",
            "Request cancellation of a running background job.",
            object_schema(
                json!({
                    "job_id": {"type": "string", "description": "Job id returned by the tool that started the background work."},
                    "reason": {"type": "string", "description": "Optional short reason recorded with the job."}
                }),
                &["job_id"],
            ),
            move |args| {
                let jobs = jobs.clone();
                async move {
                    let id = req_str(&args, "job_id")?;
                    let reason = opt_str(&args, "reason");
                    let snap = jobs.kill(id, reason).await?;
                    Ok(CallToolResult::json(&snap))
                }
            },
        );
    }

    // terminal_open
    {
        let terminals = terminals.clone();
        registry.register_fn(
            "terminal_open",
            "Create a persistent, owner-isolated terminal session from a registered backend type. Use this for shell or REPL state that must survive across tool calls.",
            object_schema(
                json!({
                    "type": {"type": "string", "description": "Registered terminal backend type, usually \"shell\"."},
                    "name": {"type": "string", "description": "Optional owner-local display name such as \"main\" or \"gdb\"."},
                    "cwd": {"type": "string", "description": "Initial working directory, relative to the session workspace when not absolute."}
                }),
                &["type"],
            ),
            move |args| {
                let terminals = terminals.clone();
                async move {
                    let ty = req_str(&args, "type")?;
                    let snap = terminals.open(ty, opt_str(&args, "name").map(str::to_string), opt_str(&args, "cwd"))?;
                    Ok(CallToolResult::json(&snap))
                }
            },
        );
    }

    // terminal_send
    {
        let terminals = terminals.clone();
        registry.register_fn(
            "terminal_send",
            "Send text to a persistent terminal. By default Enter is submitted and the call waits for output silence, timeout, or session exit; run_in_background returns immediately and you poll with terminal_read.",
            object_schema(
                json!({
                    "sessionId": {"type": "string", "description": "Terminal session id returned by terminal_open or terminal_list."},
                    "text": {"type": "string", "description": "UTF-8 text to write to the terminal."},
                    "submit": {"type": "boolean", "description": "Submit Enter after text (default true). Set false for control characters or incomplete input."},
                    "run_in_background": {"type": "boolean", "description": "Return immediately; collect output with terminal_read."}
                }),
                &["sessionId", "text"],
            ),
            move |args| {
                let terminals = terminals.clone();
                async move {
                    let id = req_str(&args, "sessionId")?;
                    let text = req_str(&args, "text")?;
                    let submit = opt_bool(&args, "submit")?.unwrap_or(true);
                    let bg = opt_bool(&args, "run_in_background")?.unwrap_or(false);
                    let res = terminals.send(id, text, submit, bg).await?;
                    if let Some(out) = res.get("output").and_then(Value::as_str) {
                        if res.get("running").and_then(Value::as_bool).unwrap_or(false) && out.is_empty() {
                            return Ok(CallToolResult::text(format!("(no output yet)\n{}", serde_json::to_string_pretty(&res)?)));
                        }
                    }
                    Ok(CallToolResult::json(&res))
                }
            },
        );
    }

    // terminal_read
    {
        let terminals = terminals.clone();
        registry.register_fn(
            "terminal_read",
            "Read a bounded page of retained output from a persistent terminal without sending input.",
            object_schema(
                json!({
                    "sessionId": {"type": "string", "description": "Terminal session id."},
                    "offset": {"type": "number", "description": "Newest-relative line offset (default 0)."},
                    "count": {"type": "number", "description": "Requested line count (default 500)."}
                }),
                &["sessionId"],
            ),
            move |args| {
                let terminals = terminals.clone();
                async move {
                    let id = req_str(&args, "sessionId")?;
                    let offset = opt_u64(&args, "offset")?.unwrap_or(0) as usize;
                    let count = opt_u64(&args, "count")?.unwrap_or(500).clamp(1, 5000) as usize;
                    let text = terminals.read(id, offset, count)?;
                    Ok(CallToolResult::text(text))
                }
            },
        );
    }

    // terminal_close
    {
        let terminals = terminals.clone();
        registry.register_fn(
            "terminal_close",
            "Close one persistent terminal and wait until its captured owned process tree is gone.",
            object_schema(
                json!({"sessionId": {"type": "string", "description": "Terminal session id."}}),
                &["sessionId"],
            ),
            move |args| {
                let terminals = terminals.clone();
                async move {
                    let id = req_str(&args, "sessionId")?;
                    let res = terminals.close(id)?;
                    Ok(CallToolResult::json(&res))
                }
            },
        );
    }

    // terminal_signal
    {
        let terminals = terminals.clone();
        registry.register_fn(
            "terminal_signal",
            "Send an allowed signal to the current foreground process group of a persistent terminal.",
            object_schema(
                json!({
                    "sessionId": {"type": "string", "description": "Terminal session id."},
                    "signal": {"type": "string", "enum": ["SIGINT", "SIGTERM", "SIGKILL", "SIGTSTP", "SIGHUP"], "description": "Signal to deliver. Shell-targeted SIGKILL is rejected; use terminal_close."}
                }),
                &["sessionId", "signal"],
            ),
            move |args| {
                let terminals = terminals.clone();
                async move {
                    let id = req_str(&args, "sessionId")?;
                    let signal = req_str(&args, "signal")?;
                    let res = terminals.signal(id, signal)?;
                    Ok(CallToolResult::json(&res))
                }
            },
        );
    }

    // terminal_list
    {
        let terminals = terminals.clone();
        registry.register_fn(
            "terminal_list",
            "List persistent terminal sessions owned by the current agent.",
            object_schema(json!({}), &[]),
            move |_args| {
                let terminals = terminals.clone();
                async move {
                    let rows = terminals.list();
                    Ok(CallToolResult::json(&json!({ "sessions": rows })))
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
    fn rolling_job_cursor_survives_unicode_and_eviction() {
        let mut buf = JobBuffer::default();
        buf.push(&"x".repeat(MAX_JOB_OUTPUT_CHARS));
        assert_eq!(buf.take_unread().len(), MAX_JOB_OUTPUT_CHARS);
        buf.push("東京");
        assert_eq!(buf.take_unread(), "東京");
        buf.push(&"λ".repeat(MAX_JOB_OUTPUT_CHARS + 1));
        assert_eq!(buf.take_unread(), "λ".repeat(MAX_JOB_OUTPUT_CHARS));
        assert_eq!(buf.retained().chars().count(), MAX_JOB_OUTPUT_CHARS);
        assert!(buf.take_unread().is_empty());
    }

    #[tokio::test]
    async fn stderr_streams_unterminated_lines_with_one_prefix() {
        let input = format!("{}λ\nend", "x".repeat(4095));
        let mut parts = Vec::new();
        drain_reader(input.as_bytes(), "[stderr] ", |chunk| {
            parts.push(chunk.to_owned())
        })
        .await
        .unwrap();
        assert!(parts.len() >= 2);
        assert_eq!(
            parts.concat(),
            format!("[stderr] {}λ\n[stderr] end", "x".repeat(4095))
        );
    }

    #[tokio::test]
    async fn job_manager_drop_cancels_and_reaps_live_jobs() {
        let dir = tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        let jobs = JobManager::new(ws);
        let job = jobs
            .spawn_bash("test", "exec sleep 30", dir.path().to_owned())
            .unwrap();
        let finished = job.finished.notified();
        drop(jobs);
        tokio::time::timeout(Duration::from_secs(3), finished)
            .await
            .unwrap();
        assert_eq!(*job.state.lock().unwrap(), JobState::Killed);
    }

    #[tokio::test]
    async fn bash_foreground_background_and_job_lifecycle() {
        let dir = tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        let reg = ToolRegistry::new();
        register(&reg, ws);

        let ok = reg
            .call(
                "bash",
                json!({"description": "say hi", "command": "echo hi && pwd"}),
            )
            .await
            .unwrap();
        assert!(!ok.is_error, "{}", ok.joined_text());
        assert!(ok.joined_text().contains("hi"));
        assert!(ok.joined_text().contains("exit code: 0"));

        let fail = reg
            .call(
                "bash",
                json!({"description": "fail", "command": "echo oops >&2; exit 4"}),
            )
            .await
            .unwrap();
        assert!(fail.is_error);
        assert!(fail.joined_text().contains("oops"));
        assert!(fail.joined_text().contains("exit code: 4"));

        // Background job
        let bg = reg
            .call("bash", json!({"description": "slow echo", "command": "echo start; sleep 0.4; echo done", "run_in_background": true}))
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&bg.joined_text()).unwrap();
        let id = v["job_id"].as_str().unwrap().to_string();
        assert_eq!(v["status"], "running");

        let listed = reg.call("job_list", json!({})).await.unwrap().joined_text();
        assert!(listed.contains(&id), "{listed}");

        // Wait and collect output
        let out = reg
            .call(
                "job_output",
                json!({"job_id": id, "wait": true, "timeout_ms": 5000}),
            )
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&out.joined_text()).unwrap();
        assert_eq!(v["status"], "completed", "{v}");
        assert_eq!(v["exit_code"], 0);
        assert!(v["output"].as_str().unwrap().contains("done"), "{v}");
        // Second read is empty (incremental cursor)
        let again = reg.call("job_output", json!({"job_id": id})).await.unwrap();
        let v: Value = serde_json::from_str(&again.joined_text()).unwrap();
        assert_eq!(v["output"], "");

        // Kill a long-running job
        let bg = reg
            .call("bash", json!({"description": "sleep long", "command": "sleep 30", "run_in_background": true}))
            .await
            .unwrap();
        let id = serde_json::from_str::<Value>(&bg.joined_text()).unwrap()["job_id"]
            .as_str()
            .unwrap()
            .to_string();
        let killed = reg
            .call("job_kill", json!({"job_id": id, "reason": "test"}))
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&killed.joined_text()).unwrap();
        assert_eq!(v["status"], "killed", "{v}");

        // Foreground timeout moves the command to the background instead of killing it.
        let t = reg
            .call("bash", json!({"description": "timeout moves to background", "command": "sleep 1; echo after-timeout", "timeoutMs": 150}))
            .await
            .unwrap();
        assert!(!t.is_error);
        assert!(
            t.joined_text()
                .contains("continues in the background as job"),
            "{}",
            t.joined_text()
        );
        let job_id = t.joined_text().split('`').nth(1).unwrap().to_string();
        let out = reg
            .call(
                "job_output",
                json!({"job_id": job_id, "wait": true, "timeout_ms": 5000}),
            )
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&out.joined_text()).unwrap();
        assert!(
            v["output"].as_str().unwrap().contains("after-timeout"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn persistent_terminal_keeps_state_across_calls() {
        let dir = tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        let reg = ToolRegistry::new();
        register(&reg, ws);
        let opened = reg
            .call("terminal_open", json!({"type": "shell", "name": "main"}))
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&opened.joined_text()).unwrap();
        let id = v["sessionId"].as_str().unwrap().to_string();

        let send = reg
            .call("terminal_send", json!({"sessionId": id, "text": "X=42"}))
            .await
            .unwrap();
        assert!(!send.is_error, "{}", send.joined_text());
        let send = reg
            .call(
                "terminal_send",
                json!({"sessionId": id, "text": "echo value=$X"}),
            )
            .await
            .unwrap();
        let text = send.joined_text();
        assert!(text.contains("value=42"), "{text}");

        let read = reg
            .call("terminal_read", json!({"sessionId": id, "count": 50}))
            .await
            .unwrap();
        assert!(
            read.joined_text().contains("value=42"),
            "{}",
            read.joined_text()
        );

        let list = reg.call("terminal_list", json!({})).await.unwrap();
        assert!(list.joined_text().contains(&id));

        let sig = reg
            .call(
                "terminal_signal",
                json!({"sessionId": id, "signal": "SIGKILL"}),
            )
            .await
            .unwrap();
        assert!(sig.is_error, "SIGKILL on shell should be rejected");

        let closed = reg
            .call("terminal_close", json!({"sessionId": id}))
            .await
            .unwrap();
        assert!(!closed.is_error, "{}", closed.joined_text());
        let list = reg.call("terminal_list", json!({})).await.unwrap();
        assert!(!list.joined_text().contains(&id));
    }
}
