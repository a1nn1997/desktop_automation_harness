//! User-managed MCP connectors (Connectors tab -> Add MCP / Import MCP server /
//! Custom MCP). Definitions persist in `<data_dir>/connectors.json`, are shared
//! with the desktop UI, CLI/agents (`mcp_connector` tool) and MCP clients, and
//! connect over stdio or streamable HTTP by proxying the server's tools into the
//! shared [`ToolRegistry`] and [`McpResourceHub`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::mcp::client::{McpClient, ProxyTool};
use crate::mcp::protocol::CallToolResult;
use crate::resources::McpResourceHub;
use crate::tools::{object_schema, opt_bool, opt_str, req_str, truncate_chars, ToolRegistry};

fn default_transport() -> String {
    "stdio".into()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectorDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `stdio` (spawn command) or `http` (streamable HTTP endpoint).
    #[serde(default = "default_transport")]
    pub transport: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for ConnectorDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            transport: default_transport(),
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: String::new(),
            token: None,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConnectorStatus {
    pub name: String,
    pub connected: bool,
    pub tool_count: usize,
    pub tools: Vec<String>,
    pub transport: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    connectors: Vec<ConnectorDef>,
}

pub struct ConnectorManager {
    path: PathBuf,
    defs: RwLock<Vec<ConnectorDef>>,
    statuses: RwLock<BTreeMap<String, ConnectorStatus>>,
    registered: Mutex<BTreeMap<String, Vec<String>>>,
}

pub fn valid_connector_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with('.')
}

/// Preset templates shown in the Custom MCP picker.
pub fn connector_catalog() -> Vec<Value> {
    vec![
        json!({
            "id": "github",
            "name": "github",
            "title": "GitHub",
            "description": "Issues, pull requests, repositories and code search via GitHub's MCP server.",
            "transport": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-github"],
            "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": ""}
        }),
        json!({
            "id": "filesystem",
            "name": "filesystem",
            "title": "Filesystem",
            "description": "Read and write files in allowed directories.",
            "transport": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "."]
        }),
        json!({
            "id": "fetch",
            "name": "fetch",
            "title": "Fetch",
            "description": "Fetch web pages and convert HTML to Markdown.",
            "transport": "stdio", "command": "uvx", "args": ["mcp-server-fetch"]
        }),
        json!({
            "id": "playwright",
            "name": "playwright",
            "title": "Playwright browser",
            "description": "Drive a real browser for navigation, screenshots and form filling.",
            "transport": "stdio", "command": "npx", "args": ["-y", "@playwright/mcp@latest"]
        }),
        json!({
            "id": "postgres",
            "name": "postgres",
            "title": "PostgreSQL",
            "description": "Inspect a PostgreSQL database with read-only queries.",
            "transport": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-postgres", "postgresql://localhost/postgres"]
        }),
        json!({
            "id": "memory",
            "name": "memory",
            "title": "Knowledge graph memory",
            "description": "Persist entities and relations across sessions.",
            "transport": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-memory"]
        }),
        json!({
            "id": "slack",
            "name": "slack",
            "title": "Slack",
            "description": "Read channels and post messages via a Slack bot.",
            "transport": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-slack"],
            "env": {"SLACK_BOT_TOKEN": "", "SLACK_TEAM_ID": ""}
        }),
        json!({
            "id": "custom-http",
            "name": "custom-http",
            "title": "Custom HTTP MCP server",
            "description": "Connect to any streamable-HTTP MCP endpoint (for example a local bridge on http://127.0.0.1:PORT/mcp).",
            "transport": "http", "url": "http://127.0.0.1:8788/mcp", "token": ""
        }),
    ]
}

