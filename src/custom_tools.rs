//! User-defined "plug and play" tools. Each tool runs a shell command with
//! arguments exposed as `HARNESS_ARG_*` env vars and `HARNESS_TOOL_ARGS` JSON.
//! Definitions persist in `<data_dir>/custom_tools.json` and are shared by the
//! desktop Tools page, CLI/agents (via `custom_tool_manager`) and MCP clients.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const MAX_CUSTOM_TOOL_OUTPUT_BYTES: usize = 60_000;

async fn read_capped_shared(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    buf: Arc<std::sync::Mutex<Vec<u8>>>,
) {
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
                if guard.len() < MAX_CUSTOM_TOOL_OUTPUT_BYTES {
                    let take = (MAX_CUSTOM_TOOL_OUTPUT_BYTES - guard.len()).min(n);
                    guard.extend_from_slice(&chunk[..take]);
                }
            }
        }
    }
}

use crate::mcp::protocol::CallToolResult;
use crate::tools::{
    object_schema, opt_bool, opt_json, opt_str, opt_u64, req_str, truncate_chars, ToolRegistry,
};

fn default_schema() -> Value {
    json!({"type": "object", "properties": {}})
}

fn default_timeout() -> u64 {
    120
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomToolDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Shell command executed with `bash -c`.
    #[serde(default)]
    pub command: String,
    #[serde(default = "default_schema")]
    pub input_schema: Value,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    tools: Vec<CustomToolDef>,
}

pub struct CustomToolStore {
    path: PathBuf,
    workspace_root: PathBuf,
    tools: RwLock<Vec<CustomToolDef>>,
    registered: Mutex<Vec<String>>,
}

pub fn valid_custom_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        && !name.starts_with('-')
}

impl CustomToolStore {
    pub fn open(workspace_root: &PathBuf, data_dir: &std::path::Path) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        let path = data_dir.join("custom_tools.json");
        let tools = if let Ok(text) = std::fs::read_to_string(&path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", path.display()))?
                .tools
        } else {
            Vec::new()
        };
        Ok(Arc::new(Self {
            path,
            workspace_root: workspace_root.clone(),
            tools: RwLock::new(tools),
            registered: Mutex::new(Vec::new()),
        }))
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    fn reload(&self) -> Result<()> {
        let tools = if let Ok(text) = std::fs::read_to_string(&self.path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", self.path.display()))?
                .tools
        } else {
            Vec::new()
        };
        *self.tools.write().expect("custom tools poisoned") = tools;
        Ok(())
    }

    pub fn list(&self) -> Vec<CustomToolDef> {
        let _ = self.reload();
        self.tools.read().expect("custom tools poisoned").clone()
    }

    pub fn get(&self, name: &str) -> Option<CustomToolDef> {
        let _ = self.reload();
        self.tools
            .read()
            .expect("custom tools poisoned")
            .iter()
            .find(|t| t.name == name)
            .cloned()
    }

    pub fn is_custom(&self, name: &str) -> bool {
        let _ = self.reload();
        self.tools
            .read()
            .expect("custom tools poisoned")
            .iter()
            .any(|t| t.name == name)
    }

    fn save(&self) -> Result<()> {
        let tools = self.tools.read().expect("custom tools poisoned").clone();
        let body = serde_json::to_string_pretty(&StoreFile { tools })?;
        crate::task_state::write_text_atomic(&self.path, &body)
    }

    fn validate(def: &CustomToolDef) -> Result<()> {
        if !valid_custom_tool_name(&def.name) {
            bail!(
                "invalid custom tool name `{}` (use letters, digits, `_` or `-`, max 64 chars)",
                def.name
            );
        }
        if def.description.trim().is_empty() {
            bail!("tool description must not be empty");
        }
        if def.command.trim().is_empty() {
            bail!("tool command must not be empty (example: echo \"hello $HARNESS_ARG_NAME\")");
        }
        if !def.input_schema.is_object() {
            bail!("input_schema must be a JSON object (a JSON Schema)");
        }
        if def.timeout_secs == 0 || def.timeout_secs > 3600 {
            bail!("timeout_secs must be between 1 and 3600");
        }
        Ok(())
    }

