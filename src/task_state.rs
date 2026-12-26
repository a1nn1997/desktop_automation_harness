//! Session task state and collaboration tools mirroring DeepSeek Harness:
//! `todo_write`, `ask_user_question`, `exit_plan_mode`, `present`,
//! `create_goal` / `get_goal` / `update_goal` and the shared team task board
//! (`team_task_create` / `team_task_get` / `team_task_list` /
//! `team_task_update`).

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::mcp::protocol::CallToolResult;
use crate::tools::fs::Workspace;
use crate::tools::{object_schema, opt_bool, opt_str, opt_u64, req_str, ToolRegistry};

pub const PLAN_MODE_ENV: &str = "HARNESS_PLAN_MODE";

pub type QuestionHandler =
    Arc<dyn Fn(Value) -> Pin<Box<dyn Future<Output = Result<Value>> + Send>> + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoItem {
    pub content: String,
    pub status: String,
}

impl TodoItem {
    pub fn validate(&self) -> Result<()> {
        if self.content.trim().is_empty() {
            bail!("todo `content` must not be empty");
        }
        if !matches!(
            self.status.as_str(),
            "pending" | "in_progress" | "completed"
        ) {
            bail!(
                "todo `status` must be pending, in_progress or completed (got `{}`)",
                self.status
            );
        }
        Ok(())
    }
}

/// Per-session planning state: todos, plan mode, presented deliverables and
/// the optional interactive question handler.
pub struct TaskState {
    workspace: Arc<Workspace>,
    data_dir: PathBuf,
    todos: Mutex<Vec<TodoItem>>,
    plan_mode: AtomicBool,
    presented: Mutex<Vec<Value>>,
    question_handler: RwLock<Option<QuestionHandler>>,
}

impl TaskState {
    pub fn new(workspace: Arc<Workspace>, data_dir: PathBuf) -> Arc<Self> {
        let plan_mode = std::env::var(PLAN_MODE_ENV)
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false);
        Arc::new(Self {
            workspace,
            data_dir,
            todos: Mutex::new(Vec::new()),
            plan_mode: AtomicBool::new(plan_mode),
            presented: Mutex::new(Vec::new()),
            question_handler: RwLock::new(None),
        })
    }

    pub fn set_question_handler(&self, handler: QuestionHandler) {
        *self
            .question_handler
            .write()
            .expect("question handler poisoned") = Some(handler);
    }

    pub fn plan_mode(&self) -> bool {
        self.plan_mode.load(Ordering::SeqCst)
    }

    pub fn set_plan_mode(&self, active: bool) {
        self.plan_mode.store(active, Ordering::SeqCst);
    }

    pub fn todos(&self) -> Vec<TodoItem> {
        self.todos.lock().expect("todos poisoned").clone()
    }

    pub fn set_todos(&self, todos: Vec<TodoItem>) -> Result<Vec<TodoItem>> {
        for item in &todos {
            item.validate()?;
        }
        let mut guard = self.todos.lock().expect("todos poisoned");
        *guard = todos;
        Ok(guard.clone())
    }

    pub fn presented(&self) -> Vec<Value> {
        self.presented.lock().expect("presented poisoned").clone()
    }
}

