//! Persistent scheduled tasks: run a registered MCP tool or a forked agent on
//! a fixed interval or daily at a UTC time.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Duration as ChronoDuration, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::agent_orchestration::{AgentManager, AgentRequest};
use crate::mcp::protocol::CallToolResult;
use crate::rrule::RRule;
use crate::tools::{
    object_schema, opt_bool, opt_json, opt_str, opt_u64, req_str, truncate_chars, ToolRegistry,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    /// Run every `secs` seconds.
    Every { secs: u64 },
    /// Run daily at `HH:MM` UTC.
    Daily { at: String },
    /// RFC 5545 recurrence (`DTSTART` line + `RRULE` line), Harness-compatible.
    Rrule { expr: String },
}

fn parse_hhmm(at: &str) -> Result<NaiveTime> {
    NaiveTime::parse_from_str(at.trim(), "%H:%M")
        .map_err(|_| anyhow!("daily_at must be 24-hour `HH:MM`, got `{at}`"))
}

impl Schedule {
    pub fn validate(&self) -> Result<()> {
        match self {
            Schedule::Every { secs } => {
                if *secs == 0 {
                    bail!("every_secs must be at least 1");
                }
                if *secs > 31_536_000 {
                    bail!("every_secs must be at most 31536000 (one year)");
                }
                Ok(())
            }
            Schedule::Daily { at } => {
                parse_hhmm(at)?;
                Ok(())
            }
            Schedule::Rrule { expr } => {
                RRule::parse(expr)?;
                Ok(())
            }
        }
    }

    /// Next fire time strictly after `from`, or `None` when an RRULE is
    /// exhausted (`COUNT`/`UNTIL`).
    pub fn next_after_checked(&self, from: DateTime<Utc>) -> Result<Option<DateTime<Utc>>> {
        match self {
            Schedule::Every { secs } => {
                if *secs == 0 || *secs > 31_536_000 {
                    bail!("every_secs must be between 1 and 31536000");
                }
                let delta = ChronoDuration::seconds(*secs as i64);
                let next = from
                    .checked_add_signed(delta)
                    .ok_or_else(|| anyhow!("schedule next run time is out of range"))?;
                Ok(Some(next))
            }
            Schedule::Daily { at } => {
                let time =
                    parse_hhmm(at).unwrap_or_else(|_| NaiveTime::from_hms_opt(0, 0, 0).unwrap());
                let mut candidate = from.date_naive().and_time(time).and_utc();
                if candidate <= from {
                    candidate += ChronoDuration::days(1);
                }
                Ok(Some(candidate))
            }
            Schedule::Rrule { expr } => RRule::parse(expr)?.next_after(from),
        }
    }