    pub fn upsert(&self, def: CustomToolDef, registry: &ToolRegistry) -> Result<CustomToolDef> {
        let mut def = def;
        def.name = def.name.trim().to_string();
        def.description = def.description.trim().to_string();
        Self::validate(&def)?;
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        {
            let mut tools = self.tools.write().expect("custom tools poisoned");
            if let Some(existing) = tools.iter_mut().find(|t| t.name == def.name) {
                *existing = def.clone();
            } else {
                let registered = self
                    .registered
                    .lock()
                    .expect("custom registered poisoned")
                    .clone();
                if registry.contains(&def.name) && !registered.contains(&def.name) {
                    bail!(
                        "a built-in, plugin or connector tool named `{}` already exists",
                        def.name
                    );
                }
                tools.push(def.clone());
            }
        }
        self.save()?;
        drop(_lock);
        self.apply(registry)?;
        Ok(def)
    }

    pub fn delete(&self, name: &str, registry: &ToolRegistry) -> Result<CustomToolDef> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let removed = {
            let mut tools = self.tools.write().expect("custom tools poisoned");
            let idx = tools
                .iter()
                .position(|t| t.name == name)
                .ok_or_else(|| anyhow!("unknown custom tool `{name}`"))?;
            tools.remove(idx)
        };
        self.save()?;
        drop(_lock);
        self.apply(registry)?;
        Ok(removed)
    }

    pub fn set_enabled(
        &self,
        name: &str,
        enabled: bool,
        registry: &ToolRegistry,
    ) -> Result<CustomToolDef> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let updated = {
            let mut tools = self.tools.write().expect("custom tools poisoned");
            let tool = tools
                .iter_mut()
                .find(|t| t.name == name)
                .ok_or_else(|| anyhow!("unknown custom tool `{name}`"))?;
            tool.enabled = enabled;
            tool.clone()
        };
        self.save()?;
        drop(_lock);
        self.apply(registry)?;
        Ok(updated)
    }

    /// Re-register all custom tools: previously contributed names are removed
    /// first, then enabled definitions are registered.
    pub fn apply(&self, registry: &ToolRegistry) -> Result<()> {
        {
            let mut registered = self.registered.lock().expect("custom registered poisoned");
            for name in registered.iter() {
                registry.unregister(name);
            }
            registered.clear();
        }
        let workspace = self.workspace_root.clone();
        for def in self.list().into_iter().filter(|t| t.enabled) {
            if registry.contains(&def.name) {
                tracing::warn!(tool = %def.name, "custom tool name collides with an existing tool; skipping");
                continue;
            }
            let name = def.name.clone();
            let description = def.description.clone();
            let schema = def.input_schema.clone();
            let workspace = workspace.clone();
            let tool =
                crate::tools::FunctionTool::new(name.clone(), description, schema, move |args| {
                    let def = def.clone();
                    let workspace = workspace.clone();
                    async move { run_custom_tool(&def, &workspace, args).await }
                });
            registry.register_external(Arc::new(tool));
            self.registered
                .lock()
                .expect("custom registered poisoned")
                .push(name);
        }
        Ok(())
    }
}