impl ConnectorManager {
    pub fn open(_workspace_root: &Path, data_dir: &Path) -> Result<Arc<Self>> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        let path = data_dir.join("connectors.json");
        let defs = if let Ok(text) = std::fs::read_to_string(&path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", path.display()))?
                .connectors
        } else {
            Vec::new()
        };
        Ok(Arc::new(Self {
            path,
            defs: RwLock::new(defs),
            statuses: RwLock::new(BTreeMap::new()),
            registered: Mutex::new(BTreeMap::new()),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn save(&self) -> Result<()> {
        let connectors = self.definitions();
        let body = serde_json::to_string_pretty(&StoreFile { connectors })?;
        crate::task_state::write_text_atomic(&self.path, &body)
    }

    fn reload(&self) -> Result<()> {
        let defs = if let Ok(text) = std::fs::read_to_string(&self.path) {
            serde_json::from_str::<StoreFile>(&text)
                .with_context(|| format!("parsing {}", self.path.display()))?
                .connectors
        } else {
            Vec::new()
        };
        *self.defs.write().expect("connectors poisoned") = defs;
        Ok(())
    }

    pub fn definitions(&self) -> Vec<ConnectorDef> {
        self.defs.read().expect("connectors poisoned").clone()
    }

    pub fn get(&self, name: &str) -> Option<ConnectorDef> {
        let _ = self.reload();
        self.defs
            .read()
            .expect("connectors poisoned")
            .iter()
            .find(|c| c.name == name)
            .cloned()
    }

    pub fn status(&self, name: &str) -> Option<ConnectorStatus> {
        self.statuses
            .read()
            .expect("connector statuses poisoned")
            .get(name)
            .cloned()
    }

    fn validate(def: &ConnectorDef) -> Result<ConnectorDef> {
        let mut def = def.clone();
        def.name = def.name.trim().to_string();
        def.description = def.description.trim().to_string();
        def.transport = def.transport.trim().to_ascii_lowercase();
        match def.transport.as_str() {
            "stdio" | "local" => def.transport = "stdio".into(),
            "http" | "remote" | "streamable-http" | "sse" => def.transport = "http".into(),
            "" => {
                def.transport = if !def.url.trim().is_empty() {
                    "http".into()
                } else {
                    "stdio".into()
                };
            }
            other => bail!("connector transport must be `stdio` or `http`, got `{other}`"),
        }
        if !valid_connector_name(&def.name) {
            bail!(
                "invalid connector name `{}` (letters, digits, '-', '_' or '.', max 64 chars)",
                def.name
            );
        }
        def.command = def.command.trim().to_string();
        def.url = def.url.trim().trim_end_matches('/').to_string();
        def.token = def
            .token
            .take()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        def.env = def
            .env
            .into_iter()
            .map(|(k, v)| (k.trim().to_string(), v))
            .filter(|(k, _)| !k.is_empty())
            .collect();
        if def.transport == "stdio" {
            if def.command.is_empty() {
                bail!("stdio connectors require a `command` (for example `npx` or `uvx`)");
            }
            if def.url.is_empty() {
                // no-op: url unused for stdio
            }
        } else {
            if !(def.url.starts_with("http://") || def.url.starts_with("https://")) {
                bail!("http connectors require an http(s) `url`");
            }
        }
        Ok(def)
    }

    /// Add or replace a connector definition (persists immediately).
    pub fn upsert(&self, def: ConnectorDef) -> Result<ConnectorDef> {
        let def = Self::validate(&def)?;
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        {
            let mut defs = self.defs.write().expect("connectors poisoned");
            if let Some(existing) = defs.iter_mut().find(|c| c.name == def.name) {
                *existing = def.clone();
            } else {
                defs.push(def.clone());
            }
        }
        self.save()?;
        Ok(def)
    }

    fn unregister_tools(&self, name: &str, registry: &ToolRegistry, hub: &McpResourceHub) {
        let names = self
            .registered
            .lock()
            .expect("connector registered poisoned")
            .remove(name)
            .unwrap_or_default();
        for tool in names {
            registry.unregister(&tool);
        }
        hub.remove_client(name);
    }

    /// Remove a connector and its proxied tools. Persists immediately.
    pub fn remove(
        &self,
        name: &str,
        registry: &ToolRegistry,
        hub: &McpResourceHub,
    ) -> Result<ConnectorDef> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        self.unregister_tools(name, registry, hub);
        let removed = {
            let mut defs = self.defs.write().expect("connectors poisoned");
            let idx = defs
                .iter()
                .position(|c| c.name == name)
                .ok_or_else(|| anyhow!("unknown connector `{name}`"))?;
            defs.remove(idx)
        };
        self.statuses
            .write()
            .expect("connector statuses poisoned")
            .remove(name);
        self.save()?;
        Ok(removed)
    }

    /// Enable/disable a connector. Disabling immediately unregisters its tools.
    pub fn set_enabled(
        &self,
        name: &str,
        enabled: bool,
        registry: &ToolRegistry,
        hub: &McpResourceHub,
    ) -> Result<ConnectorDef> {
        let _lock = crate::task_state::lock_store(&self.path)?;
        self.reload()?;
        let updated = {
            let mut defs = self.defs.write().expect("connectors poisoned");
            let def = defs
                .iter_mut()
                .find(|c| c.name == name)
                .ok_or_else(|| anyhow!("unknown connector `{name}`"))?;
            def.enabled = enabled;
            def.clone()
        };
        if !enabled {
            self.unregister_tools(name, registry, hub);
            self.statuses
                .write()
                .expect("connector statuses poisoned")
                .insert(
                    name.to_string(),
                    ConnectorStatus {
                        name: name.to_string(),
                        connected: false,
                        transport: updated.transport.clone(),
                        error: Some("disabled".into()),
                        ..Default::default()
                    },
                );
        }
        self.save()?;
        Ok(updated)
    }

    async fn connect_def(
        &self,
        def: &ConnectorDef,
        registry: &Arc<ToolRegistry>,
        hub: &Arc<McpResourceHub>,
    ) -> ConnectorStatus {
        self.unregister_tools(&def.name, registry, hub);
        let mut status = ConnectorStatus {
            name: def.name.clone(),
            connected: false,
            tool_count: 0,
            tools: Vec::new(),
            transport: def.transport.clone(),
            error: None,
        };
        if !def.enabled {
            status.error = Some("disabled".into());
            self.statuses
                .write()
                .expect("connector statuses poisoned")
                .insert(def.name.clone(), status.clone());
            return status;
        }
        let connect_result: Result<Arc<McpClient>> = if def.transport == "http" {
            McpClient::connect_http(&def.name, &def.url, def.token.clone()).await
        } else {
            let envs: Vec<(String, String)> = def
                .env
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            McpClient::connect_stdio(&def.name, &def.command, &def.args, &envs).await
        };
        match connect_result {
            Ok(client) => {
                let mut names = Vec::new();
                let mut skipped = Vec::new();
                for desc in client.cached_tools() {
                    if registry.contains(&desc.name) {
                        skipped.push(desc.name.clone());
                        continue;
                    }
                    registry.register_external(Arc::new(ProxyTool::new(
                        desc.name.clone(),
                        &desc,
                        client.clone(),
                    )));
                    names.push(desc.name);
                }
                hub.add_client(&def.name, client.clone());
                self.registered
                    .lock()
                    .expect("connector registered poisoned")
                    .insert(def.name.clone(), names.clone());
                status.connected = true;
                status.tool_count = names.len();
                status.tools = names;
                if !skipped.is_empty() {
                    status.error = Some(format!("skipped colliding tools: {}", skipped.join(", ")));
                }
                tracing::info!(connector = %def.name, tools = status.tool_count, "MCP connector connected");
            }
            Err(err) => {
                let msg = format!("{err:#}");
                status.error = Some(truncate_chars(&msg.replace('\n', " "), 500));
                tracing::info!(connector = %def.name, error = %msg, "MCP connector failed to connect");
            }
        }
        self.statuses
            .write()
            .expect("connector statuses poisoned")
            .insert(def.name.clone(), status.clone());
        status
    }

    /// (Re)connect one connector by name.
    pub async fn connect(
        &self,
        name: &str,
        registry: &Arc<ToolRegistry>,
        hub: &Arc<McpResourceHub>,
    ) -> Result<ConnectorStatus> {
        let def = self
            .get(name)
            .ok_or_else(|| anyhow!("unknown connector `{name}`"))?;
        Ok(self.connect_def(&def, registry, hub).await)
    }

    /// Connect every enabled connector (used at startup and after refresh).
    pub async fn connect_all(
        &self,
        registry: &Arc<ToolRegistry>,
        hub: &Arc<McpResourceHub>,
    ) -> Vec<ConnectorStatus> {
        let defs = self.definitions();
        futures::future::join_all(defs.iter().map(|def| self.connect_def(def, registry, hub))).await
    }

    /// Upsert a definition and connect it immediately (if enabled).
    pub async fn save_and_connect(
        &self,
        def: ConnectorDef,
        registry: &Arc<ToolRegistry>,
        hub: &Arc<McpResourceHub>,
    ) -> Result<ConnectorStatus> {
        let def = self.upsert(def)?;
        Ok(self.connect_def(&def, registry, hub).await)
    }

    /// Rows for tool output: credentials and environment values are redacted
    /// so the model and its provider never receive stored secrets.
    pub fn redacted_list(&self) -> Vec<Value> {
        self.list()
            .into_iter()
            .map(|mut row| {
                if let Some(obj) = row.as_object_mut() {
                    if obj
                        .get("token")
                        .and_then(Value::as_str)
                        .map(|t| !t.is_empty())
                        .unwrap_or(false)
                    {
                        obj.insert("token".into(), json!("<redacted>"));
                    }
                    if let Some(env) = obj.get_mut("env").and_then(Value::as_object_mut) {
                        for value in env.values_mut() {
                            let non_empty = value
                                .as_str()
                                .map(|s| !s.is_empty())
                                .unwrap_or(!value.is_null());
                            *value = json!(if non_empty { "<redacted>" } else { "" });
                        }
                    }
                }
                row
            })
            .collect()
    }

    /// Rows for the Connectors UI and `mcp_connector list`.
    pub fn list(&self) -> Vec<Value> {
        let _ = self.reload();
        let statuses = self
            .statuses
            .read()
            .expect("connector statuses poisoned")
            .clone();
        self.definitions()
            .into_iter()
            .map(|def| {
                let st = statuses
                    .get(&def.name)
                    .cloned()
                    .unwrap_or_else(|| ConnectorStatus {
                        name: def.name.clone(),
                        connected: false,
                        tool_count: 0,
                        tools: Vec::new(),
                        transport: def.transport.clone(),
                        error: if def.enabled {
                            None
                        } else {
                            Some("disabled".into())
                        },
                    });
                json!({
                    "id": def.name,
                    "name": def.name,
                    "description": def.description,
                    "transport": def.transport,
                    "command": def.command,
                    "args": def.args,
                    "env": def.env,
                    "url": def.url,
                    "token": def.token,
                    "enabled": def.enabled,
                    "connected": st.connected,
                    "tool_count": st.tool_count,
                    "tools": st.tools,
                    "error": st.error,
                })
            })
            .collect()
    }

    /// Parse Claude Desktop / OpenCode / Harness JSON and upsert every server.
    pub fn import_json(&self, text: &str) -> Result<Vec<ConnectorDef>> {
        let value: Value =
            serde_json::from_str(text).context("imported MCP server JSON is invalid")?;
        let defs = parse_import_value(&value)?;
        if defs.is_empty() {
            bail!("no MCP servers found in the imported JSON");
        }
        let mut saved = Vec::new();
        for def in defs {
            saved.push(self.upsert(def)?);
        }
        Ok(saved)
    }
}

fn string_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
        Some(Value::String(s)) if !s.trim().is_empty() => shell_words(s),
        _ => Vec::new(),
    }
}

