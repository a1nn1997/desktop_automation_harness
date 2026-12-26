//! Projects (OpenAI / Claude style): named workspaces with custom instructions,
//! knowledge files, pinned state and associated chat sessions. Shared by the
//! desktop Projects tab / Co-work runs and the `project_manager` tool.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, opt_bool, opt_str, req_str, truncate_chars, ToolRegistry};

fn default_color() -> String {
    "#ff5a1f".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectFile {
    pub id: String,
    pub name: String,
    pub content: String,
    pub path: Option<String>,
    pub added_at: DateTime<Utc>,
}

impl Default for ProjectFile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            content: String::new(),
            path: None,
            added_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Custom instructions injected into chats and autonomous co-work runs.
    pub instructions: String,
    pub files: Vec<ProjectFile>,
    pub session_ids: Vec<String>,
    pub pinned: bool,
    pub color: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Default for Project {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            instructions: String::new(),
            files: Vec::new(),
            session_ids: Vec::new(),
            pinned: false,
            color: default_color(),
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    projects: Vec<Project>,
}

pub struct ProjectStore {
    path: PathBuf,
    projects: RwLock<Vec<Project>>,
}

impl ProjectStore {
    pub fn open(data_dir: &Path) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        let path = data_dir.join("projects.json");
        let projects = if let Ok(text) = std::fs::read_to_string(&path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", path.display()))?
                .projects
        } else {
            Vec::new()
        };
        Ok(Arc::new(Self {
            path,
            projects: RwLock::new(projects),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn reload(&self) -> Result<()> {
        let projects = if let Ok(text) = std::fs::read_to_string(&self.path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", self.path.display()))?
                .projects
        } else {
            Vec::new()
        };
        *self.projects.write().expect("projects poisoned") = projects;
        Ok(())
    }

    pub fn list(&self) -> Vec<Project> {
        let _ = self.reload();
        let mut rows = self.projects.read().expect("projects poisoned").clone();
        rows.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        rows
    }

    pub fn get(&self, id_or_name: &str) -> Option<Project> {
        let _ = self.reload();
        let q = id_or_name.trim();
        let projects = self.projects.read().expect("projects poisoned");
        projects
            .iter()
            .find(|p| p.id == q)
            .or_else(|| projects.iter().find(|p| p.name.eq_ignore_ascii_case(q)))
            .cloned()
    }

    pub fn create(&self, name: &str, description: &str, instructions: &str) -> Result<Project> {
        let name = name.trim();
        if name.is_empty() {
            bail!("project name must not be empty");
        }
        if name.chars().count() > 80 {
            bail!("project name must be at most 80 characters");
        }
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut projects = self.projects.write().expect("projects poisoned");
        if projects.iter().any(|p| p.name.eq_ignore_ascii_case(name)) {
            bail!("a project named `{name}` already exists");
        }
        let now = Utc::now();
        let project = Project {
            id: format!("prj-{}", &Uuid::new_v4().to_string()[..8]),
            name: name.to_string(),
            description: description.trim().to_string(),
            instructions: instructions.trim().to_string(),
            pinned: false,
            color: default_color(),
            created_at: now,
            updated_at: now,
            ..Default::default()
        };
        projects.push(project.clone());
        let cloned = projects.clone();
        drop(projects);
        self.save_with(&cloned)?;
        Ok(project)
    }

    fn save_with(&self, projects: &[Project]) -> Result<()> {
        let body = serde_json::to_string_pretty(&StoreFile {
            projects: projects.to_vec(),
        })?;
        crate::task_state::write_text_atomic(&self.path, &body)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        id_or_name: &str,
        name: Option<&str>,
        description: Option<&str>,
        instructions: Option<&str>,
        pinned: Option<bool>,
        color: Option<&str>,
    ) -> Result<Project> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut projects = self.projects.write().expect("projects poisoned");
        let idx = projects
            .iter()
            .position(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .ok_or_else(|| anyhow!("unknown project `{id_or_name}`"))?;
        if let Some(new_name) = name.map(str::trim).filter(|n| !n.is_empty()) {
            if projects
                .iter()
                .enumerate()
                .any(|(i, p)| i != idx && p.name.eq_ignore_ascii_case(new_name))
            {
                bail!("a project named `{new_name}` already exists");
            }
            projects[idx].name = new_name.chars().take(80).collect();
        }
        if let Some(desc) = description {
            projects[idx].description = desc.trim().to_string();
        }
        if let Some(instr) = instructions {
            projects[idx].instructions = instr.trim().to_string();
        }
        if let Some(p) = pinned {
            projects[idx].pinned = p;
        }
        if let Some(c) = color.map(str::trim).filter(|c| !c.is_empty()) {
            projects[idx].color = c.chars().take(24).collect();
        }
        projects[idx].updated_at = Utc::now();
        let updated = projects[idx].clone();
        let cloned = projects.clone();
        drop(projects);
        self.save_with(&cloned)?;
        Ok(updated)
    }

    pub fn delete(&self, id_or_name: &str) -> Result<Project> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut projects = self.projects.write().expect("projects poisoned");
        let idx = projects
            .iter()
            .position(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .ok_or_else(|| anyhow!("unknown project `{id_or_name}`"))?;
        let removed = projects.remove(idx);
        let cloned = projects.clone();
        drop(projects);
        self.save_with(&cloned)?;
        Ok(removed)
    }

    pub fn add_file(
        &self,
        id_or_name: &str,
        name: &str,
        content: &str,
        path: Option<&str>,
    ) -> Result<ProjectFile> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut projects = self.projects.write().expect("projects poisoned");
        let idx = projects
            .iter()
            .position(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .ok_or_else(|| anyhow!("unknown project `{id_or_name}`"))?;
        let name = name.trim();
        let name = if name.is_empty() {
            path.and_then(|p| Path::new(p).file_name().and_then(|n| n.to_str()))
                .unwrap_or("untitled.md")
                .to_string()
        } else {
            name.chars().take(120).collect()
        };
        let file = ProjectFile {
            id: format!("file-{}", &Uuid::new_v4().to_string()[..8]),
            name: name.clone(),
            content: truncate_chars(content, 80_000),
            path: path.map(str::to_string),
            added_at: Utc::now(),
        };
        if let Some(existing) = projects[idx].files.iter_mut().find(|f| f.name == name) {
            existing.content = file.content.clone();
            existing.added_at = file.added_at;
            existing.path = file.path.clone();
        } else {
            projects[idx].files.push(file.clone());
        }
        projects[idx].updated_at = Utc::now();
        let cloned = projects.clone();
        drop(projects);
        self.save_with(&cloned)?;
        Ok(file)
    }

    pub fn remove_file(&self, id_or_name: &str, file: &str) -> Result<()> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut projects = self.projects.write().expect("projects poisoned");
        let idx = projects
            .iter()
            .position(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .ok_or_else(|| anyhow!("unknown project `{id_or_name}`"))?;
        let before = projects[idx].files.len();
        projects[idx]
            .files
            .retain(|f| f.id != file && !f.name.eq_ignore_ascii_case(file));
        if projects[idx].files.len() == before {
            bail!("project has no file `{file}`");
        }
        projects[idx].updated_at = Utc::now();
        let cloned = projects.clone();
        drop(projects);
        self.save_with(&cloned)?;
        Ok(())
    }

    pub fn attach_session(&self, id_or_name: &str, session_id: &str) -> Result<Project> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut projects = self.projects.write().expect("projects poisoned");
        let idx = projects
            .iter()
            .position(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .ok_or_else(|| anyhow!("unknown project `{id_or_name}`"))?;
        if !projects[idx].session_ids.iter().any(|s| s == session_id) {
            projects[idx].session_ids.push(session_id.to_string());
        }
        projects[idx].updated_at = Utc::now();
        let updated = projects[idx].clone();
        let cloned = projects.clone();
        drop(projects);
        self.save_with(&cloned)?;
        Ok(updated)
    }

    pub fn detach_session(&self, id_or_name: &str, session_id: &str) -> Result<Project> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut projects = self.projects.write().expect("projects poisoned");
        let idx = projects
            .iter()
            .position(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .ok_or_else(|| anyhow!("unknown project `{id_or_name}`"))?;
        projects[idx].session_ids.retain(|s| s != session_id);
        projects[idx].updated_at = Utc::now();
        let updated = projects[idx].clone();
        let cloned = projects.clone();
        drop(projects);
        self.save_with(&cloned)?;
        Ok(updated)
    }

    /// Project brief used to seed chats and co-work runs.
    pub fn context_prompt(&self, id_or_name: &str) -> String {
        let Some(project) = self.get(id_or_name) else {
            return String::new();
        };
        let mut out = format!("# Project: {}\n", project.name);
        if !project.description.trim().is_empty() {
            out.push_str(&project.description.trim());
            out.push('\n');
        }
        if !project.instructions.trim().is_empty() {
            out.push_str("\n## Project instructions\n");
            out.push_str(project.instructions.trim());
            out.push('\n');
        }
        if !project.files.is_empty() {
            out.push_str("\n## Project knowledge files\n");
            let mut budget = 28_000usize;
            for file in &project.files {
                let content = truncate_chars(file.content.trim(), 6_000);
                if content.len() > budget {
                    out.push_str(&format!(
                        "\n### {} (omitted: context budget reached)\n",
                        file.name
                    ));
                    continue;
                }
                budget -= content.len();
                out.push_str(&format!("\n### {}\n{}\n", file.name, content));
            }
        }
        out
    }

    pub fn to_view(&self, p: &Project) -> Value {
        json!({
            "id": p.id,
            "name": p.name,
            "description": p.description,
            "instructions": p.instructions,
            "pinned": p.pinned,
            "color": p.color,
            "files": p.files.iter().map(|f| json!({
                "id": f.id, "name": f.name, "path": f.path,
                "chars": f.content.chars().count(), "added_at": f.added_at,
            })).collect::<Vec<_>>(),
            "session_ids": p.session_ids,
            "created_at": p.created_at,
            "updated_at": p.updated_at,
        })
    }
}

pub fn register_tools(registry: &Arc<ToolRegistry>, store: Arc<ProjectStore>) {
    registry.register_fn(
        "project_manager",
        "Manage Projects (OpenAI/Claude style): list, get, create, update, delete, add/remove knowledge files, attach sessions or read project context. Projects share custom instructions and files with chats, co-work runs and other agents.",
        object_schema(
            json!({
                "action": {"type": "string", "enum": ["list", "get", "create", "update", "delete", "add_file", "remove_file", "attach_session", "detach_session", "context"], "description": "Operation."},
                "id": {"type": "string", "description": "Project id or name."},
                "name": {"type": "string", "description": "Project name for create/update; file name for add_file."},
                "description": {"type": "string"},
                "instructions": {"type": "string", "description": "Custom project instructions for chats and agents."},
                "pinned": {"type": "boolean"},
                "color": {"type": "string"},
                "content": {"type": "string", "description": "File content for add_file."},
                "path": {"type": "string", "description": "Optional source path for add_file."},
                "file": {"type": "string", "description": "File id or name for remove_file."},
                "session_id": {"type": "string", "description": "Session id for attach_session/detach_session."}
            }),
            &["action"],
        ),
        move |args| {
            let store = store.clone();
            async move {
                let action = req_str(&args, "action")?.trim().to_ascii_lowercase();
                match action.as_str() {
                    "list" => Ok(CallToolResult::json(&json!({
                        "projects": store.list().iter().map(|p| store.to_view(p)).collect::<Vec<_>>()
                    }))),
                    "get" => {
                        let id = req_str(&args, "id")?;
                        let p = store.get(id).ok_or_else(|| anyhow!("unknown project `{id}`"))?;
                        let mut view = store.to_view(&p);
                        if let Some(obj) = view.as_object_mut() {
                            obj.insert("files_detail".into(), serde_json::to_value(&p.files).unwrap_or(Value::Null));
                        }
                        Ok(CallToolResult::json(&view))
                    }
                    "create" => {
                        let name = req_str(&args, "name")?;
                        let p = store.create(
                            name,
                            opt_str(&args, "description").unwrap_or(""),
                            opt_str(&args, "instructions").unwrap_or(""),
                        )?;
                        Ok(CallToolResult::json(&store.to_view(&p)))
                    }
                    "update" => {
                        let id = req_str(&args, "id")?;
                        let p = store.update(
                            id,
                            opt_str(&args, "name"),
                            opt_str(&args, "description"),
                            opt_str(&args, "instructions"),
                            opt_bool(&args, "pinned")?,
                            opt_str(&args, "color"),
                        )?;
                        Ok(CallToolResult::json(&store.to_view(&p)))
                    }
                    "delete" => {
                        let id = req_str(&args, "id")?;
                        let removed = store.delete(id)?;
                        Ok(CallToolResult::json(&json!({"deleted": removed.id, "name": removed.name})))
                    }
                    "add_file" => {
                        let id = req_str(&args, "id")?;
                        let name = opt_str(&args, "name").unwrap_or("");
                        let content = opt_str(&args, "content").unwrap_or("");
                        let file = store.add_file(id, name, content, opt_str(&args, "path"))?;
                        Ok(CallToolResult::json(&file))
                    }
                    "remove_file" => {
                        let id = req_str(&args, "id")?;
                        let file = req_str(&args, "file")?;
                        store.remove_file(id, file)?;
                        Ok(CallToolResult::json(&json!({"removed": file})))
                    }
                    "attach_session" => {
                        let id = req_str(&args, "id")?;
                        let session_id = req_str(&args, "session_id")?;
                        let p = store.attach_session(id, session_id)?;
                        Ok(CallToolResult::json(&store.to_view(&p)))
                    }
                    "detach_session" => {
                        let id = req_str(&args, "id")?;
                        let session_id = req_str(&args, "session_id")?;
                        let p = store.detach_session(id, session_id)?;
                        Ok(CallToolResult::json(&store.to_view(&p)))
                    }
                    "context" => {
                        let id = req_str(&args, "id")?;
                        Ok(CallToolResult::json(&json!({"context": store.context_prompt(id)})))
                    }
                    other => bail!("unknown project_manager action `{other}`"),
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_crud_files_sessions_and_context() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(dir.path()).unwrap();
        let p = store
            .create("Launch", "Q4 launch", "Always write crisp copy.")
            .unwrap();
        assert!(store.create("launch", "", "").is_err());
        store
            .add_file(
                &p.id,
                "brief.md",
                "Positioning: local-first agent IDE.",
                None,
            )
            .unwrap();
        store.attach_session(&p.id, "ses-1").unwrap();
        let again = ProjectStore::open(dir.path()).unwrap();
        let loaded = again.get("Launch").unwrap();
        assert_eq!(loaded.files.len(), 1);
        assert_eq!(loaded.session_ids, vec!["ses-1".to_string()]);
        let ctx = again.context_prompt("Launch");
        assert!(ctx.contains("Always write crisp copy."));
        assert!(ctx.contains("local-first agent IDE"));
        again
            .update(
                "Launch",
                Some("Launch 2026"),
                None,
                Some("Be concise."),
                Some(true),
                None,
            )
            .unwrap();
        assert!(again.get("Launch 2026").unwrap().pinned);
        again.remove_file("Launch 2026", "brief.md").unwrap();
        assert!(again.get("Launch 2026").unwrap().files.is_empty());
        again.delete("Launch 2026").unwrap();
        assert!(again.list().is_empty());
    }
}
