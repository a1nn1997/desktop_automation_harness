//! Named agent presets (role, model, permission, system prompt) shared by the
//! desktop UI, CLI tools and forked subagents. Persisted in
//! `<data_dir>/agent_presets.json`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, opt_bool, opt_str, req_str, ToolRegistry};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Optional model override for chat/forks using this preset.
    pub model: Option<String>,
    /// Optional subagent role name passed to external fork commands.
    pub agent: Option<String>,
    /// Permission label shown in the UI: Workspace Write / Read Only / Ask Every Time.
    pub permission: String,
    /// Extra system instructions applied when this preset is active or used to fork.
    pub system_prompt: String,
}

impl Default for AgentPreset {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            model: None,
            agent: None,
            permission: "Workspace Write".into(),
            system_prompt: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct PresetFile {
    presets: Vec<AgentPreset>,
    active_id: Option<String>,
}

impl Default for PresetFile {
    fn default() -> Self {
        Self {
            presets: Vec::new(),
            active_id: None,
        }
    }
}

pub struct AgentPresetStore {
    path: PathBuf,
    state: RwLock<PresetFile>,
}

fn default_presets() -> Vec<AgentPreset> {
    let mk = |id: &str, name: &str, desc: &str, agent_prompt: &str| AgentPreset {
        id: id.to_string(),
        name: name.to_string(),
        description: desc.to_string(),
        model: None,
        agent: None,
        permission: "Workspace Write".into(),
        system_prompt: agent_prompt.to_string(),
    };
    vec![
        mk(
            "full-harness",
            "Full Harness",
            "Default agent with every enabled tool, skill and MCP server.",
            "",
        ),
        mk(
            "code-reviewer",
            "Code Reviewer",
            "Focused correctness and maintainability review of changes.",
            "You are a senior code reviewer. Inspect the relevant files and diffs carefully, then report concrete bugs, risks, edge cases and missing tests with file paths and suggested fixes. Be concise and specific; say explicitly when no issues are found.",
        ),
        mk(
            "security-auditor",
            "Security Auditor",
            "Threat-focused audit of changes and configuration.",
            "You are a security auditor. Look for injection, path traversal, secret exposure, unsafe shell usage, authentication/authorization gaps and dependency risks. Report each finding with severity, affected file/line, impact and a suggested fix.",
        ),
        mk(
            "researcher",
            "Researcher",
            "Evidence-driven exploration using web and workspace tools.",
            "You are a thorough researcher. Gather evidence from the workspace and web tools, cite sources with URLs or file paths, distinguish facts from assumptions, and end with a short actionable summary.",
        ),
        mk(
            "test-engineer",
            "Test Engineer",
            "Designs and runs focused tests for changed behavior.",
            "You are a test engineer. Identify untested behavior, write focused deterministic tests, run them, and report exactly which commands you executed and their results.",
        ),
        mk(
            "plan-architect",
            "Plan Architect",
            "Produces an implementation plan before editing files.",
            "You are a software architect. Do not edit files yet. Inspect the codebase, list assumptions and tradeoffs, then produce a step-by-step implementation plan with file paths, risks and verification steps.",
        ),
    ]
}

impl AgentPresetStore {
    pub fn open(data_dir: &Path) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        let path = data_dir.join("agent_presets.json");
        let mut state = if let Ok(text) = std::fs::read_to_string(&path) {
            serde_json::from_str::<PresetFile>(&text)
                .with_context(|| format!("parsing {}", path.display()))?
        } else {
            PresetFile::default()
        };
        if state.presets.is_empty() {
            state.presets = default_presets();
            state.active_id = Some("full-harness".into());
        }
        if state.active_id.is_none() {
            state.active_id = state.presets.first().map(|p| p.id.clone());
        }
        let store = Arc::new(Self {
            path,
            state: RwLock::new(state),
        });
        store.save()?;
        Ok(store)
    }

    fn save(&self) -> Result<()> {
        let state = self
            .state
            .read()
            .expect("agent preset state poisoned")
            .clone();
        self.save_state(&state)
    }

