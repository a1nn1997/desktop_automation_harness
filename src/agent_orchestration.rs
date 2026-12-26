//! Agent orchestration: fork subagents with any configured command (by default
//! the local `harness run` CLI), track them, cancel or await them.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, opt_str, opt_u64, req_str, truncate_chars, ToolRegistry};

const MAX_OUTPUT_CHARS: usize = 2_000_000;
const TAIL_CHARS: usize = 4_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    /// Executable used for forked agents (default: `harness`).
    pub program: String,
    /// Compatibility mode for OpenCode-compatible CLIs using `run --format json`
    /// flags. Disabled by default: generic mode invokes `program` with `args`
    /// followed by the prompt.
    pub use_opencode_flags: bool,
    /// Arguments placed before the prompt in generic mode.
    pub args: Vec<String>,
    pub default_model: Option<String>,
    pub default_agent: Option<String>,
    pub max_concurrent: usize,
    /// Pass `--auto` in legacy JSON-flag mode (auto-approve permissions).
    pub auto_approve: bool,
    pub timeout_secs: u64,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            program: "harness".into(),
            use_opencode_flags: false,
            args: vec!["run".into()],
            default_model: None,
            default_agent: None,
            max_concurrent: 4,
            auto_approve: false,
            timeout_secs: 1800,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Running,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}

impl AgentState {
    pub fn is_terminal(&self) -> bool {
        !matches!(self, AgentState::Running)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRunInfo {
    pub id: String,
    pub name: Option<String>,
    pub prompt: String,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub directory: String,
    pub worktree: Option<String>,
    pub state: AgentState,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub output_tail: String,
    pub output_chars: usize,
}

#[derive(Debug, Clone)]
pub enum WorktreeRequest {
    /// `--worktree` with an auto-generated name.
    Auto,
    Named(String),
}

#[derive(Debug, Clone)]
pub struct AgentRequest {
    pub prompt: String,
    pub name: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub directory: Option<String>,
    pub worktree: Option<WorktreeRequest>,
}

impl AgentRequest {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            name: None,
            title: None,
            model: None,
            agent: None,
            directory: None,
            worktree: None,
        }
    }
}

/// Local title for an agent session: the given title, else its name, else the
/// first line of the prompt.
fn session_title(req: &AgentRequest) -> String {
    [req.title.as_deref(), req.name.as_deref()]
        .into_iter()
        .flatten()
        .chain(req.prompt.lines())
        .map(str::trim)
        // A leading dash would be read as another option.
        .map(|t| t.trim_start_matches('-').trim_start())
        .find(|t| !t.is_empty())
        .map(|t| t.chars().take(80).collect())
        .unwrap_or_else(|| "Harness agent".into())
}

tokio::task_local! {
    /// Conversation whose turn is running in the current task.
    static OWNER: String;
}

/// Run a conversation turn so subagents it starts belong to `session_id`.
pub async fn in_session<F: std::future::Future>(session_id: &str, turn: F) -> F::Output {
    OWNER.scope(session_id.to_string(), turn).await
}

fn current_owner() -> Option<String> {
    OWNER.try_with(Clone::clone).ok().filter(|s| !s.is_empty())
}

/// Characters of one subagent summary attached to a follow-up message, and of
/// all of them together. The rest is available through `agent_status`.
const REPORT_CHARS: usize = 1_500;
const REPORTS_CHARS: usize = 4_500;
/// A result that keeps travelling with failing messages is dropped after this
/// many attempts, so it can never block the conversation.
const MAX_REPORT_ATTEMPTS: u8 = 3;

struct RunInner {
    info: AgentRunInfo,
    /// Session whose turn started this run.
    owner: Option<String>,
    /// The final result was already handed to whoever waited for it.
    reported: bool,
    attempts: u8,
    /// Process group leader while the run is active.
    pid: Option<u32>,
    /// Cancelling this token makes the monitor task kill the child process.
    cancel: tokio_util::sync::CancellationToken,
    output: Arc<Mutex<String>>,
}

type SharedRun = Arc<Mutex<RunInner>>;

pub struct AgentManager {
    cfg: AgentConfig,
    workspace_root: std::path::PathBuf,
    semaphore: Arc<Semaphore>,
    runs: Mutex<HashMap<String, SharedRun>>,
}

impl AgentManager {
    pub fn new(cfg: AgentConfig, workspace_root: impl Into<std::path::PathBuf>) -> Arc<Self> {
        let permits = cfg.max_concurrent.max(1);
        Arc::new(Self {
            cfg,
            workspace_root: workspace_root.into(),
            semaphore: Arc::new(Semaphore::new(permits)),
            runs: Mutex::new(HashMap::new()),
        })
    }