fn shell_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else {
                    cur.push(c);
                }
            }
            None => {
                if c == '\'' || c == '"' {
                    quote = Some(c);
                } else if c.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                } else {
                    cur.push(c);
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn def_from_value(name_hint: Option<&str>, v: &Value) -> Result<ConnectorDef> {
    let Some(obj) = v.as_object() else {
        bail!("MCP server entry must be a JSON object");
    };
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .or(name_hint)
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        bail!("MCP server entry is missing a name");
    }
    let transport_raw = obj
        .get("transport")
        .and_then(Value::as_str)
        .or_else(|| obj.get("type").and_then(Value::as_str))
        .unwrap_or("")
        .to_ascii_lowercase();
    let url = obj
        .get("url")
        .or_else(|| obj.get("serverUrl"))
        .or_else(|| obj.get("endpoint"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let transport = match transport_raw.as_str() {
        "http" | "remote" | "streamable-http" | "sse" => "http".to_string(),
        "stdio" | "local" => "stdio".to_string(),
        _ => {
            if !url.is_empty() {
                "http".to_string()
            } else {
                "stdio".to_string()
            }
        }
    };
    let mut command = String::new();
    let mut args: Vec<String> = Vec::new();
    match obj.get("command") {
        Some(Value::String(s)) => {
            command = s.trim().to_string();
            args = string_list(obj.get("args"));
        }
        Some(Value::Array(items)) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| match item {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect();
            if let Some((first, rest)) = parts.split_first() {
                command = first.clone();
                args = rest.to_vec();
            }
        }
        _ => {
            args = string_list(obj.get("args"));
        }
    }
    let mut env = BTreeMap::new();
    for key in ["env", "environment"] {
        if let Some(Value::Object(map)) = obj.get(key) {
            for (k, val) in map {
                if let Some(s) = val.as_str() {
                    env.insert(k.clone(), s.to_string());
                } else if !val.is_null() {
                    env.insert(k.clone(), val.to_string());
                }
            }
        }
    }
    let mut token = obj
        .get("token")
        .or_else(|| obj.get("bearer_token"))
        .or_else(|| obj.get("api_key"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(Value::Object(headers)) = obj.get("headers") {
        for (k, val) in headers {
            if k.eq_ignore_ascii_case("authorization") {
                if let Some(s) = val.as_str() {
                    token = Some(
                        s.trim()
                            .trim_start_matches("Bearer ")
                            .trim_start_matches("bearer ")
                            .to_string(),
                    );
                }
            }
        }
    }
    let enabled = obj
        .get("enabled")
        .and_then(Value::as_bool)
        .or_else(|| obj.get("active").and_then(Value::as_bool))
        .unwrap_or(true);
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let def = ConnectorDef {
        name,
        description,
        transport,
        command,
        args,
        env,
        url,
        token,
        enabled,
    };
    ConnectorManager::validate(&def)
}

fn parse_import_value(value: &Value) -> Result<Vec<ConnectorDef>> {
    let mut out = Vec::new();
    match value {
        Value::Array(items) => {
            for item in items {
                out.push(def_from_value(None, item)?);
            }
        }
        Value::Object(map) => {
            if let Some(Value::Object(servers)) = map.get("mcpServers") {
                for (name, def) in servers {
                    out.push(def_from_value(Some(name), def)?);
                }
            } else if let Some(Value::Object(servers)) = map.get("mcp") {
                for (name, def) in servers {
                    out.push(def_from_value(Some(name), def)?);
                }
            } else if let Some(Value::Array(servers)) = map.get("connectors") {
                for item in servers {
                    out.push(def_from_value(None, item)?);
                }
            } else if let Some(Value::Array(servers)) = map.get("mcpServers") {
                for item in servers {
                    out.push(def_from_value(None, item)?);
                }
            } else if map.contains_key("name")
                && (map.contains_key("command")
                    || map.contains_key("url")
                    || map.contains_key("transport")
                    || map.contains_key("type"))
            {
                out.push(def_from_value(None, value)?);
            } else {
                // Map of `{ "server-name": { "command": ..., ... } }`.
                for (name, def) in map {
                    if def.is_object()
                        && (def.get("command").is_some()
                            || def.get("url").is_some()
                            || def.get("type").is_some()
                            || def.get("transport").is_some())
                    {
                        out.push(def_from_value(Some(name), def)?);
                    }
                }
            }
        }
        _ => bail!("imported JSON must be an object or array of MCP server definitions"),
    }
    Ok(out)
}

/// Register the `mcp_connector` management tool so agents/CLI can CRUD the same
/// connectors the desktop Connectors tab manages.
pub fn register_tools(
    registry: &Arc<ToolRegistry>,
    manager: Arc<ConnectorManager>,
    hub: Arc<McpResourceHub>,
) {
    let weak_registry = Arc::downgrade(registry);
    registry.register_fn(
        "mcp_connector",
        "List, add, update, delete, enable/disable, reconnect or import MCP connectors (stdio command or streamable-HTTP URL). Shared with the desktop Plugins -> Connectors tab.",
        object_schema(
            json!({
                "action": {
                    "type": "string",
                    "enum": ["list", "status", "add", "update", "delete", "enable", "disable", "connect", "import", "catalog"],
                    "description": "Connector operation."
                },
                "name": {"type": "string", "description": "Connector name for status/update/delete/enable/disable/connect/add."},
                "description": {"type": "string"},
                "transport": {"type": "string", "enum": ["stdio", "http"], "description": "Transport for add/update."},
                "command": {"type": "string", "description": "Executable for stdio connectors."},
                "args": {"type": "array", "items": {"type": "string"}, "description": "Arguments for stdio connectors."},
                "env": {"type": "object", "description": "Environment variables for stdio connectors."},
                "url": {"type": "string", "description": "Streamable HTTP endpoint URL."},
                "token": {"type": "string", "description": "Optional bearer token for HTTP connectors."},
                "enabled": {"type": "boolean", "description": "Enable after adding/updating (default true)."},
                "json": {"type": "string", "description": "Import payload for action=import: Claude Desktop mcpServers, OpenCode mcp, or a Harness connectors array."}
            }),
            &["action"],
        ),
        move |args| {
            let manager = manager.clone();
            let hub = hub.clone();
            let weak_registry = weak_registry.clone();
            async move {
                let registry = weak_registry
                    .upgrade()
                    .ok_or_else(|| anyhow!("tool registry is unavailable"))?;
                let action = req_str(&args, "action")?.trim().to_ascii_lowercase();
                match action.as_str() {
                    "list" => Ok(CallToolResult::json(&json!({
                        "connectors": manager.redacted_list(),
                        "path": manager.path(),
                    }))),
                    "status" => {
                        let name = req_str(&args, "name")?;
                        let list = manager.redacted_list();
                        let row = list
                            .into_iter()
                            .find(|c| c["name"].as_str() == Some(name))
                            .ok_or_else(|| anyhow!("unknown connector `{name}`"))?;
                        Ok(CallToolResult::json(&row))
                    }
                    "catalog" => Ok(CallToolResult::json(&json!({"catalog": connector_catalog()}))),
                    "add" | "update" => {
                        let name = req_str(&args, "name")?.trim().to_string();
                        let existing = manager.get(&name);
                        if action == "add" && existing.is_some() {
                            bail!("connector `{name}` already exists; use action=update");
                        }
                        if action == "update" && existing.is_none() {
                            bail!("unknown connector `{name}`; use action=add");
                        }
                        let base = existing.unwrap_or(ConnectorDef {
                            name: name.clone(),
                            ..Default::default()
                        });
                        let env = if let Some(Value::Object(map)) = args.get("env") {
                            map.iter()
                                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                                .collect()
                        } else {
                            base.env
                        };
                        let def = ConnectorDef {
                            name,
                            description: opt_str(&args, "description").map(str::to_string).unwrap_or(base.description),
                            transport: opt_str(&args, "transport").map(str::to_string).unwrap_or(base.transport),
                            command: opt_str(&args, "command").map(str::to_string).unwrap_or(base.command),
                            args: if args.get("args").is_some() { string_list(args.get("args")) } else { base.args },
                            env,
                            url: opt_str(&args, "url").map(str::to_string).unwrap_or(base.url),
                            token: if args.get("token").is_some() {
                                opt_str(&args, "token").map(str::to_string)
                            } else {
                                base.token
                            },
                            enabled: opt_bool(&args, "enabled")?.unwrap_or(base.enabled),
                        };
                        let status = manager.save_and_connect(def, &registry, &hub).await?;
                        Ok(CallToolResult::json(&status))
                    }
                    "delete" => {
                        let name = req_str(&args, "name")?;
                        let removed = manager.remove(name, &registry, &hub)?;
                        Ok(CallToolResult::json(&json!({"deleted": removed.name})))
                    }
                    "enable" | "disable" => {
                        let name = req_str(&args, "name")?;
                        let enable = action == "enable";
                        manager.set_enabled(name, enable, &registry, &hub)?;
                        let status = if enable {
                            manager.connect(name, &registry, &hub).await?
                        } else {
                            manager.status(name).unwrap_or_default()
                        };
                        Ok(CallToolResult::json(&status))
                    }
                    "connect" => {
                        let name = req_str(&args, "name")?;
                        let status = manager.connect(name, &registry, &hub).await?;
                        Ok(CallToolResult::json(&status))
                    }
                    "import" => {
                        let text = req_str(&args, "json")?;
                        let saved = manager.import_json(text)?;
                        let mut statuses = Vec::new();
                        for def in saved {
                            statuses.push(manager.connect(&def.name, &registry, &hub).await?);
                        }
                        Ok(CallToolResult::json(&json!({"imported": statuses})))
                    }
                    other => bail!("unknown mcp_connector action `{other}`"),
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_claude_opencode_and_harness_formats() {
        let claude = r#"{"mcpServers":{"fs":{"command":"npx","args":["-y","server-fs","."],"env":{"A":"1"}},"remote":{"type":"http","url":"http://127.0.0.1:9999/mcp","headers":{"Authorization":"Bearer tok"}}}}"#;
        let defs = parse_import_value(&serde_json::from_str::<Value>(claude).unwrap()).unwrap();
        assert_eq!(defs.len(), 2);
        assert_eq!(defs[0].name, "fs");
        assert_eq!(defs[0].transport, "stdio");
        assert_eq!(defs[0].env.get("A").map(String::as_str), Some("1"));
        assert_eq!(defs[1].transport, "http");
        assert_eq!(defs[1].token.as_deref(), Some("tok"));

        let opencode = r#"{"mcp":{"local":{"type":"local","command":["python","-m","srv"],"environment":{"X":"y"},"enabled":false},"remote":{"type":"remote","url":"http://127.0.0.1:1234/mcp"}}}"#;
        let defs = parse_import_value(&serde_json::from_str::<Value>(opencode).unwrap()).unwrap();
        assert_eq!(defs.len(), 2);
        assert_eq!(defs[0].command, "python");
        assert_eq!(defs[0].args, vec!["-m", "srv"]);
        assert!(!defs[0].enabled);
        assert_eq!(defs[1].transport, "http");
    }

    #[test]
    fn connector_crud_persists() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let manager = ConnectorManager::open(&ws, dir.path()).unwrap();
        let hub = McpResourceHub::new();
        let registry = Arc::new(ToolRegistry::new());
        let saved = manager
            .upsert(ConnectorDef {
                name: "demo".into(),
                description: "Demo".into(),
                transport: "stdio".into(),
                command: "true".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(saved.name, "demo");
        assert!(manager
            .upsert(ConnectorDef {
                name: "bad name!".into(),
                ..Default::default()
            })
            .is_err());
        let reopened = ConnectorManager::open(&ws, dir.path()).unwrap();
        assert_eq!(reopened.definitions().len(), 1);
        reopened.remove("demo", &registry, &hub).unwrap();
        assert!(reopened.definitions().is_empty());
    }
}