    fn save_state(&self, state: &PresetFile) -> Result<()> {
        crate::task_state::save_json(&self.path, state)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn reload(&self) -> Result<()> {
        if let Ok(text) = std::fs::read_to_string(&self.path) {
            let state = serde_json::from_str::<PresetFile>(&text)
                .with_context(|| format!("parsing {}", self.path.display()))?;
            *self.state.write().expect("agent preset state poisoned") = state;
        }
        Ok(())
    }

    pub fn list(&self) -> Vec<AgentPreset> {
        let _ = self.reload();
        self.state
            .read()
            .expect("agent preset state poisoned")
            .presets
            .clone()
    }

    pub fn active_id(&self) -> Option<String> {
        let _ = self.reload();
        self.state
            .read()
            .expect("agent preset state poisoned")
            .active_id
            .clone()
    }

    pub fn active(&self) -> Option<AgentPreset> {
        let _ = self.reload();
        let state = self.state.read().expect("agent preset state poisoned");
        let id = state.active_id.as_ref()?;
        state.presets.iter().find(|p| &p.id == id).cloned()
    }

    pub fn get(&self, id_or_name: &str) -> Option<AgentPreset> {
        let _ = self.reload();
        let state = self.state.read().expect("agent preset state poisoned");
        state
            .presets
            .iter()
            .find(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .cloned()
    }

    pub fn set_active(&self, id_or_name: &str) -> Result<AgentPreset> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut state = self.state.write().expect("agent preset state poisoned");
        let preset = state
            .presets
            .iter()
            .find(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .cloned()
            .ok_or_else(|| anyhow!("unknown agent preset `{id_or_name}`"))?;
        state.active_id = Some(preset.id.clone());
        let cloned = state.clone();
        drop(state);
        self.save_state(&cloned)?;
        Ok(preset)
    }

    pub fn create(
        &self,
        name: &str,
        description: &str,
        model: Option<&str>,
        agent: Option<&str>,
        permission: &str,
        system_prompt: &str,
    ) -> Result<AgentPreset> {
        let name = name.trim();
        if name.is_empty() {
            bail!("preset name must not be empty");
        }
        if name.chars().count() > 80 {
            bail!("preset name must be at most 80 characters");
        }
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut state = self.state.write().expect("agent preset state poisoned");
        if state
            .presets
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(name))
        {
            bail!("an agent preset named `{name}` already exists");
        }
        let id = format!("preset-{}", &Uuid::new_v4().to_string()[..8]);
        let preset = AgentPreset {
            id,
            name: name.to_string(),
            description: description.trim().to_string(),
            model: model
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            agent: agent
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            permission: normalize_permission(permission),
            system_prompt: system_prompt.trim().to_string(),
        };
        state.presets.push(preset.clone());
        let cloned = state.clone();
        drop(state);
        self.save_state(&cloned)?;
        Ok(preset)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        id_or_name: &str,
        name: Option<&str>,
        description: Option<&str>,
        model: Option<&str>,
        clear_model: bool,
        agent: Option<&str>,
        permission: Option<&str>,
        system_prompt: Option<&str>,
    ) -> Result<AgentPreset> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut state = self.state.write().expect("agent preset state poisoned");
        let idx = state
            .presets
            .iter()
            .position(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .ok_or_else(|| anyhow!("unknown agent preset `{id_or_name}`"))?;
        if let Some(new_name) = name.map(str::trim).filter(|n| !n.is_empty()) {
            if state
                .presets
                .iter()
                .enumerate()
                .any(|(i, p)| i != idx && p.name.eq_ignore_ascii_case(new_name))
            {
                bail!("an agent preset named `{new_name}` already exists");
            }
            state.presets[idx].name = new_name.chars().take(80).collect();
        }
        if let Some(desc) = description {
            state.presets[idx].description = desc.trim().to_string();
        }
        if clear_model {
            state.presets[idx].model = None;
        } else if let Some(model) = model {
            state.presets[idx].model = if model.trim().is_empty() {
                None
            } else {
                Some(model.trim().to_string())
            };
        }
        if let Some(agent) = agent {
            state.presets[idx].agent = if agent.trim().is_empty() {
                None
            } else {
                Some(agent.trim().to_string())
            };
        }
        if let Some(perm) = permission {
            state.presets[idx].permission = normalize_permission(perm);
        }
        if let Some(prompt) = system_prompt {
            state.presets[idx].system_prompt = prompt.trim().to_string();
        }
        let preset = state.presets[idx].clone();
        let cloned = state.clone();
        drop(state);
        self.save_state(&cloned)?;
        Ok(preset)
    }

    pub fn delete(&self, id_or_name: &str) -> Result<AgentPreset> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let mut state = self.state.write().expect("agent preset state poisoned");
        let idx = state
            .presets
            .iter()
            .position(|p| p.id == id_or_name || p.name.eq_ignore_ascii_case(id_or_name))
            .ok_or_else(|| anyhow!("unknown agent preset `{id_or_name}`"))?;
        let removed = state.presets.remove(idx);
        if state.active_id.as_deref() == Some(removed.id.as_str()) {
            state.active_id = state.presets.first().map(|p| p.id.clone());
        }
        let cloned = state.clone();
        drop(state);
        self.save_state(&cloned)?;
        Ok(removed)
    }

    pub fn to_view(&self, preset: &AgentPreset) -> Value {
        let mut value = serde_json::to_value(preset).unwrap_or_else(|_| json!({}));
        if let Some(obj) = value.as_object_mut() {
            obj.insert(
                "active".into(),
                json!(self.active_id().as_deref() == Some(preset.id.as_str())),
            );
        }
        value
    }
}