// ---------------------------------------------------------------------------
// Goals
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Goal {
    pub id: String,
    pub objective: String,
    /// active | paused | completed | blocked
    pub status: String,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_goal_rounds: Option<u64>,
    #[serde(default)]
    pub rounds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct GoalFile {
    #[serde(default)]
    current: Option<String>,
    #[serde(default)]
    goals: Vec<Goal>,
}

pub struct GoalStore {
    path: PathBuf,
    state: Mutex<GoalFile>,
}

impl GoalStore {
    pub fn open(path: impl Into<PathBuf>) -> Result<Arc<Self>> {
        let path = path.into();
        let state = load_json_or_default::<GoalFile>(&path)?;
        Ok(Arc::new(Self {
            path,
            state: Mutex::new(state),
        }))
    }

    fn save(&self, state: &GoalFile) -> Result<()> {
        save_json(&self.path, state)
    }

    fn reload(&self) -> Result<()> {
        let state = load_json_or_default::<GoalFile>(&self.path)?;
        *self.state.lock().expect("goal state poisoned") = state;
        Ok(())
    }

    pub fn current(&self) -> Option<Goal> {
        let _ = self.reload();
        let state = self.state.lock().expect("goal state poisoned");
        let id = state.current.as_ref()?;
        state.goals.iter().find(|g| &g.id == id).cloned()
    }

    pub fn create(&self, objective: &str, max_goal_rounds: Option<u64>) -> Result<Goal> {
        let objective = objective.trim();
        if objective.is_empty() {
            bail!("`objective` must not be empty");
        }
        if let Some(0) = max_goal_rounds {
            bail!("`max_goal_rounds` must be a positive integer");
        }
        let _lock = lock_store(&self.path)?;
        self.reload()?;
        let mut state = self.state.lock().expect("goal state poisoned");
        if let Some(id) = &state.current {
            if let Some(existing) = state.goals.iter().find(|g| &g.id == id) {
                if matches!(existing.status.as_str(), "active" | "paused" | "blocked") {
                    bail!(
                        "a goal is already active (`{}`, status {}); update it with update_goal or complete it before creating another",
                        existing.id,
                        existing.status
                    );
                }
            }
        }
        let now = Utc::now();
        let goal = Goal {
            id: format!("goal-{}", &uuid::Uuid::new_v4().to_string()[..12]),
            objective: objective.to_string(),
            status: "active".into(),
            revision: 1,
            max_goal_rounds,
            rounds: 0,
            blocked_reason: None,
            created_at: now,
            updated_at: now,
        };
        state.goals.push(goal.clone());
        state.current = Some(goal.id.clone());
        // Keep only a bounded history of old goals.
        if state.goals.len() > 50 {
            let drop_n = state.goals.len() - 50;
            state.goals.drain(..drop_n);
        }
        self.save(&state)?;
        Ok(goal)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        goal_id: &str,
        revision: u64,
        action: &str,
        objective: Option<&str>,
        max_goal_rounds: Option<u64>,
        blocked_reason: Option<&str>,
    ) -> Result<Goal> {
        let _lock = lock_store(&self.path)?;
        self.reload()?;
        let mut state = self.state.lock().expect("goal state poisoned");
        let goal = state
            .goals
            .iter_mut()
            .find(|g| g.id == goal_id)
            .ok_or_else(|| {
                anyhow!("unknown goal id `{goal_id}`; call get_goal for the current goal")
            })?;
        if goal.revision != revision {
            bail!(
                "goal revision conflict: expected revision {revision}, current revision is {}",
                goal.revision
            );
        }
        match action {
            "edit" => {
                if objective.is_none() && max_goal_rounds.is_none() {
                    bail!("edit action requires `objective` and/or `max_goal_rounds`");
                }
                if let Some(obj) = objective {
                    if obj.trim().is_empty() {
                        bail!("`objective` must not be empty");
                    }
                    goal.objective = obj.trim().to_string();
                }
                if let Some(max) = max_goal_rounds {
                    if max == 0 {
                        bail!("`max_goal_rounds` must be positive");
                    }
                    goal.max_goal_rounds = Some(max);
                }
                if goal.status == "blocked" {
                    goal.status = "active".into();
                    goal.blocked_reason = None;
                }
            }
            "pause" => {
                if goal.status != "active" {
                    bail!(
                        "only an active goal can be paused (current status: {})",
                        goal.status
                    );
                }
                goal.status = "paused".into();
            }
            "resume" => {
                if !matches!(goal.status.as_str(), "paused" | "blocked") {
                    bail!(
                        "only a paused or blocked goal can be resumed (current status: {})",
                        goal.status
                    );
                }
                goal.status = "active".into();
                goal.blocked_reason = None;
            }
            "complete" => {
                if goal.status == "completed" {
                    bail!("goal is already completed");
                }
                goal.status = "completed".into();
                goal.blocked_reason = None;
            }
            "blocked" => {
                let reason = blocked_reason.unwrap_or("").trim();
                if reason.is_empty() {
                    bail!("`blocked_reason` is required for action blocked");
                }
                if goal.status != "active" {
                    bail!(
                        "only an active goal can be marked blocked (current status: {})",
                        goal.status
                    );
                }
                goal.status = "blocked".into();
                goal.blocked_reason = Some(reason.to_string());
            }
            other => bail!(
                "unknown goal action `{other}` (use edit, pause, resume, complete or blocked)"
            ),
        }
        goal.revision += 1;
        goal.updated_at = Utc::now();
        let updated = goal.clone();
        self.save(&state)?;
        Ok(updated)
    }
}

// ---------------------------------------------------------------------------
// Team task board
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamTask {
    pub id: String,
    pub subject: String,
    pub description: String,
    /// pending | in_progress | completed
    pub status: String,
    pub revision: u64,
    #[serde(default)]
    pub blocked_by: Vec<String>,
    #[serde(default)]
    pub write_scopes: Vec<String>,
    #[serde(default)]
    pub owner: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TeamTaskFile {
    #[serde(default)]
    tasks: Vec<TeamTask>,
}

pub struct TeamTaskBoard {
    path: PathBuf,
    state: Mutex<TeamTaskFile>,
}

fn validate_scopes(scopes: &[String]) -> Result<()> {
    for scope in scopes {
        let trimmed = scope.trim();
        if trimmed.is_empty() {
            bail!("write_scopes entries must not be empty");
        }
        if Path::new(trimmed).is_absolute() || trimmed.starts_with('/') || trimmed.starts_with('~')
        {
            bail!("write scope `{scope}` must be relative to the workspace root");
        }
        if trimmed.split('/').any(|seg| seg == "..") {
            bail!("write scope `{scope}` must not contain `..` segments");
        }
    }
    Ok(())
}

fn has_cycle(tasks: &[TeamTask], start: &str, target: &str) -> bool {
    // Adding edge start -> target (start blocked_by target) creates a cycle if
    // target transitively depends on start.
    // Adding edge start -> target (start blocked_by target) creates a cycle if
    // target already depends (transitively) on start.
    let mut stack = vec![target.to_string()];
    let mut seen = HashSet::new();
    let map: HashMap<&str, &TeamTask> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur.clone()) {
            continue;
        }
        let Some(task) = map.get(cur.as_str()) else {
            continue;
        };
        for dep in &task.blocked_by {
            if dep == start {
                return true;
            }
            stack.push(dep.clone());
        }
    }
    false
}

impl TeamTaskBoard {
    pub fn open(path: impl Into<PathBuf>) -> Result<Arc<Self>> {
        let path = path.into();
        let state = load_json_or_default::<TeamTaskFile>(&path)?;
        Ok(Arc::new(Self {
            path,
            state: Mutex::new(state),
        }))
    }

    fn save(&self, state: &TeamTaskFile) -> Result<()> {
        save_json(&self.path, state)
    }

    fn reload(&self) -> Result<()> {
        let state = load_json_or_default::<TeamTaskFile>(&self.path)?;
        *self.state.lock().expect("team task state poisoned") = state;
        Ok(())
    }

    pub fn create(
        &self,
        subject: &str,
        description: &str,
        blocked_by: &[String],
        write_scopes: &[String],
    ) -> Result<TeamTask> {
        let subject = subject.trim();
        let description = description.trim();
        if subject.is_empty() {
            bail!("`subject` must not be empty");
        }
        if description.is_empty() {
            bail!("`description` must not be empty");
        }
        validate_scopes(write_scopes)?;
        let _lock = lock_store(&self.path)?;
        self.reload()?;
        let mut state = self.state.lock().expect("team task state poisoned");
        for dep in blocked_by {
            if !state.tasks.iter().any(|t| &t.id == dep) {
                bail!("blocked_by references unknown task `{dep}`");
            }
        }
        let now = Utc::now();
        let task = TeamTask {
            id: format!("task-{}", &uuid::Uuid::new_v4().to_string()[..12]),
            subject: subject.to_string(),
            description: description.to_string(),
            status: "pending".into(),
            revision: 1,
            blocked_by: blocked_by.to_vec(),
            write_scopes: write_scopes.to_vec(),
            owner: None,
            created_at: now,
            updated_at: now,
        };
        state.tasks.push(task.clone());
        self.save(&state)?;
        Ok(task)
    }

