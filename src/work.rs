//! Work items (Codex / OpenAI "Work" style): a persisted kanban-style queue of
//! tasks that can be grouped by project, prioritized, assigned to an agent
//! preset/model and launched as autonomous co-work runs.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, opt_bool, opt_str, req_str, ToolRegistry};

pub const STATUSES: &[&str] = &["backlog", "in_progress", "review", "done"];
pub const PRIORITIES: &[&str] = &["low", "medium", "high"];

fn normalize_status(status: &str) -> Result<String> {
    let s = status.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    let normalized = match s.as_str() {
        "todo" | "backlog" | "planned" | "open" => "backlog",
        "in_progress" | "progress" | "active" | "doing" | "working" => "in_progress",
        "review" | "in_review" | "blocked" | "waiting" => "review",
        "done" | "completed" | "complete" | "closed" => "done",
        _ => bail!("unknown work status `{status}` (use backlog, in_progress, review or done)"),
    };
    Ok(normalized.to_string())
}

fn normalize_priority(priority: &str) -> Result<String> {
    let p = priority.trim().to_ascii_lowercase();
    match p.as_str() {
        "low" | "p3" => Ok("low".into()),
        "medium" | "normal" | "p2" | "" => Ok("medium".into()),
        "high" | "urgent" | "p1" => Ok("high".into()),
        _ => bail!("unknown priority `{priority}` (use low, medium or high)"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkItem {
    pub id: String,
    pub title: String,
    pub description: String,
    /// backlog | in_progress | review | done
    pub status: String,
    /// low | medium | high
    pub priority: String,
    pub project_id: Option<String>,
    pub preset_id: Option<String>,
    pub model: Option<String>,
    pub cowork_run_id: Option<String>,
    pub session_id: Option<String>,
    pub notes: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl Default for WorkItem {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            id: String::new(),
            title: String::new(),
            description: String::new(),
            status: "backlog".into(),
            priority: "medium".into(),
            project_id: None,
            preset_id: None,
            model: None,
            cowork_run_id: None,
            session_id: None,
            notes: String::new(),
            created_at: now,
            updated_at: now,
            completed_at: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    items: Vec<WorkItem>,
}

pub struct WorkStore {
    path: PathBuf,
    items: RwLock<Vec<WorkItem>>,
}

impl WorkStore {
    pub fn open(data_dir: &Path) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        let path = data_dir.join("work.json");
        let items = if let Ok(text) = std::fs::read_to_string(&path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", path.display()))?
                .items
        } else {
            Vec::new()
        };
        Ok(Arc::new(Self {
            path,
            items: RwLock::new(items),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn save_with(&self, items: &[WorkItem]) -> Result<()> {
        let body = serde_json::to_string_pretty(&StoreFile {
            items: items.to_vec(),
        })?;
        crate::task_state::write_text_atomic(&self.path, &body)
    }

    fn reload(&self) -> Result<()> {
        let items = if let Ok(text) = std::fs::read_to_string(&self.path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", self.path.display()))?
                .items
        } else {
            Vec::new()
        };
        *self.items.write().expect("work items poisoned") = items;
        Ok(())
    }

    pub fn list(&self) -> Vec<WorkItem> {
        let _ = self.reload();
        let mut rows = self.items.read().expect("work items poisoned").clone();
        rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        rows
    }

    pub fn get(&self, id: &str) -> Option<WorkItem> {
        let _ = self.reload();
        self.items
            .read()
            .expect("work items poisoned")
            .iter()
            .find(|w| w.id == id)
            .cloned()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        title: &str,
        description: &str,
        status: &str,
        priority: &str,
        project_id: Option<&str>,
        preset_id: Option<&str>,
        model: Option<&str>,
        notes: &str,
    ) -> Result<WorkItem> {
        let title = title.trim();
        if title.is_empty() {
            bail!("work item title must not be empty");
        }
        if title.chars().count() > 160 {
            bail!("work item title must be at most 160 characters");
        }
        let status = normalize_status(if status.trim().is_empty() {
            "backlog"
        } else {
            status
        })?;
        let priority = normalize_priority(priority)?;
        let now = Utc::now();
        let item = WorkItem {
            id: format!("work-{}", &Uuid::new_v4().to_string()[..8]),
            title: title.to_string(),
            description: description.trim().to_string(),
            status,
            priority,
            project_id: project_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            preset_id: preset_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            model: model
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            notes: notes.trim().to_string(),
            created_at: now,
            updated_at: now,
            completed_at: None,
            ..Default::default()
        };
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut items = self.items.write().expect("work items poisoned");
        items.push(item.clone());
        let cloned = items.clone();
        drop(items);
        self.save_with(&cloned)?;
        Ok(item)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        id: &str,
        title: Option<&str>,
        description: Option<&str>,
        status: Option<&str>,
        priority: Option<&str>,
        project_id: Option<&str>,
        clear_project: bool,
        preset_id: Option<&str>,
        model: Option<&str>,
        notes: Option<&str>,
    ) -> Result<WorkItem> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut items = self.items.write().expect("work items poisoned");
        let item = items
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| anyhow!("unknown work item `{id}`"))?;
        if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
            item.title = t.chars().take(160).collect();
        }
        if let Some(d) = description {
            item.description = d.trim().to_string();
        }
        if let Some(s) = status {
            let status = normalize_status(s)?;
            if status == "done" && item.status != "done" {
                item.completed_at = Some(Utc::now());
            } else if status != "done" {
                item.completed_at = None;
            }
            item.status = status;
        }
        if let Some(p) = priority {
            item.priority = normalize_priority(p)?;
        }
        if clear_project {
            item.project_id = None;
        } else if let Some(pid) = project_id {
            item.project_id = if pid.trim().is_empty() {
                None
            } else {
                Some(pid.trim().to_string())
            };
        }
        if let Some(pid) = preset_id {
            item.preset_id = if pid.trim().is_empty() {
                None
            } else {
                Some(pid.trim().to_string())
            };
        }
        if let Some(m) = model {
            item.model = if m.trim().is_empty() {
                None
            } else {
                Some(m.trim().to_string())
            };
        }
        if let Some(n) = notes {
            item.notes = n.trim().to_string();
        }
        item.updated_at = Utc::now();
        let updated = item.clone();
        let cloned = items.clone();
        drop(items);
        self.save_with(&cloned)?;
        Ok(updated)
    }

    pub fn set_status(&self, id: &str, status: &str) -> Result<WorkItem> {
        self.update(
            id,
            None,
            None,
            Some(status),
            None,
            None,
            false,
            None,
            None,
            None,
        )
    }

    pub fn attach_run(
        &self,
        id: &str,
        cowork_run_id: &str,
        session_id: &str,
        status: Option<&str>,
    ) -> Result<WorkItem> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut items = self.items.write().expect("work items poisoned");
        let item = items
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| anyhow!("unknown work item `{id}`"))?;
        item.cowork_run_id = Some(cowork_run_id.to_string());
        item.session_id = Some(session_id.to_string());
        if let Some(s) = status {
            let status = normalize_status(s)?;
            if status == "done" {
                item.completed_at = Some(Utc::now());
            }
            item.status = status;
        }
        item.updated_at = Utc::now();
        let updated = item.clone();
        let cloned = items.clone();
        drop(items);
        self.save_with(&cloned)?;
        Ok(updated)
    }

    pub fn attach_session(&self, id: &str, session_id: &str) -> Result<WorkItem> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut items = self.items.write().expect("work items poisoned");
        let item = items
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| anyhow!("unknown work item `{id}`"))?;
        item.session_id = Some(session_id.to_string());
        item.updated_at = Utc::now();
        let updated = item.clone();
        let cloned = items.clone();
        drop(items);
        self.save_with(&cloned)?;
        Ok(updated)
    }

    pub fn delete(&self, id: &str) -> Result<WorkItem> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut items = self.items.write().expect("work items poisoned");
        let idx = items
            .iter()
            .position(|w| w.id == id)
            .ok_or_else(|| anyhow!("unknown work item `{id}`"))?;
        let removed = items.remove(idx);
        let cloned = items.clone();
        drop(items);
        self.save_with(&cloned)?;
        Ok(removed)
    }

    pub fn counts(&self) -> Value {
        let items = self.list();
        let mut counts = serde_json::Map::new();
        for status in STATUSES {
            counts.insert(
                (*status).to_string(),
                json!(items.iter().filter(|w| w.status == *status).count()),
            );
        }
        Value::Object(counts)
    }

    pub fn context_prompt(&self, id: &str) -> String {
        let Some(item) = self.get(id) else {
            return String::new();
        };
        format!(
            "# Work item: {}\n- Status: {}\n- Priority: {}\n\n## Description\n{}\n{}",
            item.title,
            item.status,
            item.priority,
            if item.description.trim().is_empty() {
                "(none)"
            } else {
                item.description.trim()
            },
            if item.notes.trim().is_empty() {
                String::new()
            } else {
                format!("\n## Notes\n{}\n", item.notes.trim())
            }
        )
    }
}