    pub fn config(&self) -> &AgentConfig {
        &self.cfg
    }

    fn sanitize_worktree_name(name: &str) -> String {
        let cleaned: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let trimmed = cleaned.trim_matches('-').to_string();
        if trimmed.is_empty() {
            "agent".into()
        } else {
            trimmed
        }
    }

    fn build_command(
        &self,
        req: &AgentRequest,
        cwd: &std::path::Path,
        worktree_flag: Option<&str>,
    ) -> Command {
        let mut cmd = Command::new(&self.cfg.program);
        if self.cfg.use_opencode_flags {
            cmd.arg("run").arg("--format").arg("json");
            if let Some(model) = req.model.as_deref().or(self.cfg.default_model.as_deref()) {
                cmd.arg("--model").arg(model);
            }
            if let Some(agent) = req.agent.as_deref().or(self.cfg.default_agent.as_deref()) {
                cmd.arg("--agent").arg(agent);
            }
            // Always name the session in legacy JSON-flag mode so compatible
            // CLIs do not spend an extra model request inventing a title.
            cmd.arg("--title").arg(session_title(req));
            if self.cfg.auto_approve {
                cmd.arg("--auto");
            }
            if let Some(flag) = worktree_flag {
                cmd.arg(flag);
            }
        } else {
            for arg in &self.cfg.args {
                cmd.arg(arg);
            }
            if let Some(flag) = worktree_flag {
                cmd.arg(flag);
            }
        }
        cmd.arg(&req.prompt)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Own process group on Unix so cancellation/timeout can kill grandchildren too.
        #[cfg(unix)]
        cmd.process_group(0);
        cmd
    }