async fn run_custom_tool(
    def: &CustomToolDef,
    workspace: &PathBuf,
    args: Value,
) -> Result<CallToolResult> {
    let args = if args.is_null() { json!({}) } else { args };
    let mut cmd = Command::new("bash");
    cmd.arg("-c")
        .arg(&def.command)
        .current_dir(workspace)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .env(
            "HARNESS_TOOL_ARGS",
            serde_json::to_string(&args).unwrap_or_else(|_| "{}".into()),
        )
        .env("HARNESS_WORKSPACE", workspace);
    if let Some(map) = args.as_object() {
        for (k, v) in map {
            let key: String = k
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_uppercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            let val = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            cmd.env(format!("HARNESS_ARG_{key}"), val);
        }
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let timeout = Duration::from_secs(def.timeout_secs.clamp(1, 3600));
    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning custom tool `{}`", def.name))?;
    let pid = child.id();
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let stdout_buf = Arc::new(std::sync::Mutex::new(Vec::new()));
    let stderr_buf = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut stdout_handle = tokio::spawn({
        let buf = stdout_buf.clone();
        async move {
            if let Some(out) = stdout.take() {
                read_capped_shared(out, buf).await;
            }
        }
    });
    let mut stderr_handle = tokio::spawn({
        let buf = stderr_buf.clone();
        async move {
            if let Some(err) = stderr.take() {
                read_capped_shared(err, buf).await;
            }
        }
    });
    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(res) => res.context("waiting for custom tool command")?,
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = pid {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            let _ = child.start_kill();
            stdout_handle.abort();
            stderr_handle.abort();
            bail!(
                "custom tool `{}` timed out after {}s and was killed",
                def.name,
                def.timeout_secs
            );
        }
    };
    // Let normal buffered output drain briefly; never wait for pipe EOF if a
    // background descendant keeps the handles open.
    let _ = tokio::time::timeout(Duration::from_millis(250), async {
        let _ = (&mut stdout_handle).await;
        let _ = (&mut stderr_handle).await;
    })
    .await;
    stdout_handle.abort();
    stderr_handle.abort();
    let stdout_bytes = stdout_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let stderr_bytes = stderr_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let stdout = String::from_utf8_lossy(&stdout_bytes);
    let stderr = String::from_utf8_lossy(&stderr_bytes);
    let code = status
        .code()
        .map(|c| c.to_string())
        .unwrap_or_else(|| "signal".into());
    let mut text = format!("exit code: {code}\n");
    if !stdout.is_empty() {
        text.push_str(&format!(
            "\n--- stdout ---\n{}\n",
            truncate_chars(stdout.trim_end(), 60_000)
        ));
    }
    if !stderr.is_empty() {
        text.push_str(&format!(
            "\n--- stderr ---\n{}\n",
            truncate_chars(stderr.trim_end(), 60_000)
        ));
    }
    let result = CallToolResult::text(text);
    Ok(if status.success() {
        result
    } else {
        CallToolResult {
            is_error: true,
            ..result
        }
    })
}