pub fn register_tools(registry: &Arc<ToolRegistry>, store: Arc<WorkStore>) {
    registry.register_fn(
        "work_manager",
        "Manage Work items (Codex/OpenAI Work style kanban): list, get, create, update, delete, set_status or attach runs/sessions. Work items persist in work.json and are shared with the desktop Work and Co-work tabs.",
        object_schema(
            json!({
                "action": {"type": "string", "enum": ["list", "get", "create", "update", "delete", "set_status", "attach_run", "attach_session", "counts"], "description": "Operation."},
                "id": {"type": "string", "description": "Work item id."},
                "title": {"type": "string"},
                "description": {"type": "string"},
                "status": {"type": "string", "enum": ["backlog", "in_progress", "review", "done"]},
                "priority": {"type": "string", "enum": ["low", "medium", "high"]},
                "project_id": {"type": "string"},
                "clear_project": {"type": "boolean"},
                "preset_id": {"type": "string"},
                "model": {"type": "string"},
                "notes": {"type": "string"},
                "cowork_run_id": {"type": "string", "description": "Co-work run id for attach_run."},
                "session_id": {"type": "string", "description": "Session id for attach_run/attach_session."},
                "new_status": {"type": "string", "description": "Optional status change for attach_run."}
            }),
            &["action"],
        ),
        move |args| {
            let store = store.clone();
            async move {
                let action = req_str(&args, "action")?.trim().to_ascii_lowercase();
                match action.as_str() {
                    "list" => {
                        let mut rows = store.list();
                        if let Some(status) = opt_str(&args, "status").filter(|s| !s.trim().is_empty()) {
                            rows.retain(|w| w.status.eq_ignore_ascii_case(status.trim()));
                        }
                        if let Some(project) = opt_str(&args, "project_id").filter(|p| !p.trim().is_empty()) {
                            rows.retain(|w| w.project_id.as_deref() == Some(project.trim()));
                        }
                        Ok(CallToolResult::json(&json!({"items": rows, "counts": store.counts()})))
                    }
                    "counts" => Ok(CallToolResult::json(&store.counts())),
                    "get" => {
                        let id = req_str(&args, "id")?;
                        let item = store.get(id).ok_or_else(|| anyhow!("unknown work item `{id}`"))?;
                        Ok(CallToolResult::json(&item))
                    }
                    "create" => {
                        let item = store.create(
                            req_str(&args, "title")?,
                            opt_str(&args, "description").unwrap_or(""),
                            opt_str(&args, "status").unwrap_or("backlog"),
                            opt_str(&args, "priority").unwrap_or("medium"),
                            opt_str(&args, "project_id"),
                            opt_str(&args, "preset_id"),
                            opt_str(&args, "model"),
                            opt_str(&args, "notes").unwrap_or(""),
                        )?;
                        Ok(CallToolResult::json(&item))
                    }
                    "update" => {
                        let id = req_str(&args, "id")?;
                        let clear_project = opt_bool(&args, "clear_project")?.unwrap_or(false);
                        let item = store.update(
                            id,
                            opt_str(&args, "title"),
                            opt_str(&args, "description"),
                            opt_str(&args, "status"),
                            opt_str(&args, "priority"),
                            opt_str(&args, "project_id"),
                            clear_project,
                            opt_str(&args, "preset_id"),
                            opt_str(&args, "model"),
                            opt_str(&args, "notes"),
                        )?;
                        Ok(CallToolResult::json(&item))
                    }
                    "set_status" => {
                        let id = req_str(&args, "id")?;
                        let status = opt_str(&args, "status")
                            .or_else(|| opt_str(&args, "new_status"))
                            .ok_or_else(|| anyhow!("set_status requires `status`"))?;
                        Ok(CallToolResult::json(&store.set_status(id, status)?))
                    }
                    "attach_run" => {
                        let id = req_str(&args, "id")?;
                        let run_id = req_str(&args, "cowork_run_id")?;
                        let session_id = opt_str(&args, "session_id").unwrap_or("");
                        Ok(CallToolResult::json(&store.attach_run(
                            id,
                            run_id,
                            session_id,
                            opt_str(&args, "new_status").or_else(|| opt_str(&args, "status")),
                        )?))
                    }
                    "attach_session" => {
                        let id = req_str(&args, "id")?;
                        let session_id = req_str(&args, "session_id")?;
                        Ok(CallToolResult::json(&store.attach_session(id, session_id)?))
                    }
                    "delete" => {
                        let id = req_str(&args, "id")?;
                        let removed = store.delete(id)?;
                        Ok(CallToolResult::json(&json!({"deleted": removed.id, "title": removed.title})))
                    }
                    other => bail!("unknown work_manager action `{other}`"),
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_items_crud_status_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let store = WorkStore::open(dir.path()).unwrap();
        let item = store
            .create(
                "Ship release",
                "Cut v1.2",
                "todo",
                "high",
                Some("prj-1"),
                None,
                Some("qwen3.5:4b"),
                "",
            )
            .unwrap();
        assert_eq!(item.status, "backlog");
        assert_eq!(item.priority, "high");
        store.set_status(&item.id, "done").unwrap();
        let done = store.get(&item.id).unwrap();
        assert!(done.completed_at.is_some());
        store
            .update(
                &item.id,
                Some("Ship v1.2"),
                None,
                Some("in_progress"),
                None,
                None,
                true,
                None,
                None,
                Some("almost there"),
            )
            .unwrap();
        let reopened = WorkStore::open(dir.path()).unwrap();
        let loaded = reopened.get(&item.id).unwrap();
        assert_eq!(loaded.title, "Ship v1.2");
        assert_eq!(loaded.status, "in_progress");
        assert!(loaded.project_id.is_none());
        assert!(loaded.completed_at.is_none());
        assert!(loaded.notes.contains("almost"));
        assert_eq!(reopened.counts()["in_progress"], 1);
        reopened
            .attach_run(&item.id, "cw-1", "ses-1", Some("review"))
            .unwrap();
        assert_eq!(
            reopened.get(&item.id).unwrap().cowork_run_id.as_deref(),
            Some("cw-1")
        );
        assert!(reopened
            .create("", "", "", "", None, None, None, "")
            .is_err());
        reopened.delete(&item.id).unwrap();
        assert!(reopened.list().is_empty());
    }
}