    /// Next fire time strictly after `from` (legacy infallible helper).
    pub fn next_after(&self, from: DateTime<Utc>) -> DateTime<Utc> {
        match self.next_after_checked(from) {
            Ok(Some(t)) => t,
            _ => from + ChronoDuration::days(36_500),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Schedule::Every { secs } => format!("every {secs}s"),
            Schedule::Daily { at } => format!("daily at {at} UTC"),
            Schedule::Rrule { expr } => format!("rrule: {}", expr.replace('\n', " / ")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskAction {
    Tool {
        tool: String,
        arguments: Value,
    },
    Agent {
        prompt: String,
        agent: Option<String>,
        model: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: String,
    pub name: String,
    pub schedule: Schedule,
    pub action: TaskAction,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub last_run: Option<DateTime<Utc>>,
    pub next_run: Option<DateTime<Utc>>,
    pub last_ok: Option<bool>,
    pub last_output: Option<String>,
    pub run_count: u64,
    /// delivery target: `this_session`, `new_once` or `new`.
    #[serde(default)]
    pub target: Option<String>,
    /// Session that created the task (or the reusable `new_once` session).
    #[serde(default)]
    pub session_id: Option<String>,
    /// Timestamp of the latest mutation (CAS precondition for schedule_edit).
    #[serde(default)]
    pub updated_at: Option<DateTime<Utc>>,
}

impl ScheduledTask {
    pub fn updated_at_ts(&self) -> DateTime<Utc> {
        self.updated_at.unwrap_or(self.created_at)
    }

    pub fn title(&self) -> &str {
        &self.name
    }

    pub fn prompt_text(&self) -> Option<&str> {
        match &self.action {
            TaskAction::Agent { prompt, .. } => Some(prompt),
            TaskAction::Tool { .. } => None,
        }
    }

    /// Harness-compatible view with title/prompt/rrule/target/scheduledAt fields.
    pub fn to_view(&self) -> Value {
        let mut view = json!({
            "id": self.id,
            "title": self.name,
            "name": self.name,
            "active": self.enabled,
            "enabled": self.enabled,
            "prompt": self.prompt_text(),
            "target": self.target.clone().unwrap_or_else(|| "this_session".into()),
            "rrule": match &self.schedule {
                Schedule::Rrule { expr } => Some(expr.clone()),
                _ => None,
            },
            "schedule": self.schedule,
            "schedule_kind": self.schedule.describe(),
            "action": self.action,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at_ts(),
            "lastRun": self.last_run,
            "nextRun": self.next_run,
            "scheduledAt": self.next_run,
            "lastOk": self.last_ok,
            "lastOutput": self.last_output,
            "runCount": self.run_count,
        });
        let local = match (&self.schedule, self.next_run) {
            (Schedule::Rrule { expr }, Some(next)) => {
                RRule::parse(expr).ok().map(|r| r.local_string(next))
            }
            (_, Some(next)) => Some(next.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
            _ => None,
        };
        if let Some(obj) = view.as_object_mut() {
            obj.insert("scheduledAtLocal".into(), json!(local));
        }
        view
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    tasks: Vec<ScheduledTask>,
}

pub struct Scheduler {
    store_path: PathBuf,
    tasks: Mutex<Vec<ScheduledTask>>,
    registry: Arc<ToolRegistry>,
    agents: Arc<AgentManager>,
    sessions: Mutex<Option<Arc<crate::sessions::SessionStore>>>,
    workspace_root: Mutex<Option<PathBuf>>,
    running: Mutex<std::collections::HashSet<String>>,
    started: AtomicBool,
}

impl Scheduler {
    pub fn open(
        store_path: impl Into<PathBuf>,
        registry: Arc<ToolRegistry>,
        agents: Arc<AgentManager>,
    ) -> Result<Arc<Self>> {
        let store_path = store_path.into();
        let tasks = load_tasks(&store_path)?;
        Ok(Arc::new(Self {
            store_path,
            tasks: Mutex::new(tasks),
            registry,
            agents,
            sessions: Mutex::new(None),
            workspace_root: Mutex::new(None),
            running: Mutex::new(std::collections::HashSet::new()),
            started: AtomicBool::new(false),
        }))
    }

    pub fn set_sessions(
        &self,
        sessions: Arc<crate::sessions::SessionStore>,
        workspace_root: PathBuf,
    ) {
        *self.sessions.lock().expect("scheduler sessions poisoned") = Some(sessions);
        *self
            .workspace_root
            .lock()
            .expect("scheduler workspace poisoned") = Some(workspace_root);
    }

    pub fn store_path(&self) -> &Path {
        &self.store_path
    }

    fn save(&self) -> Result<()> {
        let tasks = self.tasks.lock().expect("scheduler tasks poisoned").clone();
        save_tasks(&self.store_path, &tasks)
    }

    fn reload(&self) -> Result<()> {
        let tasks = load_tasks(&self.store_path)?;
        *self.tasks.lock().expect("scheduler tasks poisoned") = tasks;
        Ok(())
    }

    pub fn list(&self) -> Vec<ScheduledTask> {
        let _ = self.reload();
        self.tasks.lock().expect("scheduler tasks poisoned").clone()
    }

    pub fn get(&self, id: &str) -> Option<ScheduledTask> {
        let _ = self.reload();
        self.tasks
            .lock()
            .expect("scheduler tasks poisoned")
            .iter()
            .find(|t| t.id == id)
            .cloned()
    }

    /// Create, validate and persist a new scheduled task.
    pub fn create(&self, mut task: ScheduledTask) -> Result<ScheduledTask> {
        task.schedule.validate()?;
        if task.name.trim().is_empty() {
            bail!("task title must not be empty");
        }
        if task.name.chars().count() > 120 {
            bail!("task title must be at most 120 characters");
        }
        if let TaskAction::Tool { tool, .. } = &task.action {
            if !self.registry.contains(tool) {
                bail!("unknown tool `{tool}`; register it or schedule an agent prompt instead");
            }
        }
        if let TaskAction::Agent { prompt, .. } = &task.action {
            if prompt.trim().is_empty() {
                bail!("agent prompt must not be empty");
            }
        }
        let now = Utc::now();
        if task.id.trim().is_empty() {
            task.id = Uuid::new_v4().to_string();
        }
        task.created_at = now;
        task.updated_at = Some(now);
        task.run_count = 0;
        task.last_run = None;
        task.last_ok = None;
        task.last_output = None;
        if let Some(target) = &task.target {
            validate_target(target)?;
        }
        if task.session_id.is_none() && task.target.as_deref() == Some("this_session") {
            if let Some(sessions) = self
                .sessions
                .lock()
                .expect("scheduler sessions poisoned")
                .clone()
            {
                task.session_id = sessions.current_session();
            }
        }
        task.next_run = if task.enabled {
            task.schedule.next_after_checked(now)?
        } else {
            None
        };
        let _lock = crate::task_state::lock_store(&self.store_path)?;
        self.reload()?;
        {
            let mut tasks = self.tasks.lock().expect("scheduler tasks poisoned");
            if tasks.iter().any(|t| t.id == task.id) {
                bail!("scheduled task id `{}` already exists", task.id);
            }
            tasks.push(task.clone());
        }
        self.save()?;
        Ok(task)
    }

    pub fn delete(&self, id: &str) -> Result<ScheduledTask> {
        let _lock = crate::task_state::lock_store(&self.store_path)?;
        self.reload()?;
        let removed = {
            let mut tasks = self.tasks.lock().expect("scheduler tasks poisoned");
            let pos = tasks
                .iter()
                .position(|t| t.id == id)
                .ok_or_else(|| anyhow!("unknown scheduled task `{id}`"))?;
            tasks.remove(pos)
        };
        self.save()?;
        Ok(removed)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<ScheduledTask> {
        let _lock = crate::task_state::lock_store(&self.store_path)?;
        self.reload()?;
        let updated = {
            let mut tasks = self.tasks.lock().expect("scheduler tasks poisoned");
            let task = tasks
                .iter_mut()
                .find(|t| t.id == id)
                .ok_or_else(|| anyhow!("unknown scheduled task `{id}`"))?;
            let now = next_stamp(task.updated_at_ts());
            let next = if enabled {
                task.schedule.next_after_checked(now)?
            } else {
                None
            };
            if enabled && next.is_none() {
                bail!("task `{id}` has no future occurrence");
            }
            task.enabled = enabled;
            task.next_run = next;
            task.updated_at = Some(now);
            task.clone()
        };
        self.save()?;
        Ok(updated)
    }

    /// Fire a task immediately (in the background) and return the task snapshot.
    pub fn run_now(self: &Arc<Self>, id: &str) -> Result<ScheduledTask> {
        let task = self
            .get(id)
            .ok_or_else(|| anyhow!("unknown scheduled task `{id}`"))?;
        if !self
            .running
            .lock()
            .expect("scheduler running poisoned")
            .insert(id.to_string())
        {
            bail!("scheduled task `{id}` is already running");
        }
        let this = self.clone();
        let id_owned = id.to_string();
        tokio::spawn(async move { this.execute(&id_owned).await });
        Ok(task)
    }

    async fn deliver_prompt(
        &self,
        task: &ScheduledTask,
        prompt: &str,
    ) -> Result<(String, Option<String>)> {
        let sessions = self
            .sessions
            .lock()
            .expect("scheduler sessions poisoned")
            .clone()
            .ok_or_else(|| anyhow!("session delivery is unavailable: no session store attached"))?;
        let target = task.target.as_deref().unwrap_or("this_session");
        let workspace = self
            .workspace_root
            .lock()
            .expect("scheduler workspace poisoned")
            .clone()
            .or_else(|| {
                task.session_id
                    .as_deref()
                    .and_then(|id| sessions.get(id).ok())
                    .map(|r| PathBuf::from(r.workspace_root))
            })
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let mut new_session_id = None;
        let session_id = match target {
            "this_session" => task
                .session_id
                .clone()
                .or_else(|| sessions.current_session())
                .ok_or_else(|| anyhow!("this_session target requires an existing session"))?,
            "new_once" => match task
                .session_id
                .as_deref()
                .filter(|id| sessions.get(id).is_ok())
            {
                Some(id) => id.to_string(),
                None => {
                    let record = sessions.create_session(&workspace, Some(&task.name))?;
                    new_session_id = Some(record.id.clone());
                    record.id
                }
            },
            "new" => {
                let record = sessions.create_session(&workspace, Some(&task.name))?;
                record.id
            }
            other => bail!("unsupported delivery target `{other}`"),
        };
        let result = sessions.send_message(&session_id, prompt)?;
        Ok((
            format!("queued for session {session_id}: {result}"),
            new_session_id,
        ))
    }

    async fn execute(&self, id: &str) {
        let Some(task) = self.get(id) else {
            self.running
                .lock()
                .expect("scheduler running poisoned")
                .remove(id);
            return;
        };
        let started = Utc::now();
        let mut new_session_id: Option<String> = None;
        let (ok, output) = match &task.action {
            TaskAction::Tool { tool, arguments } => {
                match self.registry.call(tool, arguments.clone()).await {
                    Ok(r) => (!r.is_error, r.joined_text()),
                    Err(e) => (false, format!("{e:#}")),
                }
            }
            TaskAction::Agent {
                prompt,
                agent,
                model,
            } => {
                if matches!(
                    task.target.as_deref(),
                    Some("this_session") | Some("new_once") | Some("new")
                ) {
                    match self.deliver_prompt(&task, prompt).await {
                        Ok((msg, sid)) => {
                            new_session_id = sid;
                            (true, msg)
                        }
                        Err(e) => (false, format!("delivery failed: {e:#}")),
                    }
                } else {
                    let mut req = AgentRequest::new(prompt.clone());
                    req.agent = agent.clone();
                    req.model = model.clone();
                    match self.agents.fork(req).await {
                        Ok(info) => {
                            let timeout =
                                Duration::from_secs(self.agents.config().timeout_secs.max(1) + 5);
                            match self.agents.wait(&info.id, timeout).await {
                                Ok(done) => {
                                    let raw = self.agents.output(&done.id).unwrap_or_default();
                                    (
                                        done.state
                                            == crate::agent_orchestration::AgentState::Completed,
                                        format!(
                                            "agent {:?}: {}",
                                            done.state,
                                            crate::agent_orchestration::summarize_agent_output(
                                                &raw
                                            )
                                        ),
                                    )
                                }
                                Err(e) => (false, format!("waiting for agent failed: {e:#}")),
                            }
                        }
                        Err(e) => (false, format!("failed to fork agent: {e:#}")),
                    }
                }
            }
        };
        let output = truncate_chars(&output, 2_000);
        {
            let _lock = crate::task_state::lock_store(&self.store_path);
            let _ = self.reload();
            {
                let mut tasks = self.tasks.lock().expect("scheduler tasks poisoned");
                if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
                    t.last_run = Some(started);
                    t.last_ok = Some(ok);
                    t.last_output = Some(output);
                    t.run_count += 1;
                    if let Some(sid) = new_session_id {
                        t.session_id = Some(sid);
                    }
                    t.updated_at = Some(next_stamp(t.updated_at_ts()));
                }
            }
            if let Err(e) = self.save() {
                tracing::error!(error = %format!("{e:#}"), "failed to persist scheduler state");
            }
        }
        self.running
            .lock()
            .expect("scheduler running poisoned")
            .remove(id);
        tracing::info!(task = %task.name, ok, "scheduled task executed");
    }

    /// Fire all due tasks. Returns how many were triggered.
    pub async fn tick(self: &Arc<Self>) -> usize {
        let now = Utc::now();
        let due: Vec<String> = {
            let _lock = match crate::task_state::lock_store(&self.store_path) {
                Ok(lock) => lock,
                Err(err) => {
                    tracing::warn!(error = %format!("{err:#}"), "scheduler lock failed");
                    return 0;
                }
            };
            if let Err(err) = self.reload() {
                tracing::warn!(error = %format!("{err:#}"), "scheduler reload failed");
                return 0;
            }
            let mut due = Vec::new();
            {
                let mut tasks = self.tasks.lock().expect("scheduler tasks poisoned");
                let mut running = self.running.lock().expect("scheduler running poisoned");
                for t in tasks.iter_mut() {
                    if !t.enabled {
                        continue;
                    }
                    let Some(next) = t.next_run else { continue };
                    if next <= now {
                        // Advance before running so a second app copy sees the
                        // occurrence already claimed under the file lock.
                        t.next_run = t.schedule.next_after_checked(now).ok().flatten();
                        if running.insert(t.id.clone()) {
                            due.push(t.id.clone());
                        } else {
                            t.last_output = Some("skipped: previous run still active".into());
                            t.updated_at = Some(next_stamp(t.updated_at_ts()));
                            tracing::warn!(task = %t.name, "scheduled task skipped: previous run still active");
                        }
                    }
                }
            }
            if !due.is_empty() {
                if let Err(e) = self.save() {
                    tracing::error!(error = %format!("{e:#}"), "failed to persist scheduler state");
                }
            }
            due
        };
        for id in &due {
            let this = self.clone();
            let id = id.clone();
            tokio::spawn(async move { this.execute(&id).await });
        }
        due.len()
    }

    /// Start the background loop (idempotent). Returns a handle to abort it on shutdown.
    pub fn start(self: &Arc<Self>) -> Option<tokio::task::JoinHandle<()>> {
        if self.started.swap(true, Ordering::SeqCst) {
            return None;
        }
        // The timer must not keep the scheduler (and the entire registry)
        // alive after the last runtime owner is gone.
        let scheduler = Arc::downgrade(self);
        Some(tokio::spawn(async move {
            const MAX_IDLE: Duration = Duration::from_secs(1);
            loop {
                let Some(this) = scheduler.upgrade() else {
                    break;
                };
                this.tick().await;
                let wait = this.idle_wait(MAX_IDLE);
                drop(this);
                tokio::time::sleep(wait).await;
            }
        }))
    }

    fn idle_wait(&self, max_idle: Duration) -> Duration {
        let now = Utc::now();
        self.tasks
            .lock()
            .expect("scheduler tasks poisoned")
            .iter()
            .filter(|t| t.enabled)
            .filter_map(|t| t.next_run)
            .min()
            .map_or(max_idle, |next| (next - now).to_std().unwrap_or_default())
            .clamp(Duration::from_millis(10), max_idle)
    }
}

pub fn validate_target(target: &str) -> Result<()> {
    match target.trim() {
        "this_session" | "new_once" | "new" => Ok(()),
        other => bail!("target must be this_session, new_once or new (got `{other}`)"),
    }
}

impl Scheduler {
    /// View one task in the Harness-compatible shape.
    pub fn view(&self, id: &str) -> Result<Value> {
        let task = self
            .get(id)
            .ok_or_else(|| anyhow!("unknown scheduled task `{id}`"))?;
        Ok(task.to_view())
    }

    /// Update/pause/resume one task with optimistic-concurrency checking.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        id: &str,
        expected_updated_at: Option<&str>,
        title: Option<&str>,
        prompt: Option<&str>,
        rrule: Option<&str>,
        target: Option<&str>,
        active: Option<bool>,
    ) -> Result<ScheduledTask> {
        if title.is_none()
            && prompt.is_none()
            && rrule.is_none()
            && target.is_none()
            && active.is_none()
        {
            bail!("action update requires at least one of title, prompt, rrule, target or active");
        }
        let expected = match expected_updated_at.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                let parsed = DateTime::parse_from_rfc3339(raw)
                    .map_err(|_| anyhow!("invalid expectedUpdatedAt `{raw}` (expected RFC 3339)"))?
                    .with_timezone(&Utc);
                Some(parsed)
            }
            None => None,
        };
        let _lock = crate::task_state::lock_store(&self.store_path)?;
        self.reload()?;
        let mut tasks = self.tasks.lock().expect("scheduler tasks poisoned");
        let task = tasks
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| anyhow!("unknown scheduled task `{id}`"))?;
        if let Some(expected) = expected {
            let current = task.updated_at_ts();
            if current.timestamp_millis() != expected.timestamp_millis() {
                bail!(
                    "schedule_conflict: task `{id}` changed since expectedUpdatedAt {expected}; latest updatedAt is {current}"
                );
            }
        }
        let now = next_stamp(task.updated_at_ts());
        let mut changed_schedule = false;
        // (lock/reload are held by the caller before this block)
        if let Some(t) = title {
            let t = t.trim();
            if t.is_empty() {
                bail!("task title must not be empty");
            }
            if t.chars().count() > 120 {
                bail!("task title must be at most 120 characters");
            }
            task.name = t.to_string();
        }
        if let Some(prompt) = prompt {
            if prompt.trim().is_empty() {
                bail!("task prompt must not be empty");
            }
            let (agent, model) = match &task.action {
                TaskAction::Agent { agent, model, .. } => (agent.clone(), model.clone()),
                TaskAction::Tool { .. } => (None, None),
            };
            task.action = TaskAction::Agent {
                prompt: prompt.to_string(),
                agent,
                model,
            };
        }
        if let Some(expr) = rrule {
            let rule = RRule::parse(expr)?;
            let _ = rule;
            task.schedule = Schedule::Rrule {
                expr: expr.to_string(),
            };
            changed_schedule = true;
        }
        if let Some(target) = target {
            validate_target(target)?;
            task.target = Some(target.trim().to_string());
        }
        match active {
            Some(false) => {
                task.enabled = false;
                task.next_run = None;
            }
            Some(true) => {
                let next = task.schedule.next_after_checked(now)?;
                match next {
                    Some(next) => {
                        task.enabled = true;
                        task.next_run = Some(next);
                    }
                    None => bail!("cannot resume task `{id}`: its recurrence has no future occurrence; provide a new rrule"),
                }
            }
            None => {
                if task.enabled && changed_schedule {
                    match task.schedule.next_after_checked(now)? {
                        Some(next) => task.next_run = Some(next),
                        None => bail!(
                            "updated recurrence for task `{id}` has no future occurrence; provide a new rrule or set active=false"
                        ),
                    }
                } else if !task.enabled {
                    task.next_run = None;
                }
            }
        }
        task.updated_at = Some(now);
        let updated = task.clone();
        drop(tasks);
        self.save()?;
        Ok(updated)
    }
}

/// Current UTC time, bumped by 1ms if it does not strictly advance past the
/// previous `updated_at` (so CAS checks always observe a change).
fn next_stamp(previous: DateTime<Utc>) -> DateTime<Utc> {
    let now = Utc::now();
    if now.timestamp_millis() <= previous.timestamp_millis() {
        previous + ChronoDuration::milliseconds(1)
    } else {
        now
    }
}

fn load_tasks(path: &Path) -> Result<Vec<ScheduledTask>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut store: StoreFile =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    for task in &mut store.tasks {
        if task.schedule.validate().is_err() {
            task.enabled = false;
            task.next_run = None;
            task.last_ok = Some(false);
            task.last_output = Some("invalid schedule disabled on load".into());
        }
    }
    Ok(store.tasks)
}

fn save_tasks(path: &Path, tasks: &[ScheduledTask]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let body = serde_json::to_string_pretty(&StoreFile {
        tasks: tasks.to_vec(),
    })?;
    crate::task_state::write_text_atomic(path, &body)
}

/// Register `schedule_create`, `schedule_list`, `schedule_delete`, `schedule_toggle`, `schedule_run_now`.
pub fn register_tools(registry: &Arc<ToolRegistry>, scheduler: &Arc<Scheduler>) {
    {
        let weak: Weak<Scheduler> = Arc::downgrade(scheduler);
        registry.register_fn(
            "schedule_create",
            "Create a scheduled task. Harness schedule format: `title` (at most 120 chars), `prompt` delivered at each occurrence, `rrule` (one DTSTART line + newline + one RRULE line, e.g. \"DTSTART;TZID=Asia/Singapore:20260901T080000\\nRRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1\") and `target` (`this_session`, `new_once` or `new`). Legacy interval tasks are also accepted via `every_secs` or `daily_at` (\"HH:MM\" UTC) with a `tool` call (`tool` + optional `arguments`) or `prompt` agent action. The result includes the task id, updatedAt and the next occurrence as scheduledAt (UTC) and scheduledAtLocal. Tasks run while the harness process is running.",
            object_schema(
                json!({
                    "title": {"type": "string", "description": "Task name of at most 120 characters: action plus object."},
                    "name": {"type": "string", "description": "Legacy alias for title."},
                    "prompt": {"type": "string", "description": "Instruction delivered at each occurrence (agent prompt)."},
                    "rrule": {"type": "string", "description": "RFC 5545 subset: one DTSTART line, a newline, and one RRULE line. DTSTART ends in Z or carries TZID=<IANA zone>. No SECONDLY; COUNT at most 1000; UNTIL is UTC ending in Z."},
                    "target": {"type": "string", "enum": ["this_session", "new_once", "new"], "description": "Delivery target. this_session delivers to this session; new_once delivers to the same new session every time; new opens a different new session per delivery."},
                    "every_secs": {"type": "integer", "minimum": 1, "description": "Legacy: run every N seconds"},
                    "daily_at": {"type": "string", "description": "Legacy: run daily at HH:MM UTC"},
                    "tool": {"type": "string", "description": "Legacy: tool to call instead of an agent prompt"},
                    "arguments": {"type": "object", "description": "Legacy: tool arguments"},
                    "agent": {"type": "string", "description": "Agent name for prompt actions"},
                    "model": {"type": "string", "description": "Model for prompt actions"},
                    "enabled": {"type": "boolean", "description": "Default true"},
                    "active": {"type": "boolean", "description": "Alias for enabled"}
                }),
                &[],
            ),
            move |args| {
                let weak = weak.clone();
                async move {
                    let scheduler = weak.upgrade().ok_or_else(|| anyhow!("scheduler unavailable"))?;
                    let every = opt_u64(&args, "every_secs")?;
                    let daily = opt_str(&args, "daily_at").map(str::to_string);
                    let rrule = opt_str(&args, "rrule").map(str::to_string);
                    let schedule = if let Some(expr) = rrule {
                        if every.is_some() || daily.is_some() {
                            bail!("provide either `rrule` or legacy `every_secs`/`daily_at`, not both");
                        }
                        Schedule::Rrule { expr }
                    } else {
                        match (every, daily) {
                            (Some(secs), None) => Schedule::Every { secs },
                            (None, Some(at)) => Schedule::Daily { at },
                            (Some(_), Some(_)) => bail!("provide either `every_secs` or `daily_at`, not both"),
                            (None, None) => bail!("provide `rrule` (DTSTART + RRULE) or legacy `every_secs`/`daily_at`"),
                        }
                    };
                    let title = opt_str(&args, "title")
                        .or_else(|| opt_str(&args, "name"))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| anyhow!("missing required string argument `title`"))?
                        .to_string();
                    let tool = opt_str(&args, "tool");
                    let prompt = opt_str(&args, "prompt");
                    let action = match (tool, prompt) {
                        (Some(tool), None) => TaskAction::Tool {
                            tool: tool.to_string(),
                            arguments: opt_json(&args, "arguments")?,
                        },
                        (None, Some(prompt)) => {
                            if prompt.trim().is_empty() {
                                bail!("`prompt` must not be blank");
                            }
                            TaskAction::Agent {
                                prompt: prompt.to_string(),
                                agent: opt_str(&args, "agent").map(str::to_string),
                                model: opt_str(&args, "model").map(str::to_string),
                            }
                        }
                        (Some(_), Some(_)) => bail!("provide either `tool` or `prompt`, not both"),
                        (None, None) => bail!("provide `prompt` (or legacy `tool`) for the task action"),
                    };
                    let target = match opt_str(&args, "target") {
                        Some(t) => {
                            validate_target(t)?;
                            Some(t.to_string())
                        }
                        None => None,
                    };
                    let enabled = match opt_bool(&args, "enabled")? {
                        Some(v) => Some(v),
                        None => opt_bool(&args, "active")?,
                    }
                    .unwrap_or(true);
                    let task = ScheduledTask {
                        id: String::new(),
                        name: title,
                        schedule,
                        action,
                        enabled,
                        created_at: Utc::now(),
                        updated_at: None,
                        last_run: None,
                        next_run: None,
                        last_ok: None,
                        last_output: None,
                        run_count: 0,
                        target,
                        session_id: None,
                    };
                    let created = scheduler.create(task)?;
                    let view = created.to_view();
                    Ok(CallToolResult::json(&json!({
                        "task": created,
                        "view": view,
                        "id": view["id"],
                        "title": view["title"],
                        "scheduledAt": view["scheduledAt"],
                        "scheduledAtLocal": view["scheduledAtLocal"],
                        "updatedAt": view["updatedAt"],
                        "rrule": view["rrule"],
                        "target": view["target"],
                        "prompt": view["prompt"],
                        "active": view["active"],
                        "note": "The task fires while the harness MCP server process is running."
                    })))
                }
            },
        );
    }

    {
        let weak = Arc::downgrade(scheduler);
        registry.register_fn(
            "schedule_list",
            "List all persistent scheduled tasks with their next/last run and last result.",
            object_schema(json!({}), &[]),
            move |_args| {
                let weak = weak.clone();
                async move {
                    let scheduler = weak
                        .upgrade()
                        .ok_or_else(|| anyhow!("scheduler unavailable"))?;
                    Ok(CallToolResult::json(&scheduler.list()))
                }
            },
        );
    }

    {
        let weak = Arc::downgrade(scheduler);
        registry.register_fn(
            "schedule_delete",
            "Delete a scheduled task by id.",
            object_schema(json!({"id": {"type": "string"}}), &["id"]),
            move |args| {
                let weak = weak.clone();
                async move {
                    let scheduler = weak
                        .upgrade()
                        .ok_or_else(|| anyhow!("scheduler unavailable"))?;
                    let removed = scheduler.delete(req_str(&args, "id")?)?;
                    Ok(CallToolResult::json(
                        &json!({"deleted": removed.id, "name": removed.name}),
                    ))
                }
            },
        );
    }

    {
        let weak = Arc::downgrade(scheduler);
        registry.register_fn(
            "schedule_toggle",
            "Enable or disable a scheduled task.",
            object_schema(
                json!({"id": {"type": "string"}, "enabled": {"type": "boolean"}}),
                &["id", "enabled"],
            ),
            move |args| {
                let weak = weak.clone();
                async move {
                    let scheduler = weak
                        .upgrade()
                        .ok_or_else(|| anyhow!("scheduler unavailable"))?;
                    let enabled =
                        opt_bool(&args, "enabled")?.ok_or_else(|| anyhow!("missing `enabled`"))?;
                    let task = scheduler.set_enabled(req_str(&args, "id")?, enabled)?;
                    Ok(CallToolResult::json(&task))
                }
            },
        );
    }

    let weak = Arc::downgrade(scheduler);
    registry.register_fn(
        "schedule_run_now",
        "Trigger a scheduled task immediately in the background and return its snapshot.",
        object_schema(json!({"id": {"type": "string"}}), &["id"]),
        move |args| {
            let weak = weak.clone();
            async move {
                let scheduler = weak
                    .upgrade()
                    .ok_or_else(|| anyhow!("scheduler unavailable"))?;
                let task = scheduler.run_now(req_str(&args, "id")?)?;
                Ok(CallToolResult::json(
                    &json!({"triggered": task.id, "name": task.name}),
                ))
            }
        },
    );

    {
        let weak = Arc::downgrade(scheduler);
        registry.register_fn(
            "schedule_edit",
            "Update, pause, resume, or delete one scheduled task by id. Deleting does not retract queued messages. `action` is `update` (applies provided fields, at least one of title, prompt, rrule, target, active) or `delete`. Pass expectedUpdatedAt from the latest result to get a schedule_conflict error instead of overwriting concurrent edits. Setting active=true resumes only if the rule has a future occurrence.",
            object_schema(
                json!({
                    "id": {"type": "string", "description": "Task id."},
                    "action": {"type": "string", "enum": ["update", "delete"], "description": "update applies the provided fields, at least one; delete removes the task."},
                    "title": {"type": "string", "description": "New task name (at most 120 characters)."},
                    "prompt": {"type": "string", "description": "New instruction delivered at each occurrence."},
                    "rrule": {"type": "string", "description": "New recurrence in the schedule_create rrule format."},
                    "target": {"type": "string", "enum": ["this_session", "new_once", "new"], "description": "Replacement delivery target."},
                    "active": {"type": "boolean", "description": "false pauses the task; true resumes it when the timing has a future occurrence."},
                    "expectedUpdatedAt": {"type": "string", "description": "updatedAt from the latest result for this task; if it changed, the result is schedule_conflict and nothing changes."}
                }),
                &["id", "action"],
            ),
            move |args| {
                let weak = weak.clone();
                async move {
                    let scheduler = weak.upgrade().ok_or_else(|| anyhow!("scheduler unavailable"))?;
                    let id = req_str(&args, "id")?;
                    let action = req_str(&args, "action")?;
                    match action {
                        "delete" => {
                            let removed = scheduler.delete(id)?;
                            Ok(CallToolResult::json(&json!({
                                "deleted": removed.id,
                                "id": removed.id,
                                "title": removed.name,
                            })))
                        }
                        "update" => {
                            let updated = scheduler.update(
                                id,
                                opt_str(&args, "expectedUpdatedAt"),
                                opt_str(&args, "title"),
                                opt_str(&args, "prompt"),
                                opt_str(&args, "rrule"),
                                opt_str(&args, "target"),
                                opt_bool(&args, "active")?,
                            )?;
                            let view = updated.to_view();
                            Ok(CallToolResult::json(&json!({
                                "task": updated,
                                "view": view,
                                "id": view["id"],
                                "title": view["title"],
                                "scheduledAt": view["scheduledAt"],
                                "scheduledAtLocal": view["scheduledAtLocal"],
                                "updatedAt": view["updatedAt"],
                                "active": view["active"],
                            })))
                        }
                        other => bail!("unknown schedule_edit action `{other}` (use update or delete)"),
                    }
                }
            },
        );
    }

    {
        let weak = Arc::downgrade(scheduler);
        registry.register_fn(
            "schedule_view",
            "View one scheduled task by id, including its rrule, prompt, target, active state, updatedAt and next scheduledAt.",
            object_schema(
                json!({"id": {"type": "string", "description": "Task id."}}),
                &["id"],
            ),
            move |args| {
                let weak = weak.clone();
                async move {
                    let scheduler = weak.upgrade().ok_or_else(|| anyhow!("scheduler unavailable"))?;
                    let view = scheduler.view(req_str(&args, "id")?)?;
                    Ok(CallToolResult::json(&view))
                }
            },
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::fs::{self as fs_tools, Workspace};

    #[test]
    fn daily_schedule_picks_next_occurrence() {
        let sched = Schedule::Daily { at: "09:30".into() };
        let from = chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 1, 10, 8, 0, 0).unwrap();
        let next = sched.next_after(from);
        assert_eq!(
            next,
            chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 1, 10, 9, 30, 0).unwrap()
        );
        let later = sched.next_after(next);
        assert_eq!(
            later,
            chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 1, 11, 9, 30, 0).unwrap()
        );
        assert!(Schedule::Daily { at: "25:00".into() }.validate().is_err());
        assert!(Schedule::Every { secs: 0 }.validate().is_err());
    }