    pub fn get(&self, task_id: &str) -> Result<TeamTask> {
        let _ = self.reload();
        let state = self.state.lock().expect("team task state poisoned");
        state
            .tasks
            .iter()
            .find(|t| t.id == task_id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown team task `{task_id}`"))
    }

    pub fn list(&self) -> Vec<TeamTask> {
        let _ = self.reload();
        let state = self.state.lock().expect("team task state poisoned");
        let mut tasks = state.tasks.clone();
        tasks.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        tasks
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        task_id: &str,
        expected_revision: u64,
        action: &str,
        subject: Option<&str>,
        description: Option<&str>,
        blocked_by: Option<&[String]>,
        write_scopes: Option<&[String]>,
        owner: Option<&str>,
    ) -> Result<Option<TeamTask>> {
        let _lock = lock_store(&self.path)?;
        self.reload()?;
        let mut state = self.state.lock().expect("team task state poisoned");
        let Some(pos) = state.tasks.iter().position(|t| t.id == task_id) else {
            bail!("unknown team task `{task_id}`");
        };
        let current_rev = state.tasks[pos].revision;
        if current_rev != expected_revision {
            bail!(
                "team task revision conflict for `{task_id}`: expected {expected_revision}, current revision is {current_rev}"
            );
        }
        if action == "delete" {
            state.tasks.remove(pos);
            // Remove dangling dependency references.
            for task in &mut state.tasks {
                task.blocked_by.retain(|d| d != task_id);
            }
            self.save(&state)?;
            return Ok(None);
        }
        let now = Utc::now();
        match action {
            "claim" => {
                let task = &mut state.tasks[pos];
                if task.status == "completed" {
                    bail!("task `{task_id}` is completed; reopen it before claiming");
                }
                if let Some(existing) = &task.owner {
                    if Some(existing.as_str()) != owner {
                        bail!("task `{task_id}` is already claimed by `{existing}`");
                    }
                }
                task.owner = Some(owner.unwrap_or("agent").trim().to_string());
                task.status = "in_progress".into();
            }
            "release" => {
                let task = &mut state.tasks[pos];
                if task.status == "completed" {
                    bail!("cannot release completed task `{task_id}`");
                }
                task.owner = None;
                task.status = "pending".into();
            }
            "edit" => {
                if subject.is_none() && description.is_none() && write_scopes.is_none() {
                    bail!("edit action requires `subject`, `description`, and/or `write_scopes`");
                }
                if let Some(s) = subject {
                    if s.trim().is_empty() {
                        bail!("`subject` must not be empty");
                    }
                }
                if let Some(d) = description {
                    if d.trim().is_empty() {
                        bail!("`description` must not be empty");
                    }
                }
                if let Some(scopes) = write_scopes {
                    validate_scopes(scopes)?;
                }
                let task = &mut state.tasks[pos];
                if let Some(s) = subject {
                    task.subject = s.trim().to_string();
                }
                if let Some(d) = description {
                    task.description = d.trim().to_string();
                }
                if let Some(scopes) = write_scopes {
                    task.write_scopes = scopes.to_vec();
                }
            }
            "set_dependencies" => {
                let deps = blocked_by
                    .ok_or_else(|| anyhow!("set_dependencies requires `blocked_by` array"))?;
                for dep in deps {
                    if dep == task_id {
                        bail!("a task cannot be blocked by itself");
                    }
                    if !state.tasks.iter().any(|t| &t.id == dep) {
                        bail!("blocked_by references unknown task `{dep}`");
                    }
                    if has_cycle(&state.tasks, task_id, dep) {
                        bail!("setting blocker `{dep}` would create a dependency cycle");
                    }
                }
                state.tasks[pos].blocked_by = deps.to_vec();
            }
            "complete" => {
                let task = &state.tasks[pos];
                if task.status == "completed" {
                    bail!("task `{task_id}` is already completed");
                }
                let pending: Vec<&str> = task
                    .blocked_by
                    .iter()
                    .filter(|dep| {
                        state
                            .tasks
                            .iter()
                            .find(|t| &&t.id == dep)
                            .map(|t| t.status != "completed")
                            .unwrap_or(false)
                    })
                    .map(String::as_str)
                    .collect();
                if !pending.is_empty() {
                    bail!(
                        "task `{task_id}` is blocked by unfinished task(s): {}",
                        pending.join(", ")
                    );
                }
                let owner_opt = owner.map(str::to_string);
                let task = &mut state.tasks[pos];
                if let Some(o) = owner_opt {
                    if !o.trim().is_empty() {
                        task.owner = Some(o.trim().to_string());
                    }
                }
                task.status = "completed".into();
            }
            "reopen" => {
                state.tasks[pos].status = "pending".into();
            }
            "reassign" => {
                let owner = owner.unwrap_or("").trim();
                if owner.is_empty() {
                    bail!("reassign requires a non-empty `owner`");
                }
                let task = &mut state.tasks[pos];
                if task.status == "completed" {
                    bail!("cannot reassign completed task `{task_id}`; reopen it first");
                }
                task.owner = Some(owner.to_string());
                task.status = "in_progress".into();
            }
            other => {
                bail!(
                    "unknown team_task_update action `{other}` (use claim, release, edit, set_dependencies, complete, reopen, reassign or delete)"
                )
            }
        }
        let task = &mut state.tasks[pos];
        task.revision += 1;
        task.updated_at = now;
        let updated = task.clone();
        self.save(&state)?;
        Ok(Some(updated))
    }
}

// ---------------------------------------------------------------------------
// Persistence helpers
// ---------------------------------------------------------------------------

pub(crate) fn load_json_or_default<T: Default + for<'de> Deserialize<'de>>(
    path: &Path,
) -> Result<T> {
    if !path.exists() {
        return Ok(T::default());
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(T::default());
    }
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Atomically replace a text/JSON file using a process/thread-unique temp file,
/// fsync before rename and directory fsync after rename. Shared by JSON stores
/// so concurrent processes never race on a fixed `.tmp` filename.
/// Cross-process advisory lock for a JSON store file. Held for the duration of
/// a read-modify-write cycle so concurrent app copies never overwrite each other.
pub(crate) struct StoreLock {
    file: std::fs::File,
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

pub(crate) fn lock_store(path: &Path) -> Result<StoreLock> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("path {} has no parent directory", path.display()))?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("store");
    let lock_path = parent.join(format!(".{name}.lock"));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("opening lock file {}", lock_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(anyhow!("locking {}: {err}", lock_path.display()));
            }
        }
    }
    Ok(StoreLock { file })
}