/// Register `custom_tool_manager` (CRUD shared with the desktop Tools page).
pub fn register_tools(registry: &Arc<ToolRegistry>, store: Arc<CustomToolStore>) {
    let weak = Arc::downgrade(registry);
    registry.register_fn(
        "custom_tool_manager",
        "Create, update, delete, enable/disable or list custom plug-and-play tools. A custom tool runs a shell command with HARNESS_TOOL_ARGS JSON and HARNESS_ARG_* environment variables. Shared with the desktop Tools page.",
        object_schema(
            json!({
                "action": {
                    "type": "string",
                    "enum": ["list", "get", "create", "update", "delete", "enable", "disable"],
                    "description": "Operation to perform."
                },
                "name": {"type": "string", "description": "Tool name for get/update/delete/enable/disable/create."},
                "description": {"type": "string", "description": "What the tool does (create/update)."},
                "command": {"type": "string", "description": "Shell command run with bash -c."},
                "input_schema": {"type": "object", "description": "JSON Schema object for tool arguments (defaults to an empty object schema)."},
                "timeout_secs": {"type": "integer", "description": "Command timeout in seconds (1-3600, default 120)."},
                "enabled": {"type": "boolean", "description": "Whether the tool is registered (default true)."}
            }),
            &["action"],
        ),
        move |args| {
            let store = store.clone();
            let weak = weak.clone();
            async move {
                let registry = weak
                    .upgrade()
                    .ok_or_else(|| anyhow!("tool registry is unavailable"))?;
                let action = req_str(&args, "action")?.trim().to_ascii_lowercase();
                match action.as_str() {
                    "list" => {
                        let tools: Vec<Value> = store
                            .list()
                            .into_iter()
                            .map(|t| serde_json::to_value(t).unwrap_or(Value::Null))
                            .collect();
                        Ok(CallToolResult::json(&json!({"tools": tools, "path": store.path()})))
                    }
                    "get" => {
                        let name = req_str(&args, "name")?;
                        let t = store.get(name).ok_or_else(|| anyhow!("unknown custom tool `{name}`"))?;
                        Ok(CallToolResult::json(&t))
                    }
                    "create" | "update" => {
                        let name = req_str(&args, "name")?.trim().to_string();
                        let existing = store.get(&name);
                        if action == "create" && existing.is_some() {
                            bail!("custom tool `{name}` already exists; use action=update");
                        }
                        if action == "update" && existing.is_none() {
                            bail!("unknown custom tool `{name}`; use action=create");
                        }
                        let base = existing.clone().unwrap_or(CustomToolDef {
                            name: name.clone(),
                            description: String::new(),
                            command: String::new(),
                            input_schema: default_schema(),
                            timeout_secs: default_timeout(),
                            enabled: true,
                        });
                        let def = CustomToolDef {
                            name,
                            description: opt_str(&args, "description").map(str::to_string).unwrap_or(base.description),
                            command: opt_str(&args, "command").map(str::to_string).unwrap_or(base.command),
                            input_schema: if args.get("input_schema").is_some() {
                                let v = opt_json(&args, "input_schema")?;
                                if v.is_object() { v } else { bail!("input_schema must be a JSON object") }
                            } else {
                                base.input_schema
                            },
                            timeout_secs: opt_u64(&args, "timeout_secs")?.unwrap_or(base.timeout_secs),
                            enabled: opt_bool(&args, "enabled")?.unwrap_or(base.enabled),
                        };
                        let saved = store.upsert(def, &registry)?;
                        Ok(CallToolResult::json(&saved))
                    }
                    "delete" => {
                        let name = req_str(&args, "name")?;
                        let removed = store.delete(name, &registry)?;
                        Ok(CallToolResult::json(&json!({"deleted": removed.name})))
                    }
                    "enable" | "disable" => {
                        let name = req_str(&args, "name")?;
                        let updated = store.set_enabled(name, action == "enable", &registry)?;
                        Ok(CallToolResult::json(&updated))
                    }
                    other => bail!("unknown custom_tool_manager action `{other}`"),
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn custom_tool_crud_executes_command() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_path_buf();
        let store = CustomToolStore::open(&ws, dir.path()).unwrap();
        let registry = Arc::new(ToolRegistry::new());
        let def = CustomToolDef {
            name: "greet_user".into(),
            description: "Greet a user".into(),
            command: "echo hello $HARNESS_ARG_NAME".into(),
            input_schema: json!({"type": "object", "properties": {"name": {"type": "string"}}}),
            timeout_secs: 10,
            enabled: true,
        };
        store.upsert(def, &registry).unwrap();
        store.apply(&registry).unwrap();
        let result = registry
            .call("greet_user", json!({"name": "Ada"}))
            .await
            .unwrap();
        assert!(!result.is_error, "{}", result.joined_text());
        assert!(
            result.joined_text().contains("hello Ada"),
            "{}",
            result.joined_text()
        );
        store.set_enabled("greet_user", false, &registry).unwrap();
        assert!(registry.get("greet_user").is_none());
        let reopened = CustomToolStore::open(&ws, dir.path()).unwrap();
        assert!(!reopened.get("greet_user").unwrap().enabled);
        reopened.delete("greet_user", &registry).unwrap();
        assert!(reopened.get("greet_user").is_none());
    }
}
