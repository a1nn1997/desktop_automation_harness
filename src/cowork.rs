//! Co-work: autonomous agents that work alongside the user across every app in
//! Ann Harness (Chat, Code, Projects, Work, Design, Automation, Research and
//! Connectors). Runs and steps persist in `<data_dir>/cowork.json` and are
//! surfaced in the desktop Co-work tab.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, opt_str, req_str, truncate_chars, ToolRegistry};

pub fn app_catalog() -> Vec<Value> {
    vec![
        json!({
            "id": "chat",
            "title": "Chat",
            "description": "General co-work: research, write, analyze and summarize with the full tool loop.",
            "starter": "Audit the current workspace and summarize what it does, how it is structured and the top three improvements you would make."
        }),
        json!({
            "id": "code",
            "title": "Code",
            "description": "Autonomous coding: inspect files, implement changes, run builds/tests and verify.",
            "starter": "Inspect this repository, fix the highest-impact bug or missing test you can find, run the relevant checks and summarize the diff."
        }),
        json!({
            "id": "projects",
            "title": "Projects",
            "description": "Organize project knowledge, instructions and files using project_manager.",
            "starter": "Review the workspace and propose a project structure with custom instructions and the most important knowledge files."
        }),
        json!({
            "id": "work",
            "title": "Work",
            "description": "Break goals into work items, track status and notes using work_manager.",
            "starter": "Turn the current TODO comments and open tasks into prioritized work items and update their status as you make progress."
        }),
        json!({
            "id": "design",
            "title": "Design",
            "description": "Create and refine Design Studio artifacts (landing pages, dashboards, slides, components).",
            "starter": "Create a polished landing page design for this project using design_manager with kind=landing, then verify the preview HTML."
        }),
        json!({
            "id": "automation",
            "title": "Automation",
            "description": "Create, edit and run scheduled workflows with schedule_* tools.",
            "starter": "Propose and create two useful automation workflows for this workspace (for example a daily brief and a dependency check) and verify they were scheduled."
        }),
        json!({
            "id": "research",
            "title": "Research",
            "description": "Gather web and workspace evidence, verify sources and deliver cited findings.",
            "starter": "Research the main technology choices in this repository, compare alternatives with cited sources and recommend next steps."
        }),
        json!({
            "id": "connectors",
            "title": "Connectors",
            "description": "Work across installed MCP connectors, plugins, skills and filesystem tools.",
            "starter": "List the connected MCP servers and available skills, test one useful capability end to end and document how to use it."
        }),
    ]
}

pub fn app_title(app: &str) -> String {
    app_catalog()
        .into_iter()
        .find(|a| a["id"].as_str() == Some(app))
        .and_then(|a| a["title"].as_str().map(str::to_string))
        .unwrap_or_else(|| "Chat".into())
}