fn normalize_permission(permission: &str) -> String {
    match permission
        .trim()
        .to_ascii_lowercase()
        .replace(['-', '_', ' '], "")
        .as_str()
    {
        "readonly" | "read" | "ro" => "Read Only".into(),
        "askeverytime" | "ask" | "default" => "Ask Every Time".into(),
        _ => "Workspace Write".into(),
    }
}

/// Register the `agent_preset` management tool so CLI/agents can list and edit
/// presets (the desktop UI shares the same persisted store).
pub fn register_tools(registry: &Arc<ToolRegistry>, store: Arc<AgentPresetStore>) {
    registry.register_fn(
        "agent_preset",
        "List, inspect, create, update, delete or activate named agent presets (role prompt, model, permission, subagent role) shared with the desktop UI.",
        object_schema(
            json!({
                "action": {
                    "type": "string",
                    "enum": ["list", "get", "create", "update", "delete", "set_active", "active"],
                    "description": "Preset operation."
                },
                "id": {"type": "string", "description": "Preset id or name for get/update/delete/set_active."},
                "name": {"type": "string", "description": "Preset display name for create/update."},
                "description": {"type": "string"},
                "model": {"type": "string", "description": "Optional model override."},
                "clear_model": {"type": "boolean", "description": "For update: remove the preset model override."},
                "agent": {"type": "string", "description": "Optional subagent role override."},
                "permission": {"type": "string", "description": "Workspace Write, Read Only or Ask Every Time."},
                "system_prompt": {"type": "string", "description": "Role instructions prepended when this preset is active or used for forks."}
            }),
            &["action"],
        ),
        move |args| {
            let store = store.clone();
            async move {
                let action = req_str(&args, "action")?.trim().to_ascii_lowercase();
                match action.as_str() {
                    "list" => {
                        let active = store.active_id();
                        let rows: Vec<Value> = store.list().iter().map(|p| store.to_view(p)).collect();
                        Ok(CallToolResult::json(&json!({"active_id": active, "presets": rows})))
                    }
                    "active" => match store.active() {
                        Some(p) => Ok(CallToolResult::json(&store.to_view(&p))),
                        None => Ok(CallToolResult::json(&json!({"preset": null}))),
                    },
                    "get" => {
                        let id = req_str(&args, "id")?;
                        let p = store.get(id).ok_or_else(|| anyhow!("unknown agent preset `{id}`"))?;
                        Ok(CallToolResult::json(&store.to_view(&p)))
                    }
                    "create" => {
                        let name = req_str(&args, "name")?;
                        let p = store.create(
                            name,
                            opt_str(&args, "description").unwrap_or(""),
                            opt_str(&args, "model"),
                            opt_str(&args, "agent"),
                            opt_str(&args, "permission").unwrap_or("Workspace Write"),
                            opt_str(&args, "system_prompt").unwrap_or(""),
                        )?;
                        Ok(CallToolResult::json(&store.to_view(&p)))
                    }
                    "update" => {
                        let id = req_str(&args, "id")?;
                        let clear_model = opt_bool(&args, "clear_model")?.unwrap_or(false);
                        let p = store.update(
                            id,
                            opt_str(&args, "name"),
                            opt_str(&args, "description"),
                            opt_str(&args, "model"),
                            clear_model,
                            opt_str(&args, "agent"),
                            opt_str(&args, "permission"),
                            opt_str(&args, "system_prompt"),
                        )?;
                        Ok(CallToolResult::json(&store.to_view(&p)))
                    }
                    "delete" => {
                        let id = req_str(&args, "id")?;
                        let removed = store.delete(id)?;
                        Ok(CallToolResult::json(&json!({"deleted": removed.id, "name": removed.name})))
                    }
                    "set_active" => {
                        let id = req_str(&args, "id")?;
                        let p = store.set_active(id)?;
                        Ok(CallToolResult::json(&store.to_view(&p)))
                    }
                    other => bail!("unknown agent_preset action `{other}`"),
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_crud_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let store = AgentPresetStore::open(dir.path()).unwrap();
        assert!(store.list().len() >= 5);
        assert_eq!(store.active_id().as_deref(), Some("full-harness"));
        let created = store
            .create(
                "Docs Writer",
                "Write docs",
                Some("qwen3.5:4b"),
                Some("plan"),
                "Read Only",
                "Be clear.",
            )
            .unwrap();
        assert_eq!(created.permission, "Read Only");
        store.set_active("Docs Writer").unwrap();
        assert_eq!(store.active().unwrap().model.as_deref(), Some("qwen3.5:4b"));
        store
            .update(
                &created.id,
                Some("Docs"),
                None,
                Some(""),
                false,
                None,
                Some("Workspace Write"),
                None,
            )
            .unwrap();
        let updated = store.get("Docs").unwrap();
        assert_eq!(updated.model, None);
        assert_eq!(updated.permission, "Workspace Write");
        store.delete("Docs").unwrap();
        assert!(store.get("Docs").is_none());
        let reopened = AgentPresetStore::open(dir.path()).unwrap();
        assert!(!reopened.list().iter().any(|p| p.name == "Docs"));
    }
}