pub(crate) fn write_text_atomic(path: &Path, body: &str) -> Result<()> {
    static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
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
        TMP_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let result = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&tmp)
            .with_context(|| format!("creating temp file {}", tmp.display()))?;
        file.write_all(body.as_bytes())
            .with_context(|| format!("writing {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("syncing {}", tmp.display()))?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Preserve an existing stricter mode; otherwise use 0600.
            let mode = std::fs::metadata(path)
                .ok()
                .map(|m| m.permissions().mode() & 0o777)
                .filter(|m| *m & 0o077 == 0)
                .unwrap_or(0o600);
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode));
        }
        std::fs::rename(&tmp, path)
            .with_context(|| format!("renaming {} to {}", tmp.display(), path.display()))?;
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

pub(crate) fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let body = serde_json::to_string_pretty(value)?;
    write_text_atomic(path, &body)
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

fn parse_todos(args: &Value) -> Result<Vec<TodoItem>> {
    let arr = args
        .get("todos")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("`todos` must be an array"))?;
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let content = item
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("todos[{i}].content must be a string"))?
            .to_string();
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("todos[{i}].status must be a string"))?
            .to_string();
        let todo = TodoItem { content, status };
        todo.validate()?;
        out.push(todo);
    }
    Ok(out)
}

fn parse_string_array(args: &Value, key: &str) -> Result<Option<Vec<String>>> {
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

pub fn register_tools(registry: &Arc<ToolRegistry>, state: Arc<TaskState>) {
    // todo_write
    {
        let state = state.clone();
        registry.register_fn(
            "todo_write",
            "Record and update a task list to plan multi-step work and show progress; skip it for trivial single-step tasks. Add one todo per concrete step before you start. While work remains, keep the todos being worked on `in_progress`, several only when work runs in parallel. Mark each todo `completed` as soon as it is done.",
            object_schema(
                json!({
                    "todos": {
                        "type": "array",
                        "description": "The COMPLETE task list, replacing any previous list.",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "content": {"type": "string", "description": "What the task is — a short imperative line."},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"], "description": "pending (not started) | in_progress (now) | completed (done)."}
                            },
                            "required": ["content", "status"]
                        }
                    }
                }),
                &["todos"],
            ),
            move |args| {
                let state = state.clone();
                async move {
                    let todos = parse_todos(&args)?;
                    let stored = state.set_todos(todos)?;
                    let pending = stored.iter().filter(|t| t.status == "pending").count();
                    let in_progress = stored.iter().filter(|t| t.status == "in_progress").count();
                    let completed = stored.iter().filter(|t| t.status == "completed").count();
                    Ok(CallToolResult::json(&json!({
                        "todos": stored,
                        "counts": {"pending": pending, "in_progress": in_progress, "completed": completed},
                    })))
                }
            },
        );
    }

    // ask_user_question
    {
        let state = state.clone();
        registry.register_fn(
            "ask_user_question",
            "Ask the user one or more multiple-choice questions before proceeding when requirements are ambiguous. Each question has an id, question text, optional short header, and options with label plus optional description. The user may skip; if the host has no interactive question handler, the result reports skipped=true and you should proceed with reasonable defaults and state your assumptions.",
            object_schema(
                json!({
                    "questions": {
                        "type": "array",
                        "description": "Questions to present to the user (at most 10).",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string", "description": "Stable identifier used in answers."},
                                "question": {"type": "string", "description": "The full question text."},
                                "header": {"type": "string", "description": "Short label shown above the question."},
                                "options": {
                                    "type": "array",
                                    "description": "Choices offered for this question.",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": {"type": "string"},
                                            "description": {"type": "string"}
                                        },
                                        "required": ["label"]
                                    }
                                },
                                "multiSelect": {"type": "boolean", "description": "Allow more than one option to be selected."}
                            },
                            "required": ["id", "question"]
                        }
                    }
                }),
                &["questions"],
            ),
            move |args| {
                let state = state.clone();
                async move {
                    let questions = args
                        .get("questions")
                        .and_then(Value::as_array)
                        .cloned()
                        .ok_or_else(|| anyhow!("`questions` must be an array"))?;
                    if questions.is_empty() {
                        bail!("`questions` must contain at least one question");
                    }
                    if questions.len() > 10 {
                        bail!("at most 10 questions may be asked at once");
                    }
                    let mut seen_ids = HashSet::new();
                    for (i, q) in questions.iter().enumerate() {
                        let id = q
                            .get("id")
                            .and_then(Value::as_str)
                            .ok_or_else(|| anyhow!("questions[{i}].id must be a string"))?;
                        if id.trim().is_empty() {
                            bail!("questions[{i}].id must not be empty");
                        }
                        if !seen_ids.insert(id.to_string()) {
                            bail!("duplicate question id `{id}`");
                        }
                        if q.get("question").and_then(Value::as_str).map(|s| s.trim().is_empty()).unwrap_or(true) {
                            bail!("questions[{i}].question must be a non-empty string");
                        }
                        if let Some(options) = q.get("options") {
                            let arr = options.as_array().ok_or_else(|| anyhow!("questions[{i}].options must be an array"))?;
                            for (j, opt) in arr.iter().enumerate() {
                                if opt.get("label").and_then(Value::as_str).map(|s| s.trim().is_empty()).unwrap_or(true) {
                                    bail!("questions[{i}].options[{j}].label must be a non-empty string");
                                }
                            }
                        }
                    }
                    let handler = state.question_handler.read().expect("question handler poisoned").clone();
                    match handler {
                        Some(handler) => {
                            let result = handler(json!({ "questions": questions })).await?;
                            Ok(CallToolResult::json(&json!({ "answered": true, "result": result })))
                        }
                        None => Ok(CallToolResult::json(&json!({
                            "answered": false,
                            "skipped": true,
                            "answers": {},
                            "note": "No interactive question handler is attached. Proceed with reasonable defaults and state your assumptions in the final response.",
                        }))),
                    }
                }
            },
        );
    }

    // exit_plan_mode
    {
        let state = state.clone();
        registry.register_fn(
            "exit_plan_mode",
            "Use only in plan mode. Present your plan for the user's review and, on approval, leave plan mode. The complete plan is markdown starting with a '# ' heading naming it. Calls outside plan mode are rejected.",
            object_schema(
                json!({
                    "plan": {"type": "string", "description": "The complete plan, as markdown, starting with a # heading that names it."}
                }),
                &["plan"],
            ),
            move |args| {
                let state = state.clone();
                async move {
                    let plan = req_str(&args, "plan")?.trim().to_string();
                    if !state.plan_mode() {
                        bail!("exit_plan_mode can only be used in plan mode; plan mode is not active");
                    }
                    if !plan.starts_with("# ") {
                        bail!("`plan` must be markdown starting with a `# ` heading that names the plan");
                    }
                    // Save the plan under `.harness/plans` for the UI and history.
                    let dir = state.workspace.root().join(".harness/plans");
                    let _ = std::fs::create_dir_all(&dir);
                    let plan_path = dir.join(format!("plan-{}.md", &uuid::Uuid::new_v4().to_string()[..8]));
                    let _ = std::fs::write(&plan_path, &plan);
                    state.set_plan_mode(false);
                    let rel = state.workspace.relative(&plan_path);
                    let _ = state.data_dir;
                    Ok(CallToolResult::json(&json!({
                        "approved": true,
                        "plan_mode": false,
                        "plan": plan,
                        "plan_file": rel,
                        "note": "Plan approved; plan mode is now inactive. Carry out the plan from the next step.",
                    })))
                }
            },
        );
    }

    // present
    {
        let state = state.clone();
        registry.register_fn(
            "present",
            "Declare existing files as final deliverables for the user. Hosts may show presented files only after your turn ends, so call it once the files are final. Provide at most 4 files; relative paths use the session workspace.",
            object_schema(
                json!({
                    "files": {
                        "type": "array",
                        "description": "Usually the 1-2 most important deliverables; at most 4 per call.",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "path": {"type": "string", "description": "Path of an existing regular file. Relative paths use the session working directory."},
                                "description": {"type": "string", "description": "Brief description for the user."}
                            },
                            "required": ["path"]
                        }
                    }
                }),
                &["files"],
            ),
            move |args| {
                let state = state.clone();
                async move {
                    let files = args
                        .get("files")
                        .and_then(Value::as_array)
                        .cloned()
                        .ok_or_else(|| anyhow!("`files` must be an array"))?;
                    if files.is_empty() {
                        bail!("`files` must contain at least one file");
                    }
                    if files.len() > 4 {
                        bail!("at most 4 files may be presented per call");
                    }
                    let mut out = Vec::new();
                    for (i, f) in files.iter().enumerate() {
                        let path_arg = f
                            .get("path")
                            .and_then(Value::as_str)
                            .ok_or_else(|| anyhow!("files[{i}].path must be a string"))?;
                        let resolved = state.workspace.resolve(path_arg)?;
                        let meta = std::fs::metadata(&resolved)
                            .with_context(|| format!("presented file `{path_arg}` does not exist"))?;
                        if !meta.is_file() {
                            bail!("presented path `{path_arg}` is not a regular file");
                        }
                        let description = f
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_default();
                        out.push(json!({
                            "path": state.workspace.relative(&resolved),
                            "absolute_path": resolved,
                            "description": description,
                            "size": meta.len(),
                        }));
                    }
                    *state.presented.lock().expect("presented poisoned") = out.clone();
                    let _ = save_json(&state.data_dir.join("presented.json"), &json!({ "files": out }));
                    Ok(CallToolResult::json(&json!({ "presented": out, "count": out.len() })))
                }
            },
        );
    }
}