pub fn app_instructions(app: &str) -> &'static str {
    match app {
        "code" => "Focus on the workspace repository: read files before editing, make minimal correct changes, run build/tests/lint commands to verify, and report changed files plus verification output.",
        "projects" => "Use project_manager to create or update projects, instructions and knowledge files. Keep project context concise, reusable by future chats and grounded in the actual workspace.",
        "work" => "Use work_manager to create and update work items (backlog, in_progress, review, done), add concrete notes and keep statuses accurate as you complete parts of the goal.",
        "design" => "Use design_manager to create or update visual designs (kinds: landing, dashboard, mobile, pricing, slide, component; styles: minimal, editorial, bold, glass, dark). Verify the generated HTML/preview file and choose a coherent palette and copy.",
        "automation" => "Use schedule_create / schedule_edit / schedule_list / schedule_run_now to set up recurring prompts or tools. Verify the schedule and next run time.",
        "research" => "Use web_search and web_fetch when external facts help, cross-check important claims, cite URLs or file paths, and clearly separate facts from assumptions.",
        "connectors" => "Use mcp_connector, list_mcp_resources/read_mcp_resource, plugin_manager, the skills catalog and filesystem tools to work across every connected app and service. Report which connectors/skills you used.",
        "chat" => "Use every relevant tool available (filesystem, shell, web, skills, plugins, projects, work, design, automation, connectors) and keep the workspace as the source of truth.",
        other => {
            let _ = other;
            "Work autonomously with the full tool set and report concrete artifacts and verification."
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CoworkStep {
    pub at: Option<DateTime<Utc>>,
    pub kind: String,
    pub tool: Option<String>,
    pub summary: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CoworkRun {
    pub id: String,
    pub title: String,
    pub goal: String,
    /// App blueprint: chat | code | projects | work | design | automation | research | connectors
    pub app: String,
    pub project_id: Option<String>,
    pub work_item_id: Option<String>,
    /// running | completed | failed | cancelled
    pub status: String,
    pub model: Option<String>,
    pub preset_id: Option<String>,
    pub session_id: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub result: String,
    pub error: Option<String>,
    pub steps: Vec<CoworkStep>,
}

impl Default for CoworkRun {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            id: String::new(),
            title: String::new(),
            goal: String::new(),
            app: "chat".into(),
            project_id: None,
            work_item_id: None,
            status: "running".into(),
            model: None,
            preset_id: None,
            session_id: String::new(),
            created_at: now,
            updated_at: now,
            finished_at: None,
            result: String::new(),
            error: None,
            steps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    runs: Vec<CoworkRun>,
}

pub struct CoworkStore {
    path: PathBuf,
    runs: RwLock<Vec<CoworkRun>>,
}

impl CoworkStore {
    pub fn open(data_dir: &Path) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        let path = data_dir.join("cowork.json");
        let runs = if let Ok(text) = std::fs::read_to_string(&path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", path.display()))?
                .runs
        } else {
            Vec::new()
        };
        Ok(Arc::new(Self {
            path,
            runs: RwLock::new(runs),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn save_with(&self, runs: &[CoworkRun]) -> Result<()> {
        let body = serde_json::to_string_pretty(&StoreFile {
            runs: runs.to_vec(),
        })?;
        crate::task_state::write_text_atomic(&self.path, &body)
    }

    fn reload(&self) -> Result<()> {
        let runs = if let Ok(text) = std::fs::read_to_string(&self.path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", self.path.display()))?
                .runs
        } else {
            Vec::new()
        };
        *self.runs.write().expect("cowork runs poisoned") = runs;
        Ok(())
    }

    pub fn list(&self) -> Vec<CoworkRun> {
        let _ = self.reload();
        let mut rows = self.runs.read().expect("cowork runs poisoned").clone();
        rows.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        rows
    }

    pub fn get(&self, id: &str) -> Option<CoworkRun> {
        let _ = self.reload();
        self.runs
            .read()
            .expect("cowork runs poisoned")
            .iter()
            .find(|r| r.id == id)
            .cloned()
    }

    pub fn create(
        &self,
        title: &str,
        goal: &str,
        app: &str,
        project_id: Option<&str>,
        work_item_id: Option<&str>,
        model: Option<&str>,
        preset_id: Option<&str>,
    ) -> Result<CoworkRun> {
        let goal = goal.trim();
        if goal.is_empty() {
            bail!("co-work goal must not be empty");
        }
        let title = if title.trim().is_empty() {
            goal.lines()
                .next()
                .unwrap_or("Co-work run")
                .chars()
                .take(80)
                .collect::<String>()
        } else {
            title.trim().chars().take(120).collect::<String>()
        };
        let app = app.trim().to_ascii_lowercase();
        let app = if app_catalog()
            .iter()
            .any(|a| a["id"].as_str() == Some(app.as_str()))
        {
            app
        } else {
            "chat".to_string()
        };
        let now = Utc::now();
        let run = CoworkRun {
            id: format!("cw-{}", &Uuid::new_v4().to_string()[..8]),
            title,
            goal: goal.to_string(),
            app,
            project_id: project_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            work_item_id: work_item_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            model: model
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            preset_id: preset_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            status: "running".into(),
            session_id: String::new(),
            created_at: now,
            updated_at: now,
            ..Default::default()
        };
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut runs = self.runs.write().expect("cowork runs poisoned");
        runs.push(run.clone());
        runs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        let cloned = runs.clone();
        drop(runs);
        self.save_with(&cloned)?;
        Ok(run)
    }

    pub fn set_session(&self, id: &str, session_id: &str) -> Result<()> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut runs = self.runs.write().expect("cowork runs poisoned");
        if let Some(run) = runs.iter_mut().find(|r| r.id == id) {
            run.session_id = session_id.to_string();
            run.updated_at = Utc::now();
        }
        let cloned = runs.clone();
        drop(runs);
        self.save_with(&cloned)
    }

    pub fn append_step(
        &self,
        id: &str,
        kind: &str,
        tool: Option<&str>,
        summary: &str,
        detail: &str,
    ) -> Result<()> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut runs = self.runs.write().expect("cowork runs poisoned");
        if let Some(run) = runs.iter_mut().find(|r| r.id == id) {
            run.steps.push(CoworkStep {
                at: Some(Utc::now()),
                kind: kind.to_string(),
                tool: tool.map(str::to_string),
                summary: truncate_chars(summary, 500),
                detail: truncate_chars(detail, 4_000),
            });
            if run.steps.len() > 300 {
                let drop_n = run.steps.len() - 300;
                run.steps.drain(..drop_n);
            }
            run.updated_at = Utc::now();
        }
        let cloned = runs.clone();
        drop(runs);
        self.save_with(&cloned)
    }

    pub fn finish(&self, id: &str, status: &str, result: &str, error: Option<&str>) -> Result<()> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut runs = self.runs.write().expect("cowork runs poisoned");
        if let Some(run) = runs.iter_mut().find(|r| r.id == id) {
            run.status = match status {
                "completed" | "failed" | "cancelled" => status.to_string(),
                _ => "completed".to_string(),
            };
            run.result = result.trim().to_string();
            run.error = error.map(|e| truncate_chars(e, 1_000));
            run.finished_at = Some(Utc::now());
            run.updated_at = Utc::now();
        }
        let cloned = runs.clone();
        drop(runs);
        self.save_with(&cloned)
    }

    pub fn delete(&self, id: &str) -> Result<CoworkRun> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut runs = self.runs.write().expect("cowork runs poisoned");
        let idx = runs
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| anyhow!("unknown co-work run `{id}`"))?;
        let removed = runs.remove(idx);
        let cloned = runs.clone();
        drop(runs);
        self.save_with(&cloned)?;
        Ok(removed)
    }

    pub fn to_view(&self, run: &CoworkRun) -> Value {
        json!({
            "id": run.id,
            "title": run.title,
            "goal": run.goal,
            "app": run.app,
            "app_title": app_title(&run.app),
            "project_id": run.project_id,
            "work_item_id": run.work_item_id,
            "status": run.status,
            "model": run.model,
            "preset_id": run.preset_id,
            "session_id": run.session_id,
            "created_at": run.created_at,
            "updated_at": run.updated_at,
            "finished_at": run.finished_at,
            "result": run.result,
            "error": run.error,
            "steps": run.steps,
        })
    }
}

/// Build the autonomous prompt delivered to the co-work agent.
pub fn build_run_prompt(
    run: &CoworkRun,
    preset_name: Option<&str>,
    preset_prompt: &str,
    project_context: &str,
    work_context: &str,
) -> String {
    let title = app_title(&run.app);
    let app_instr = app_instructions(&run.app);
    let mut out = String::new();
    out.push_str(&format!(
        "You are acting as an autonomous co-work agent inside Ann Harness, working alongside the user across every installed app, tool, connector, skill, project, work item and Design Studio artifact.\n\n## Co-work app: {title}\n{app_instr}\n\n## Autonomy contract\n- Work autonomously until the goal is complete or you hit a concrete blocker; avoid unnecessary clarifying questions.\n- Plan, use tools to inspect the workspace and gather facts, perform the changes safely, then verify results (run builds/tests or inspect generated files).\n- Prefer concrete artifacts: files, projects, work items, designs, automations or connector changes.\n- Finish with a concise deliverable summary: what you did, artifacts/paths, verification performed and remaining follow-ups.\n"
    ));
    if let Some(name) = preset_name.filter(|n| !n.trim().is_empty()) {
        out.push_str(&format!("\n## Agent preset: {name}\n"));
        if !preset_prompt.trim().is_empty() {
            out.push_str(preset_prompt.trim());
            out.push('\n');
        }
    }
    if !project_context.trim().is_empty() {
        out.push_str("\n");
        out.push_str(project_context.trim());
        out.push('\n');
    }
    if !work_context.trim().is_empty() {
        out.push_str("\n");
        out.push_str(work_context.trim());
        out.push('\n');
    }
    out.push_str(&format!("\n## Goal\n{}\n", run.title));
    if run.goal.trim() != run.title.trim() {
        out.push_str(&run.goal);
        out.push('\n');
    }
    out.push_str(
        "\nStart now. Use tools as needed and report your final deliverable at the end.\n",
    );
    out
}

pub fn register_tools(registry: &Arc<ToolRegistry>, store: Arc<CoworkStore>) {
    registry.register_fn(
        "cowork_manager",
        "Inspect co-work autonomous runs shared with the desktop Co-work tab: list, get, apps (available app blueprints + starter prompts), delete or finish. Runs are persisted in cowork.json.",
        object_schema(
            json!({
                "action": {"type": "string", "enum": ["list", "get", "apps", "delete", "finish"], "description": "Operation."},
                "id": {"type": "string", "description": "Co-work run id for get/delete/finish."},
                "status": {"type": "string", "enum": ["completed", "failed", "cancelled"], "description": "Final status for finish."},
                "result": {"type": "string", "description": "Result summary for finish."},
                "error": {"type": "string"}
            }),
            &["action"],
        ),
        move |args| {
            let store = store.clone();
            async move {
                let action = req_str(&args, "action")?.trim().to_ascii_lowercase();
                match action.as_str() {
                    "list" | "apps" => {
                        if action == "apps" {
                            return Ok(CallToolResult::json(&json!({"apps": app_catalog()})));
                        }
                        Ok(CallToolResult::json(&json!({
                            "runs": store.list().iter().map(|r| store.to_view(r)).collect::<Vec<_>>()
                        })))
                    }
                    "get" => {
                        let id = req_str(&args, "id")?;
                        let run = store.get(id).ok_or_else(|| anyhow!("unknown co-work run `{id}`"))?;
                        Ok(CallToolResult::json(&store.to_view(&run)))
                    }
                    "delete" => {
                        let id = req_str(&args, "id")?;
                        let removed = store.delete(id)?;
                        Ok(CallToolResult::json(&json!({"deleted": removed.id, "title": removed.title})))
                    }
                    "finish" => {
                        let id = req_str(&args, "id")?;
                        let status = opt_str(&args, "status").unwrap_or("completed");
                        let result = opt_str(&args, "result").unwrap_or("");
                        store.finish(id, status, result, opt_str(&args, "error"))?;
                        let run = store.get(id).ok_or_else(|| anyhow!("unknown co-work run `{id}`"))?;
                        Ok(CallToolResult::json(&store.to_view(&run)))
                    }
                    other => bail!("unknown cowork_manager action `{other}`"),
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cowork_runs_persist_and_build_prompts() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoworkStore::open(dir.path()).unwrap();
        let run = store
            .create(
                "Design launch page",
                "Create a landing page for the launch",
                "design",
                Some("prj-1"),
                Some("work-1"),
                Some("qwen3.5:4b"),
                None,
            )
            .unwrap();
        assert!(store
            .create("", "", "chat", None, None, None, None)
            .is_err());
        store.set_session(&run.id, "ses-1").unwrap();
        store
            .append_step(
                &run.id,
                "tool",
                Some("design_manager"),
                "created design",
                "dsn-1",
            )
            .unwrap();
        let prompt = build_run_prompt(
            &run,
            Some("Designer"),
            "Be bold.",
            "# Project: Launch",
            "# Work item: Page",
        );
        assert!(prompt.contains("Co-work app: Design"));
        assert!(prompt.contains("Be bold."));
        assert!(prompt.contains("# Project: Launch"));
        assert!(prompt.contains("Create a landing page"));
        store
            .finish(&run.id, "completed", "Created design", None)
            .unwrap();
        let reopened = CoworkStore::open(dir.path()).unwrap();
        let loaded = reopened.get(&run.id).unwrap();
        assert_eq!(loaded.status, "completed");
        assert_eq!(loaded.result, "Created design");
        assert_eq!(loaded.steps.len(), 1);
        assert_eq!(loaded.session_id, "ses-1");
        let row = reopened.to_view(&loaded);
        assert_eq!(row["app_title"], "Design");
        assert!(app_catalog().len() >= 8);
        assert!(!app_instructions("code").is_empty());
        reopened.delete(&run.id).unwrap();
        assert!(reopened.list().is_empty());
    }
}