    #[tokio::test]
    async fn scheduler_runs_tool_task_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path().join("ws")).unwrap());
        let registry = Arc::new(ToolRegistry::new());
        fs_tools::register(&registry, ws.clone());
        let agents = AgentManager::new(Default::default(), ws.root());
        let store = dir.path().join("state").join("schedules.json");
        let scheduler = Scheduler::open(&store, registry.clone(), agents).unwrap();
        register_tools(&registry, &scheduler);

        // Create through the tool so schema/validation wiring is covered too.
        let created = registry
            .call(
                "schedule_create",
                json!({
                    "name": "tick-file",
                    "every_secs": 1,
                    "tool": "write_file",
                    "arguments": {"path": "tick.txt", "content": "tick"}
                }),
            )
            .await
            .unwrap();
        assert!(!created.is_error, "{}", created.joined_text());
        let created_v: Value = serde_json::from_str(&created.joined_text()).unwrap();
        let id = created_v["task"]["id"].as_str().unwrap().to_string();

        let handle = scheduler.start().unwrap();
        tokio::time::sleep(Duration::from_millis(2600)).await;

        let list = registry.call("schedule_list", json!({})).await.unwrap();
        let tasks: Vec<ScheduledTask> = serde_json::from_str(&list.joined_text()).unwrap();
        let task = tasks.iter().find(|t| t.id == id).unwrap();
        assert!(task.run_count >= 2, "run_count={}", task.run_count);
        assert_eq!(task.last_ok, Some(true));
        assert!(ws.root().join("tick.txt").exists());
        assert!(task.next_run.is_some());

        // Persisted state can be re-opened by a fresh scheduler instance.
        let reopened = Scheduler::open(
            &store,
            registry.clone(),
            AgentManager::new(Default::default(), ws.root()),
        )
        .unwrap();
        assert_eq!(reopened.list().len(), 1);

        let deleted = registry
            .call("schedule_delete", json!({"id": id}))
            .await
            .unwrap();
        assert!(!deleted.is_error, "{}", deleted.joined_text());
        assert!(reopened_exists(&store, 0));
        handle.abort();
    }

    fn reopened_exists(path: &Path, expected: usize) -> bool {
        load_tasks(path)
            .map(|t| t.len() == expected)
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn rrule_schedule_create_edit_view_and_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        let registry = Arc::new(ToolRegistry::new());
        let agents = AgentManager::new(Default::default(), ws.root());
        let scheduler =
            Scheduler::open(dir.path().join("s.json"), registry.clone(), agents).unwrap();
        register_tools(&registry, &scheduler);

        let created = registry
            .call(
                "schedule_create",
                json!({
                    "title": "Last weekday update",
                    "prompt": "Run the monthly check",
                    "rrule": "DTSTART;TZID=Asia/Singapore:20260901T080000\nRRULE:FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
                    "target": "this_session"
                }),
            )
            .await
            .unwrap();
        assert!(!created.is_error, "{}", created.joined_text());
        let v: Value = serde_json::from_str(&created.joined_text()).unwrap();
        let id = v["id"].as_str().unwrap().to_string();
        assert!(v["scheduledAt"].is_string(), "{v}");
        let updated_at = v["updatedAt"].as_str().unwrap().to_string();
        assert_eq!(v["target"], "this_session");
        assert!(
            v["scheduledAtLocal"].as_str().unwrap().ends_with("+08:00"),
            "{v}"
        );

        let viewed = registry
            .call("schedule_view", json!({"id": id}))
            .await
            .unwrap();
        assert!(!viewed.is_error, "{}", viewed.joined_text());
        let v: Value = serde_json::from_str(&viewed.joined_text()).unwrap();
        assert_eq!(v["title"], "Last weekday update");
        assert_eq!(v["prompt"], "Run the monthly check");
        assert!(v["rrule"].as_str().unwrap().contains("FREQ=MONTHLY"));

        // Update title with the correct expectedUpdatedAt.
        let edited = registry
            .call(
                "schedule_edit",
                json!({"id": id, "action": "update", "title": "Renamed", "expectedUpdatedAt": updated_at}),
            )
            .await
            .unwrap();
        assert!(!edited.is_error, "{}", edited.joined_text());
        let v: Value = serde_json::from_str(&edited.joined_text()).unwrap();
        assert_eq!(v["title"], "Renamed");
        let new_updated = v["updatedAt"].as_str().unwrap().to_string();

        // Stale expectedUpdatedAt conflicts.
        let conflict = registry
            .call(
                "schedule_edit",
                json!({"id": id, "action": "update", "title": "Again", "expectedUpdatedAt": updated_at}),
            )
            .await
            .unwrap();
        assert!(conflict.is_error);
        assert!(
            conflict.joined_text().contains("schedule_conflict"),
            "{}",
            conflict.joined_text()
        );

        // Pause and resume.
        let paused = registry
            .call(
                "schedule_edit",
                json!({"id": id, "action": "update", "active": false}),
            )
            .await
            .unwrap();
        assert!(!paused.is_error, "{}", paused.joined_text());
        let v: Value = serde_json::from_str(&paused.joined_text()).unwrap();
        assert_eq!(v["active"], false);
        assert!(v["scheduledAt"].is_null());
        let resumed = registry
            .call(
                "schedule_edit",
                json!({"id": id, "action": "update", "active": true}),
            )
            .await
            .unwrap();
        assert!(!resumed.is_error, "{}", resumed.joined_text());

        // One-time rule (COUNT=1) cannot resume after it has elapsed.
        let once = registry
            .call(
                "schedule_create",
                json!({
                    "title": "One time",
                    "prompt": "Ping",
                    "rrule": "DTSTART:20200101T000000Z\nRRULE:FREQ=DAILY;COUNT=1"
                }),
            )
            .await
            .unwrap();
        assert!(!once.is_error, "{}", once.joined_text());
        let v: Value = serde_json::from_str(&once.joined_text()).unwrap();
        // Past DTSTART with COUNT=1 is exhausted: no next occurrence.
        assert!(v["scheduledAt"].is_null(), "{v}");
        let once_id = v["id"].as_str().unwrap().to_string();
        let resume_once = registry
            .call(
                "schedule_edit",
                json!({"id": once_id, "action": "update", "active": true}),
            )
            .await
            .unwrap();
        assert!(resume_once.is_error);

        // Delete through schedule_edit.
        let deleted = registry
            .call("schedule_edit", json!({"id": id, "action": "delete"}))
            .await
            .unwrap();
        assert!(!deleted.is_error, "{}", deleted.joined_text());
        let missing = registry
            .call("schedule_view", json!({"id": id}))
            .await
            .unwrap();
        assert!(missing.is_error);
        let _ = new_updated;

        // Invalid inputs
        let bad = registry
            .call(
                "schedule_create",
                json!({"title": "Bad", "prompt": "x", "rrule": "RRULE:FREQ=SECONDLY"}),
            )
            .await
            .unwrap();
        assert!(bad.is_error);
        let bad_target = registry
            .call(
                "schedule_create",
                json!({"title": "Bad", "prompt": "x", "rrule": "DTSTART:20260101T000000Z\nRRULE:FREQ=DAILY;COUNT=1", "target": "nope"}),
            )
            .await
            .unwrap();
        assert!(bad_target.is_error);
        let long_title = "x".repeat(121);
        let bad_title = registry
            .call(
                "schedule_create",
                json!({"title": long_title, "prompt": "x", "rrule": "DTSTART:20260101T000000Z\nRRULE:FREQ=DAILY;COUNT=1"}),
            )
            .await
            .unwrap();
        assert!(bad_title.is_error);
    }

    #[tokio::test]
    async fn invalid_schedule_inputs_are_reported_as_tool_errors() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        let registry = Arc::new(ToolRegistry::new());
        let agents = AgentManager::new(Default::default(), ws.root());
        let scheduler =
            Scheduler::open(dir.path().join("s.json"), registry.clone(), agents).unwrap();
        register_tools(&registry, &scheduler);

        let r = registry
            .call("schedule_create", json!({"name": "x", "tool": "nope"}))
            .await
            .unwrap();
        assert!(r.is_error);
        let r = registry
            .call(
                "schedule_create",
                json!({"name": "x", "every_secs": 5, "tool": "unknown_tool"}),
            )
            .await
            .unwrap();
        assert!(r.is_error);
        assert!(r.joined_text().contains("unknown tool"));
        let r = registry
            .call(
                "schedule_create",
                json!({"name": "x", "every_secs": 1, "daily_at": "10:00", "tool": "x"}),
            )
            .await
            .unwrap();
        assert!(r.is_error);
    }
}