    fn resolve_dir(&self, directory: Option<&str>) -> Result<std::path::PathBuf> {
        let raw = match directory {
            None => self.workspace_root.clone(),
            Some(d) => {
                let p = std::path::Path::new(d);
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    self.workspace_root.join(p)
                }
            }
        };
        let canon = std::fs::canonicalize(&raw)
            .with_context(|| format!("directory {} does not exist", raw.display()))?;
        if !canon.starts_with(&self.workspace_root) {
            bail!(
                "directory {} is outside the workspace root",
                canon.display()
            );
        }
        if !canon.is_dir() {
            bail!("{} is not a directory", canon.display());
        }
        Ok(canon)
    }

    /// Fork a new agent run. Returns immediately with a snapshot of the run.
    pub async fn fork(&self, req: AgentRequest) -> Result<AgentRunInfo> {
        if req.prompt.trim().is_empty() {
            bail!("agent prompt must not be empty");
        }
        let cwd = self.resolve_dir(req.directory.as_deref())?;
        let worktree_flag = match &req.worktree {
            None => None,
            Some(WorktreeRequest::Auto) => Some("--worktree".to_string()),
            Some(WorktreeRequest::Named(n)) => {
                Some(format!("--worktree={}", Self::sanitize_worktree_name(n)))
            }
        };
        let model = req.model.clone().or_else(|| self.cfg.default_model.clone());
        let agent = req.agent.clone().or_else(|| self.cfg.default_agent.clone());

        // Backpressure: wait for a concurrency slot before spawning.
        let permit = self
            .semaphore
            .clone()
            .acquire_owned()
            .await
            .context("agent concurrency semaphore closed")?;

        let mut cmd = self.build_command(&req, &cwd, worktree_flag.as_deref());
        // ETXTBSY can occur transiently when an executable/script is being
        // updated or inherited-write races at spawn time. Retry briefly without
        // repeating any agent side effects (the process did not start).
        let mut spawn_attempt = 0u8;
        let mut child = loop {
            match cmd.spawn() {
                Ok(child) => break child,
                Err(err) if spawn_attempt < 3 && is_executable_busy_error(&err) => {
                    spawn_attempt += 1;
                    tokio::time::sleep(Duration::from_millis(20 * spawn_attempt as u64)).await;
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!(
                            "failed to spawn agent program `{}` (is it installed and on PATH?)",
                            self.cfg.program
                        )
                    })
                }
            }
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let id = Uuid::new_v4().to_string();
        let output = Arc::new(Mutex::new(String::new()));
        let info = AgentRunInfo {
            id: id.clone(),
            name: req.name.clone(),
            prompt: req.prompt.clone(),
            model,
            agent,
            directory: cwd.display().to_string(),
            worktree: worktree_flag
                .as_ref()
                .map(|f| f.trim_start_matches("--worktree=").to_string())
                .map(|s| if s == "--worktree" { "auto".into() } else { s }),
            state: AgentState::Running,
            exit_code: None,
            error: None,
            started_at: Utc::now(),
            finished_at: None,
            output_tail: String::new(),
            output_chars: 0,
        };

        let cancel = tokio_util::sync::CancellationToken::new();
        let run: SharedRun = Arc::new(Mutex::new(RunInner {
            info: info.clone(),
            owner: current_owner(),
            reported: false,
            attempts: 0,
            pid: child.id(),
            cancel: cancel.clone(),
            output: output.clone(),
        }));
        self.runs
            .lock()
            .expect("runs poisoned")
            .insert(id.clone(), run.clone());

        // Monitor task: drain stdout/stderr, wait for exit, honor timeout/cancel, update state.
        let timeout = Duration::from_secs(self.cfg.timeout_secs.max(1));
        let monitor_run = run.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let out_task = stdout.map(|s| spawn_reader(s, output.clone(), false));
            let err_task = stderr.map(|s| spawn_reader(s, output.clone(), true));

            let mut child: Child = child;
            let child_pid = child.id();
            // Wait for exit, cancellation or timeout. `biased` makes cancel win ties.
            let outcome = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    kill_process_tree(&mut child, child_pid).await;
                    MonitorOutcome::Cancelled
                }
                res = tokio::time::timeout(timeout, child.wait()) => match res {
                    Ok(Ok(status)) => MonitorOutcome::Exited(status),
                    Ok(Err(e)) => MonitorOutcome::WaitError(e.to_string()),
                    Err(_) => {
                        kill_process_tree(&mut child, child_pid).await;
                        MonitorOutcome::TimedOut
                    }
                }
            };

            // Give readers a moment to drain remaining output, then stop waiting on them.
            for task in [out_task, err_task].into_iter().flatten() {
                let mut task = task;
                if tokio::time::timeout(Duration::from_millis(500), &mut task)
                    .await
                    .is_err()
                {
                    task.abort();
                }
            }

            let mut guard = monitor_run.lock().expect("run poisoned");
            guard.pid = None;
            match outcome {
                MonitorOutcome::Exited(status) => {
                    guard.info.exit_code = status.code();
                    if guard.info.state == AgentState::Running {
                        if status.success() {
                            guard.info.state = AgentState::Completed;
                        } else {
                            guard.info.state = AgentState::Failed;
                            guard.info.error = Some(format!("agent exited with {status}"));
                        }
                    }
                }
                MonitorOutcome::WaitError(e) => {
                    if guard.info.state == AgentState::Running {
                        guard.info.state = AgentState::Failed;
                        guard.info.error = Some(format!("waiting for agent failed: {e}"));
                    }
                }
                MonitorOutcome::Cancelled => {
                    guard.info.state = AgentState::Cancelled;
                }
                MonitorOutcome::TimedOut => {
                    if guard.info.state == AgentState::Running {
                        guard.info.state = AgentState::TimedOut;
                        guard.info.error = Some(format!(
                            "agent timed out after {}s and was killed",
                            timeout.as_secs()
                        ));
                    }
                }
            }
            guard.info.finished_at = Some(Utc::now());
            let text = output.lock().map(|o| o.clone()).unwrap_or_default();
            guard.info.output_chars = text.chars().count();
            guard.info.output_tail = tail_chars(&text, TAIL_CHARS);
            if guard.info.state == AgentState::Running {
                // Defensive: state should have been set above.
                guard.info.state = AgentState::Completed;
            }
        });

        Ok(info)
    }

    fn snapshot(run: &SharedRun) -> AgentRunInfo {
        let guard = run.lock().expect("run poisoned");
        let mut info = guard.info.clone();
        if let Ok(text) = guard.output.lock() {
            info.output_chars = text.chars().count();
            info.output_tail = tail_chars(&text, TAIL_CHARS);
        }
        info
    }

    pub fn status(&self, id: &str) -> Result<AgentRunInfo> {
        let run = self
            .runs
            .lock()
            .expect("runs poisoned")
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown agent run id `{id}`"))?;
        Ok(Self::snapshot(&run))
    }

    pub fn list(&self) -> Vec<AgentRunInfo> {
        let runs: Vec<SharedRun> = self
            .runs
            .lock()
            .expect("runs poisoned")
            .values()
            .cloned()
            .collect();
        let mut infos: Vec<AgentRunInfo> = runs.iter().map(Self::snapshot).collect();
        infos.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        infos
    }

    /// Full captured output (stdout + stderr) for a run.
    pub fn output(&self, id: &str) -> Result<String> {
        let run = self
            .runs
            .lock()
            .expect("runs poisoned")
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown agent run id `{id}`"))?;
        let guard = run.lock().expect("run poisoned");
        Ok(guard.output.lock().map(|o| o.clone()).unwrap_or_default())
    }

    /// Cancel a running agent. Returns the updated snapshot.
    pub fn cancel(&self, id: &str) -> Result<AgentRunInfo> {
        let run = self
            .runs
            .lock()
            .expect("runs poisoned")
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown agent run id `{id}`"))?;
        {
            let mut guard = run.lock().expect("run poisoned");
            if guard.info.state.is_terminal() {
                bail!("agent run `{id}` is already {:?}", guard.info.state);
            }
            guard.info.state = AgentState::Cancelled;
            guard.info.error = Some("cancelled by user".into());
            guard.cancel.cancel();
        }
        Ok(Self::snapshot(&run))
    }

    fn set_reported(&self, ids: &[String], reported: bool) {
        let runs = self.runs.lock().expect("runs poisoned");
        for run in ids.iter().filter_map(|id| runs.get(id)) {
            run.lock().expect("run poisoned").reported = reported;
        }
    }

    /// Finished runs of the calling conversation that nobody was told about yet.
    /// Every result is handed out once, however long ago the run finished.
    /// The second value is the number of its runs still active.
    pub fn take_completions(&self) -> (Vec<AgentRunInfo>, usize) {
        self.take_completions_for(current_owner().as_deref(), true)
    }

    fn take_completions_for(
        &self,
        owner: Option<&str>,
        include_unowned: bool,
    ) -> (Vec<AgentRunInfo>, usize) {
        let runs: Vec<SharedRun> = self
            .runs
            .lock()
            .expect("runs poisoned")
            .values()
            .cloned()
            .collect();
        let mut done = Vec::new();
        let mut active = 0;
        for run in runs {
            {
                let mut guard = run.lock().expect("run poisoned");
                let mine = match guard.owner.as_deref() {
                    None => include_unowned,
                    some => some == owner,
                };
                if !mine || guard.reported {
                    continue;
                }
                if guard.info.finished_at.is_none() {
                    active += 1;
                    continue;
                }
                guard.reported = true;
            }
            done.push(Self::snapshot(&run));
        }
        done.sort_by_key(|info| info.finished_at);
        (done, active)
    }

    /// Text for the next message of `session_id` describing its background
    /// subagents that finished since, with the ids to pass to
    /// [`Self::restore_reports`] if that message does not go through.
    pub fn take_reports(&self, session_id: &str) -> Option<(String, Vec<String>)> {
        let (mut done, _) = self.take_completions_for(Some(session_id), false);
        if done.is_empty() {
            return None;
        }
        let later: Vec<String> = done
            .drain(done.len().min(REPORTS_CHARS / REPORT_CHARS)..)
            .map(|info| info.id)
            .collect();
        self.set_reported(&later, false);
        let mut text = String::new();
        for info in &done {
            let raw = self.output(&info.id).unwrap_or_default();
            let summary =
                summarize_agent_output(&raw).replace("</background_agent", "<\\/background_agent");
            text.push_str(&format!(
                "\n\n<background_agent id=\"{}\" state=\"{}\">\n{}\n</background_agent>",
                info.id,
                serde_json::to_value(&info.state)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default(),
                truncate_chars(summary.trim(), REPORT_CHARS)
            ));
        }
        tracing::info!(
            event = "subagent_results_attached",
            session = %session_id,
            count = done.len(),
            "attached finished background subagents to the conversation"
        );
        Some((text, done.into_iter().map(|info| info.id).collect()))
    }

    /// Offer results again after the message carrying them was rolled back.
    pub fn restore_reports(&self, ids: &[String]) {
        let runs = self.runs.lock().expect("runs poisoned");
        for run in ids.iter().filter_map(|id| runs.get(id)) {
            let mut guard = run.lock().expect("run poisoned");
            guard.attempts += 1;
            guard.reported = guard.attempts >= MAX_REPORT_ATTEMPTS;
        }
    }

    /// Kill every active run with its whole process group. Used on exit, when
    /// the monitor tasks no longer get a chance to do it.
    pub fn kill_all(&self) {
        let runs = self.runs.lock().expect("runs poisoned");
        for run in runs.values() {
            let mut guard = run.lock().expect("run poisoned");
            guard.cancel.cancel();
            if let Some(pid) = guard.pid.take() {
                if guard.info.state == AgentState::Running {
                    guard.info.state = AgentState::Cancelled;
                }
                #[cfg(unix)]
                // SAFETY: plain kill(2) on the process group created for this run.
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
                #[cfg(not(unix))]
                let _ = pid;
            }
        }
    }

    /// Wait until a run reaches a terminal state or `timeout` elapses.
    pub async fn wait(&self, id: &str, timeout: Duration) -> Result<AgentRunInfo> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let info = self.status(id)?;
            if info.finished_at.is_some() {
                self.set_reported(&[id.to_string()], true);
                return Ok(info);
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(info);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn is_executable_busy_error(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::ETXTBSY)
    }
    #[cfg(not(unix))]
    {
        let _ = err;
        false
    }
}