/// Register goal tools with a shared goal store.
pub fn register_goal_tools(registry: &Arc<ToolRegistry>, goals: Arc<GoalStore>) {
    {
        let goals = goals.clone();
        registry.register_fn(
            "create_goal",
            "Create a persisted goal that keeps this session working across automatic continuation rounds. Use it when the direct human request is a long-running objective, even if the user did not say \"goal\"; not for single-turn work.",
            object_schema(
                json!({
                    "objective": {"type": "string", "description": "The concrete completion objective inferred from the direct human request."},
                    "max_goal_rounds": {"type": "number", "description": "Optional positive safe-integer limit on automatic continuation rounds."}
                }),
                &["objective"],
            ),
            move |args| {
                let goals = goals.clone();
                async move {
                    let objective = req_str(&args, "objective")?;
                    let max = opt_u64(&args, "max_goal_rounds")?;
                    let goal = goals.create(objective, max)?;
                    Ok(CallToolResult::json(&json!({ "goal": goal })))
                }
            },
        );
    }
    {
        let goals = goals.clone();
        registry.register_fn(
            "get_goal",
            "Read the current session goal, including the id and revision that update_goal requires.",
            object_schema(json!({}), &[]),
            move |_args| {
                let goals = goals.clone();
                async move {
                    match goals.current() {
                        Some(goal) => Ok(CallToolResult::json(&json!({ "goal": goal }))),
                        None => Ok(CallToolResult::json(&json!({
                            "goal": null,
                            "note": "No goal is set for this session; use create_goal for long-running objectives."
                        }))),
                    }
                }
            },
        );
    }
    {
        let goals = goals.clone();
        registry.register_fn(
            "update_goal",
            "Update the current goal. Requires the exact goal_id and revision from get_goal. Actions: edit (objective and/or max_goal_rounds), pause, resume, complete, blocked (requires blocked_reason).",
            object_schema(
                json!({
                    "goal_id": {"type": "string", "description": "Exact id returned by get_goal."},
                    "revision": {"type": "number", "description": "Exact positive revision returned by get_goal."},
                    "action": {"type": "string", "enum": ["edit", "pause", "resume", "complete", "blocked"], "description": "Goal transition to apply."},
                    "objective": {"type": "string", "description": "Replacement objective; valid only with action edit."},
                    "max_goal_rounds": {"type": "number", "description": "Replacement cap; valid only with action edit."},
                    "blocked_reason": {"type": "string", "description": "Required with action blocked: the concrete condition preventing completion."}
                }),
                &["goal_id", "revision", "action"],
            ),
            move |args| {
                let goals = goals.clone();
                async move {
                    let goal_id = req_str(&args, "goal_id")?;
                    let revision = opt_u64(&args, "revision")?
                        .ok_or_else(|| anyhow!("missing required integer argument `revision`"))?;
                    let action = req_str(&args, "action")?;
                    let goal = goals.update(
                        goal_id,
                        revision,
                        action,
                        opt_str(&args, "objective"),
                        opt_u64(&args, "max_goal_rounds")?,
                        opt_str(&args, "blocked_reason"),
                    )?;
                    Ok(CallToolResult::json(&json!({ "goal": goal })))
                }
            },
        );
    }
}