enum MonitorOutcome {
    Exited(std::process::ExitStatus),
    WaitError(String),
    Cancelled,
    TimedOut,
}

fn spawn_reader<R>(
    reader: R,
    output: Arc<Mutex<String>>,
    is_stderr: bool,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let chunk = if is_stderr {
                format!("[stderr] {line}\n")
            } else {
                format!("{line}\n")
            };
            if let Ok(mut buf) = output.lock() {
                buf.push_str(&chunk);
                if buf.len() > MAX_OUTPUT_CHARS {
                    let mut cut = buf.len() - MAX_OUTPUT_CHARS;
                    while cut < buf.len() && !buf.is_char_boundary(cut) {
                        cut += 1;
                    }
                    buf.drain(..cut);
                }
            }
        }
    })
}

/// Kill a child and (on Unix) its whole process group, then reap it.
async fn kill_process_tree(child: &mut Child, pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = pid {
        // SAFETY: plain kill(2) syscall on a process group we created.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

fn tail_chars(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    s.chars().skip(count - max).collect()
}

/// Extract the final assistant text from JSON-lines CLI output when present;
/// otherwise return the raw tail.
pub fn summarize_agent_output(raw: &str) -> String {
    let mut last_text: Option<String> = None;
    for line in raw.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        for key in ["text", "content", "result"] {
            if let Some(s) = v
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                last_text = Some(s.to_string());
            }
        }
        if let Some(part) = v
            .pointer("/part/text")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            last_text = Some(part.to_string());
        }
    }
    last_text.unwrap_or_else(|| tail_chars(raw, TAIL_CHARS))
}