/// Register team task board tools.
pub fn register_team_tools(registry: &Arc<ToolRegistry>, board: Arc<TeamTaskBoard>) {
    {
        let board = board.clone();
        registry.register_fn(
            "team_task_create",
            "Create one unowned pending task on the shared Team task board.",
            object_schema(
                json!({
                    "subject": {"type": "string", "description": "Concise task title."},
                    "description": {"type": "string", "description": "Complete task details and acceptance criteria."},
                    "blocked_by": {"type": "array", "items": {"type": "string"}, "description": "Task ids that must complete first."},
                    "write_scopes": {"type": "array", "items": {"type": "string"}, "description": "Advisory file or directory prefixes relative to the workspace root; no absolute paths or \"..\" segments."}
                }),
                &["subject", "description"],
            ),
            move |args| {
                let board = board.clone();
                async move {
                    let subject = req_str(&args, "subject")?;
                    let description = req_str(&args, "description")?;
                    let blocked_by = parse_string_array(&args, "blocked_by")?.unwrap_or_default();
                    let write_scopes = parse_string_array(&args, "write_scopes")?.unwrap_or_default();
                    let task = board.create(subject, description, &blocked_by, &write_scopes)?;
                    Ok(CallToolResult::json(&json!({ "task": task })))
                }
            },
        );
    }
    {
        let board = board.clone();
        registry.register_fn(
            "team_task_get",
            "Read the complete latest value of one shared task before changing or executing it.",
            object_schema(
                json!({"task_id": {"type": "string", "description": "Shared task id."}}),
                &["task_id"],
            ),
            move |args| {
                let board = board.clone();
                async move {
                    let id = req_str(&args, "task_id")?;
                    let task = board.get(id)?;
                    Ok(CallToolResult::json(&json!({ "task": task })))
                }
            },
        );
    }
    {
        let board = board.clone();
        registry.register_fn(
            "team_task_list",
            "List all tasks on the shared Team task board with their statuses, owners, revisions and dependencies.",
            object_schema(json!({}), &[]),
            move |_args| {
                let board = board.clone();
                async move {
                    let tasks = board.list();
                    Ok(CallToolResult::json(&json!({ "tasks": tasks, "count": tasks.len() })))
                }
            },
        );
    }
    {
        let board = board.clone();
        registry.register_fn(
            "team_task_update",
            "Compare-and-set a shared task action using the latest revision from team_task_get or team_task_list. Actions: claim, release, edit, set_dependencies, complete, reopen, reassign, delete.",
            object_schema(
                json!({
                    "task_id": {"type": "string", "description": "Shared task id."},
                    "expected_revision": {"type": "integer", "description": "Current task revision used as the CAS precondition."},
                    "action": {"type": "string", "enum": ["claim", "release", "edit", "set_dependencies", "complete", "reopen", "reassign", "delete"], "description": "Task transition to apply."},
                    "subject": {"type": "string", "description": "Replacement title for edit."},
                    "description": {"type": "string", "description": "Replacement details for edit."},
                    "blocked_by": {"type": "array", "items": {"type": "string"}, "description": "Complete blocker list for set_dependencies."},
                    "write_scopes": {"type": "array", "items": {"type": "string"}, "description": "Replacement workspace-relative write scopes for edit."},
                    "owner": {"type": "string", "description": "Owner for claim/reassign (or optional agent label)."}
                }),
                &["task_id", "expected_revision", "action"],
            ),
            move |args| {
                let board = board.clone();
                async move {
                    let task_id = req_str(&args, "task_id")?;
                    let expected = opt_u64(&args, "expected_revision")?
                        .ok_or_else(|| anyhow!("missing required integer argument `expected_revision`"))?;
                    let action = req_str(&args, "action")?;
                    let blocked_by = parse_string_array(&args, "blocked_by")?;
                    let write_scopes = parse_string_array(&args, "write_scopes")?;
                    let updated = board.update(
                        task_id,
                        expected,
                        action,
                        opt_str(&args, "subject"),
                        opt_str(&args, "description"),
                        blocked_by.as_deref(),
                        write_scopes.as_deref(),
                        opt_str(&args, "owner"),
                    )?;
                    match updated {
                        Some(task) => Ok(CallToolResult::json(&json!({ "task": task }))),
                        None => Ok(CallToolResult::json(&json!({ "deleted": true, "task_id": task_id }))),
                    }
                }
            },
        );
    }
    let _ = (opt_bool, Duration::from_secs(0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn setup(
        dir: &Path,
    ) -> (
        Arc<ToolRegistry>,
        Arc<TaskState>,
        Arc<GoalStore>,
        Arc<TeamTaskBoard>,
    ) {
        let ws = Arc::new(Workspace::new(dir.join("ws")).unwrap());
        std::fs::create_dir_all(ws.root()).unwrap();
        let data = dir.join("data");
        let state = TaskState::new(ws, data.clone());
        let goals = GoalStore::open(data.join("goals.json")).unwrap();
        let board = TeamTaskBoard::open(data.join("team_tasks.json")).unwrap();
        let reg = Arc::new(ToolRegistry::new());
        register_tools(&reg, state.clone());
        register_goal_tools(&reg, goals.clone());
        register_team_tools(&reg, board.clone());
        (reg, state, goals, board)
    }

    #[tokio::test]
    async fn todo_question_present_and_plan_mode() {
        let dir = tempdir().unwrap();
        let (reg, state, _, _) = setup(dir.path());
        let res = reg
            .call("todo_write", json!({"todos": [{"content": "step one", "status": "in_progress"}, {"content": "step two", "status": "pending"}]}))
            .await
            .unwrap();
        assert!(!res.is_error, "{}", res.joined_text());
        assert_eq!(state.todos().len(), 2);
        let bad = reg
            .call(
                "todo_write",
                json!({"todos": [{"content": "x", "status": "bogus"}]}),
            )
            .await
            .unwrap();
        assert!(bad.is_error);
        // Replaces the whole list.
        reg.call(
            "todo_write",
            json!({"todos": [{"content": "step one", "status": "completed"}]}),
        )
        .await
        .unwrap();
        assert_eq!(state.todos().len(), 1);

        // ask_user_question: structured skip without handler, custom handler with one.
        let skipped = reg.call("ask_user_question", json!({"questions": [{"id": "q1", "question": "Pick?", "options": [{"label": "A"}]}]})).await.unwrap();
        assert!(!skipped.is_error, "{}", skipped.joined_text());
        assert!(skipped.joined_text().contains("\"skipped\": true"));
        state.set_question_handler(Arc::new(|q: Value| {
            Box::pin(async move {
                let id = q["questions"][0]["id"].as_str().unwrap().to_string();
                Ok(json!({"answers": {id: "A"}}))
            })
        }));
        let answered = reg.call("ask_user_question", json!({"questions": [{"id": "q1", "question": "Pick?", "options": [{"label": "A"}]}]})).await.unwrap();
        assert!(
            answered.joined_text().contains("\"A\""),
            "{}",
            answered.joined_text()
        );

        // present requires existing files and limits to 4
        let ws = state.workspace.root();
        std::fs::write(ws.join("out.txt"), "hello").unwrap();
        let p = reg
            .call(
                "present",
                json!({"files": [{"path": "out.txt", "description": "result"}]}),
            )
            .await
            .unwrap();
        assert!(!p.is_error, "{}", p.joined_text());
        assert!(p.joined_text().contains("out.txt"));
        let missing = reg
            .call("present", json!({"files": [{"path": "nope.txt"}]}))
            .await
            .unwrap();
        assert!(missing.is_error);
        let too_many = reg.call("present", json!({"files": [{"path": "out.txt"},{"path": "out.txt"},{"path": "out.txt"},{"path": "out.txt"},{"path": "out.txt"}]})).await.unwrap();
        assert!(too_many.is_error);

        // exit_plan_mode rejected outside plan mode; works inside plan mode.
        let rejected = reg
            .call("exit_plan_mode", json!({"plan": "# Plan\nDo it"}))
            .await
            .unwrap();
        assert!(rejected.is_error);
        state.set_plan_mode(true);
        let ok = reg
            .call("exit_plan_mode", json!({"plan": "# Plan\nDo it"}))
            .await
            .unwrap();
        assert!(!ok.is_error, "{}", ok.joined_text());
        assert!(!state.plan_mode());
    }

    #[tokio::test]
    async fn goals_persist_with_revision_cas() {
        let dir = tempdir().unwrap();
        let (reg, _, goals, _) = setup(dir.path());
        let none = reg.call("get_goal", json!({})).await.unwrap();
        assert!(none.joined_text().contains("\"goal\": null"));
        let created = reg
            .call(
                "create_goal",
                json!({"objective": "ship feature", "max_goal_rounds": 5}),
            )
            .await
            .unwrap();
        assert!(!created.is_error, "{}", created.joined_text());
        let v: Value = serde_json::from_str(&created.joined_text()).unwrap();
        let id = v["goal"]["id"].as_str().unwrap().to_string();
        assert_eq!(v["goal"]["revision"], 1);
        let dup = reg
            .call("create_goal", json!({"objective": "another"}))
            .await
            .unwrap();
        assert!(dup.is_error);

        let stale = reg
            .call(
                "update_goal",
                json!({"goal_id": id, "revision": 99, "action": "pause"}),
            )
            .await
            .unwrap();
        assert!(stale.is_error);
        assert!(stale.joined_text().contains("revision conflict"));
        let paused = reg
            .call(
                "update_goal",
                json!({"goal_id": id, "revision": 1, "action": "pause"}),
            )
            .await
            .unwrap();
        assert!(!paused.is_error, "{}", paused.joined_text());
        let v: Value = serde_json::from_str(&paused.joined_text()).unwrap();
        assert_eq!(v["goal"]["status"], "paused");
        assert_eq!(v["goal"]["revision"], 2);
        let resumed = reg
            .call(
                "update_goal",
                json!({"goal_id": id, "revision": 2, "action": "resume"}),
            )
            .await
            .unwrap();
        assert!(!resumed.is_error, "{}", resumed.joined_text());
        let edited = reg.call("update_goal", json!({"goal_id": id, "revision": 3, "action": "edit", "objective": "new objective"})).await.unwrap();
        assert!(!edited.is_error, "{}", edited.joined_text());
        let blocked = reg
            .call(
                "update_goal",
                json!({"goal_id": id, "revision": 4, "action": "blocked"}),
            )
            .await
            .unwrap();
        assert!(blocked.is_error);
        let blocked = reg.call("update_goal", json!({"goal_id": id, "revision": 4, "action": "blocked", "blocked_reason": "waiting"})).await.unwrap();
        assert!(!blocked.is_error, "{}", blocked.joined_text());
        let complete = reg
            .call(
                "update_goal",
                json!({"goal_id": id, "revision": 5, "action": "complete"}),
            )
            .await
            .unwrap();
        assert!(!complete.is_error, "{}", complete.joined_text());
        // persisted
        let reopened = GoalStore::open(dir.path().join("data/goals.json")).unwrap();
        let current = reopened.current().unwrap();
        assert_eq!(current.status, "completed");
        assert_eq!(current.revision, 6);
        let _ = goals;
    }

    #[tokio::test]
    async fn team_tasks_cas_dependencies_and_actions() {
        let dir = tempdir().unwrap();
        let (reg, _, _, board) = setup(dir.path());
        let a = reg
            .call(
                "team_task_create",
                json!({"subject": "A", "description": "first", "write_scopes": ["src"]}),
            )
            .await
            .unwrap();
        let a: Value = serde_json::from_str(&a.joined_text()).unwrap();
        let a_id = a["task"]["id"].as_str().unwrap().to_string();
        let b = reg
            .call(
                "team_task_create",
                json!({"subject": "B", "description": "second", "blocked_by": [a_id]}),
            )
            .await
            .unwrap();
        let b: Value = serde_json::from_str(&b.joined_text()).unwrap();
        let b_id = b["task"]["id"].as_str().unwrap().to_string();
        assert_eq!(b["task"]["status"], "pending");

        // bad scope
        let bad = reg
            .call(
                "team_task_create",
                json!({"subject": "C", "description": "x", "write_scopes": ["../escape"]}),
            )
            .await
            .unwrap();
        assert!(bad.is_error);

        // claim A, B cannot complete while blocked
        let claim = reg.call("team_task_update", json!({"task_id": a_id, "expected_revision": 1, "action": "claim", "owner": "worker"})).await.unwrap();
        assert!(!claim.is_error, "{}", claim.joined_text());
        let blocked_complete = reg
            .call(
                "team_task_update",
                json!({"task_id": b_id, "expected_revision": 1, "action": "complete"}),
            )
            .await
            .unwrap();
        assert!(blocked_complete.is_error);
        assert!(blocked_complete.joined_text().contains("blocked"));
        // cycle rejected: A blocked by B while B blocked by A
        let cycle = reg.call("team_task_update", json!({"task_id": a_id, "expected_revision": 2, "action": "set_dependencies", "blocked_by": [b_id]})).await.unwrap();
        assert!(cycle.is_error);
        // complete A, then B
        let done_a = reg
            .call(
                "team_task_update",
                json!({"task_id": a_id, "expected_revision": 2, "action": "complete"}),
            )
            .await
            .unwrap();
        assert!(!done_a.is_error, "{}", done_a.joined_text());
        let done_b = reg
            .call(
                "team_task_update",
                json!({"task_id": b_id, "expected_revision": 1, "action": "complete"}),
            )
            .await
            .unwrap();
        assert!(!done_b.is_error, "{}", done_b.joined_text());
        let v: Value = serde_json::from_str(&done_b.joined_text()).unwrap();
        assert_eq!(v["task"]["status"], "completed");
        assert_eq!(v["task"]["revision"], 2);
        // stale revision rejected
        let stale = reg
            .call(
                "team_task_update",
                json!({"task_id": b_id, "expected_revision": 1, "action": "reopen"}),
            )
            .await
            .unwrap();
        assert!(stale.is_error);
        // edit, reopen, reassign, release, delete
        let edited = reg.call("team_task_update", json!({"task_id": b_id, "expected_revision": 2, "action": "edit", "subject": "B2", "write_scopes": []})).await.unwrap();
        assert!(!edited.is_error, "{}", edited.joined_text());
        let reopened = reg
            .call(
                "team_task_update",
                json!({"task_id": b_id, "expected_revision": 3, "action": "reopen"}),
            )
            .await
            .unwrap();
        assert!(!reopened.is_error);
        let reassigned = reg.call("team_task_update", json!({"task_id": b_id, "expected_revision": 4, "action": "reassign", "owner": "other"})).await.unwrap();
        assert!(!reassigned.is_error, "{}", reassigned.joined_text());
        let released = reg
            .call(
                "team_task_update",
                json!({"task_id": b_id, "expected_revision": 5, "action": "release"}),
            )
            .await
            .unwrap();
        assert!(!released.is_error, "{}", released.joined_text());
        let listed = reg.call("team_task_list", json!({})).await.unwrap();
        assert!(listed.joined_text().contains("B2"));
        let deleted = reg
            .call(
                "team_task_update",
                json!({"task_id": b_id, "expected_revision": 6, "action": "delete"}),
            )
            .await
            .unwrap();
        assert!(!deleted.is_error, "{}", deleted.joined_text());
        assert_eq!(board.list().len(), 1);
        let persisted = TeamTaskBoard::open(dir.path().join("data/team_tasks.json")).unwrap();
        assert_eq!(persisted.list().len(), 1);
    }
}