fn worktree_from_arg(args: &Value) -> Option<WorktreeRequest> {
    match args.get("worktree") {
        Some(Value::Bool(true)) => Some(WorktreeRequest::Auto),
        Some(Value::String(s)) if !s.trim().is_empty() => {
            Some(WorktreeRequest::Named(s.trim().to_string()))
        }
        _ => None,
    }
}

/// Register `agent_fork`, `agent_status`, `agent_list`, `agent_wait`, `agent_cancel`.
pub fn register_tools(registry: &Arc<ToolRegistry>, manager: Arc<AgentManager>) {
    {
        let manager = manager.clone();
        registry.register_fn(
            "agent_fork",
            "Fork a subagent with the configured command (default `harness run`) on a prompt, optionally in its own git worktree or subdirectory. Waits for completion by default and returns the result; set `wait=false` to poll with agent_status. Runs can be cancelled with agent_cancel.",
            object_schema(
                json!({
                    "prompt": {"type": "string", "description": "Task for the forked agent"},
                    "name": {"type": "string", "description": "Optional label stored with the run"},
                    "title": {"type": "string", "description": "Optional session title"},
                    "model": {"type": "string", "description": "Model reference, e.g. provider/model"},
                    "agent": {"type": "string", "description": "Optional agent preset or role name"},
                    "directory": {"type": "string", "description": "Workspace-relative working directory"},
                    "worktree": {"type": ["boolean", "string"], "description": "true for an auto-named git worktree, or a worktree name"},
                    "wait": {"type": "boolean", "description": "Wait for completion (default true)"},
                    "timeout_secs": {"type": "integer", "minimum": 1, "description": "Max seconds to wait when wait=true (default 1800)"}
                }),
                &["prompt"],
            ),
            move |args| {
                let manager = manager.clone();
                async move {
                    let wait = crate::tools::opt_bool(&args, "wait")?.unwrap_or(true);
                    let req = AgentRequest {
                        prompt: req_str(&args, "prompt")?.to_string(),
                        name: opt_str(&args, "name").map(str::to_string),
                        title: opt_str(&args, "title").map(str::to_string),
                        model: opt_str(&args, "model").map(str::to_string),
                        agent: opt_str(&args, "agent").map(str::to_string),
                        directory: opt_str(&args, "directory").map(str::to_string),
                        worktree: worktree_from_arg(&args),
                    };
                    let info = manager.fork(req).await?;
                    let info = if wait {
                        let timeout = opt_u64(&args, "timeout_secs")?
                            .unwrap_or(1800)
                            .clamp(1, 86_400);
                        manager.wait(&info.id, Duration::from_secs(timeout)).await?
                    } else {
                        info
                    };
                    let raw = manager.output(&info.id).unwrap_or_default();
                    let result = json!({
                        "run": info,
                        "output": truncate_chars(&raw, 40_000),
                        "summary": summarize_agent_output(&raw),
                    });
                    let accepted_async = !wait && info.state == AgentState::Running;
                    let mut res = CallToolResult::json(&result);
                    if !accepted_async && info.state != AgentState::Completed {
                        res.is_error = true;
                    }
                    Ok(res)
                }
            },
        );
    }

    {
        let manager = manager.clone();
        registry.register_fn(
            "agent_status",
            "Get the state, exit code, output tail and summary of a forked agent run.",
            object_schema(json!({"id": {"type": "string"}}), &["id"]),
            move |args| {
                let manager = manager.clone();
                async move {
                    let id = req_str(&args, "id")?;
                    let info = manager.status(id)?;
                    let raw = manager.output(id).unwrap_or_default();
                    Ok(CallToolResult::json(&json!({
                        "run": info,
                        "summary": summarize_agent_output(&raw),
                    })))
                }
            },
        );
    }

    {
        let manager = manager.clone();
        registry.register_fn(
            "agent_list",
            "List all forked agent runs in this session, newest first.",
            object_schema(json!({}), &[]),
            move |_args| {
                let manager = manager.clone();
                async move { Ok(CallToolResult::json(&manager.list())) }
            },
        );
    }

    {
        let manager = manager.clone();
        registry.register_fn(
            "agent_wait",
            "Wait for a forked agent run to finish (or until timeout_secs) and return its status and output.",
            object_schema(
                json!({
                    "id": {"type": "string"},
                    "timeout_secs": {"type": "integer", "minimum": 1, "description": "Default 300"}
                }),
                &["id"],
            ),
            move |args| {
                let manager = manager.clone();
                async move {
                    let id = req_str(&args, "id")?;
                    let timeout = opt_u64(&args, "timeout_secs")?
                        .unwrap_or(300)
                        .clamp(1, 86_400);
                    let info = manager.wait(id, Duration::from_secs(timeout)).await?;
                    let raw = manager.output(id).unwrap_or_default();
                    Ok(CallToolResult::json(&json!({
                        "run": info,
                        "summary": summarize_agent_output(&raw),
                        "output": truncate_chars(&raw, 40_000),
                    })))
                }
            },
        );
    }

    registry.register_fn(
        "agent_cancel",
        "Cancel a running forked agent.",
        object_schema(json!({"id": {"type": "string"}}), &["id"]),
        move |args| {
            let manager = manager.clone();
            async move {
                let id = req_str(&args, "id")?;
                let info = manager.cancel(id)?;
                Ok(CallToolResult::json(&info))
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script_agent_cfg(dir: &std::path::Path) -> AgentConfig {
        // A tiny fake agent: prints args and sleeps briefly so we can observe Running.
        let script = dir.join("fake-agent.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"fake-agent:$*\"\nsleep 0.2\necho done\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        AgentConfig {
            program: script.display().to_string(),
            use_opencode_flags: false,
            args: Vec::new(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn fork_wait_and_list() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = script_agent_cfg(dir.path());
        let manager = AgentManager::new(cfg, dir.path());
        let info = manager
            .fork(AgentRequest::new("hello world"))
            .await
            .unwrap();
        assert_eq!(info.state, AgentState::Running);

        let done = manager
            .wait(&info.id, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(done.state, AgentState::Completed, "{done:?}");
        assert_eq!(done.exit_code, Some(0));
        let out = manager.output(&info.id).unwrap();
        assert!(out.contains("fake-agent:hello world"), "{out}");
        assert_eq!(manager.list().len(), 1);
    }

    #[tokio::test]
    async fn failing_agent_is_marked_failed() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fail.sh");
        std::fs::write(&script, "#!/bin/sh\necho bad >&2\nexit 7\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cfg = AgentConfig {
            program: script.display().to_string(),
            use_opencode_flags: false,
            args: Vec::new(),
            ..Default::default()
        };
        let manager = AgentManager::new(cfg, dir.path());
        let info = manager.fork(AgentRequest::new("x")).await.unwrap();
        let done = manager
            .wait(&info.id, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(done.state, AgentState::Failed);
        assert_eq!(done.exit_code, Some(7));
        let out = manager.output(&info.id).unwrap();
        assert!(out.contains("[stderr] bad"), "{out}");
    }

    #[tokio::test]
    async fn cancel_and_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("slow.sh");
        std::fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cfg = AgentConfig {
            program: script.display().to_string(),
            use_opencode_flags: false,
            args: Vec::new(),
            timeout_secs: 1,
            ..Default::default()
        };
        let manager = AgentManager::new(cfg, dir.path());

        let info = manager.fork(AgentRequest::new("slow")).await.unwrap();
        let cancelled = manager.cancel(&info.id).unwrap();
        assert_eq!(cancelled.state, AgentState::Cancelled);
        let done = manager
            .wait(&info.id, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(done.state, AgentState::Cancelled);

        let info2 = manager.fork(AgentRequest::new("slow2")).await.unwrap();
        let timed = manager
            .wait(&info2.id, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(timed.state, AgentState::TimedOut);
    }

    #[test]
    fn default_subagent_uses_harness_run_and_legacy_json_mode_gets_a_title() {
        let mut req = AgentRequest::new("\n--fix the parser\nmore");
        assert_eq!(session_title(&req), "fix the parser");
        req.name = Some("parser".into());
        assert_eq!(session_title(&req), "parser");
        req.title = Some("Fix it".into());
        assert_eq!(session_title(&req), "Fix it");

        let default_cfg = AgentConfig::default();
        assert_eq!(default_cfg.program, "harness");
        assert_eq!(default_cfg.args, vec!["run"]);
        assert!(!default_cfg.use_opencode_flags);
        let manager = AgentManager::new(default_cfg, "/tmp");
        let cmd = manager.build_command(&AgentRequest::new("hi"), "/tmp".as_ref(), None);
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_str().unwrap())
            .collect();
        assert_eq!(args, vec!["run", "hi"]);

        let legacy = AgentConfig {
            program: "opencode".into(),
            use_opencode_flags: true,
            ..Default::default()
        };
        let manager = AgentManager::new(legacy, "/tmp");
        let cmd = manager.build_command(&AgentRequest::new("hi"), "/tmp".as_ref(), None);
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_str().unwrap())
            .collect();
        assert!(args.windows(2).any(|w| w == ["--title", "hi"]), "{args:?}");
    }

    #[test]
    fn summarizes_json_output() {
        let raw =
            "{\"type\":\"step\",\"text\":\"first\"}\n{\"part\":{\"text\":\"final answer\"}}\n";
        assert_eq!(summarize_agent_output(raw), "final answer");
        assert_eq!(summarize_agent_output("plain text"), "plain text");
    }
    #[tokio::test]
    async fn async_launch_envelopes_succeed_and_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("worker.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\nif [ \"$1\" = \"gamma\" ]; then sleep 30; fi\necho \"worker:$1\"\nsleep 0.5\necho done\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cfg = AgentConfig {
            program: script.display().to_string(),
            use_opencode_flags: false,
            args: Vec::new(),
            ..Default::default()
        };
        let manager = AgentManager::new(cfg, dir.path());
        let registry = Arc::new(ToolRegistry::new());
        register_tools(&registry, manager.clone());

        let a = registry
            .call("agent_fork", json!({"prompt": "alpha", "wait": false}))
            .await
            .unwrap();
        assert!(
            !a.is_error,
            "async launch must not be flagged as error: {}",
            a.joined_text()
        );
        let va: Value = serde_json::from_str(&a.joined_text()).unwrap();
        let id_a = va["run"]["id"].as_str().unwrap().to_string();
        assert_eq!(va["run"]["state"], "running");

        let b = registry
            .call("agent_fork", json!({"prompt": "beta", "wait": false}))
            .await
            .unwrap();
        assert!(!b.is_error);
        let vb: Value = serde_json::from_str(&b.joined_text()).unwrap();
        let id_b = vb["run"]["id"].as_str().unwrap().to_string();
        assert_ne!(id_a, id_b);

        let c = registry
            .call("agent_fork", json!({"prompt": "gamma", "wait": false}))
            .await
            .unwrap();
        assert!(!c.is_error);
        let vc: Value = serde_json::from_str(&c.joined_text()).unwrap();
        let id_c = vc["run"]["id"].as_str().unwrap().to_string();

        let done_a = registry
            .call("agent_wait", json!({"id": id_a, "timeout_secs": 10}))
            .await
            .unwrap();
        let done_b = registry
            .call("agent_wait", json!({"id": id_b, "timeout_secs": 10}))
            .await
            .unwrap();
        assert_eq!(done_a.joined_text().contains("worker:alpha"), true);
        assert_eq!(done_b.joined_text().contains("worker:beta"), true);
        let cancelled = registry
            .call("agent_cancel", json!({"id": id_c}))
            .await
            .unwrap();
        let vcancel: Value = serde_json::from_str(&cancelled.joined_text()).unwrap();
        assert_eq!(vcancel["state"], "cancelled");
        let unknown = registry
            .call("agent_cancel", json!({"id": "does-not-exist"}))
            .await
            .unwrap();
        assert!(
            unknown.is_error,
            "unknown id should be an error result: {}",
            unknown.joined_text()
        );
        let dup = registry
            .call("agent_cancel", json!({"id": id_a}))
            .await
            .unwrap();
        assert!(
            dup.is_error,
            "cancelling a completed run should report terminal state: {}",
            dup.joined_text()
        );
    }

    fn shell_manager(dir: &std::path::Path, script: &str) -> Arc<AgentManager> {
        let path = dir.join("agent.sh");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cfg = AgentConfig {
            program: path.display().to_string(),
            use_opencode_flags: false,
            args: Vec::new(),
            max_concurrent: 16,
            ..Default::default()
        };
        AgentManager::new(cfg, dir)
    }

    async fn settle(manager: &AgentManager) {
        while manager.list().iter().any(|r| r.finished_at.is_none()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn background_results_reach_their_own_conversation_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        let manager = shell_manager(dir.path(), "echo result:$1");
        in_session("ses-a", manager.fork(AgentRequest::new("one")))
            .await
            .unwrap();
        in_session("ses-b", manager.fork(AgentRequest::new("two")))
            .await
            .unwrap();
        manager.fork(AgentRequest::new("manual")).await.unwrap();
        settle(&manager).await;

        assert!(manager.take_reports("ses-c").is_none());
        let (text, ids) = manager.take_reports("ses-a").unwrap();
        assert!(
            text.contains("result:one") && !text.contains("result:two"),
            "{text}"
        );
        assert!(!text.contains("result:manual"), "{text}");
        assert!(manager.take_reports("ses-a").is_none(), "only once");
        // The message failed: the result is offered again, but not forever.
        for _ in 0..2 {
            manager.restore_reports(&ids);
            assert!(manager.take_reports("ses-a").is_some());
        }
        manager.restore_reports(&ids);
        assert!(manager.take_reports("ses-a").is_none());

        let (done, active) = in_session("ses-b", async { manager.take_completions() }).await;
        assert_eq!(active, 0);
        let prompts: Vec<_> = done.iter().map(|r| r.prompt.as_str()).collect();
        assert!(
            prompts.contains(&"two") && !prompts.contains(&"one"),
            "{prompts:?}"
        );
        assert!(
            manager.take_reports("ses-b").is_none(),
            "already waited for"
        );
    }

    #[tokio::test]
    async fn many_results_are_spread_over_messages_without_loss() {
        let dir = tempfile::tempdir().unwrap();
        let manager = shell_manager(dir.path(), "echo result:$1");
        for i in 0..8 {
            let request = AgentRequest::new(format!("r{i}"));
            in_session("ses-a", manager.fork(request)).await.unwrap();
        }
        settle(&manager).await;
        let mut seen = String::new();
        while let Some((text, _)) = manager.take_reports("ses-a") {
            assert!(text.chars().count() < REPORTS_CHARS + 1_000);
            seen.push_str(&text);
        }
        for i in 0..8 {
            assert_eq!(seen.matches(&format!("result:r{i}\n")).count(), 1, "{seen}");
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn shutdown_kills_grandchildren() {
        let dir = tempfile::tempdir().unwrap();
        let manager = shell_manager(dir.path(), "sleep 300 &\necho $! > child.pid\nwait");
        manager.fork(AgentRequest::new("x")).await.unwrap();
        let file = dir.path().join("child.pid");
        let pid = loop {
            match std::fs::read_to_string(&file) {
                Ok(text) if !text.trim().is_empty() => break text.trim().to_string(),
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        };
        manager.kill_all();
        for _ in 0..200 {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            if stat.is_empty() || stat.contains(") Z ") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("grandchild {pid} survived shutdown");
    }
}
