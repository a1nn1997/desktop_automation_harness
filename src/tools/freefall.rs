//! Freefall desktop-control integration.
//!
//! Freefall (`freefall mcp` stdio or `freefall mcp --http 127.0.0.1:8766` with
//! `FREEFALL_MCP_TOKEN`) exposes screen observation, task execution and input
//! tools. We connect as an MCP client and proxy every remote tool into the
//! local registry, so the harness sees `freefall_*` tools exactly as Freefall
//! defines them (see `freefall/src/freefall/mcp/__init__.py`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{object_schema, truncate_chars, ToolRegistry};
use crate::config::home_dir;
use crate::mcp::client::{McpClient, ProxyTool};
use crate::mcp::protocol::CallToolResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FreefallConfig {
    /// Attempt to connect to Freefall on startup (registers `freefall_status` either way).
    pub enabled: bool,
    /// Executable used for the stdio transport.
    pub command: String,
    pub args: Vec<String>,
    /// When set, use the streamable-HTTP transport instead of stdio (e.g. `http://127.0.0.1:8766/mcp`).
    pub http_url: Option<String>,
    /// Bearer token for the HTTP transport (`FREEFALL_MCP_TOKEN`).
    pub token: Option<String>,
    /// Brain control port used to report whether a Freefall session socket exists
    /// (also passed to the MCP server as FREEFALL_PORT).
    pub port: u16,
    /// Extra environment variables for the stdio MCP server (e.g. PYTHONPATH,
    /// FREEFALL_PORT) when launching a bundled or virtualenv Freefall install.
    pub env: BTreeMap<String, String>,
    /// Try to discover a local Freefall install when `command` is not on PATH:
    /// `python3 -m freefall mcp` with an explicit PYTHONPATH, or a Freefall
    /// AppImage extraction (`squashfs-root/python/bin/python3`) under
    /// FREEFALL_HOME. The current folder and its parents are never searched.
    pub auto_discover: bool,
}

impl Default for FreefallConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            command: "freefall".into(),
            args: vec!["mcp".into()],
            http_url: None,
            token: None,
            port: 8765,
            env: BTreeMap::new(),
            auto_discover: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreefallStatus {
    pub enabled: bool,
    pub connected: bool,
    pub transport: String,
    pub tool_count: usize,
    pub session_socket_present: bool,
    pub error: Option<String>,
}

impl FreefallStatus {
    pub fn to_tool_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({ "connected": self.connected }))
    }
}

/// Best-effort check for a running Freefall brain control socket.
pub fn session_socket_path(port: u16) -> PathBuf {
    home_dir()
        .join(".freefall")
        .join(format!("control-{port}.sock"))
}

/// A concrete way to launch the Freefall MCP server over stdio.
#[derive(Debug, Clone)]
pub struct LaunchCandidate {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn env_map(cfg: &FreefallConfig) -> BTreeMap<String, String> {
    let mut env = cfg.env.clone();
    if !env.contains_key("FREEFALL_PORT") {
        let port = std::env::var("FREEFALL_PORT")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(cfg.port);
        env.insert("FREEFALL_PORT".into(), port.to_string());
    }
    env
}

fn with_pythonpath(mut env: BTreeMap<String, String>, add: &Path) -> BTreeMap<String, String> {
    let add_str = add.to_string_lossy().to_string();
    let key = "PYTHONPATH";
    let merged = match env.get(key) {
        Some(existing) if !existing.trim().is_empty() => format!("{add_str}:{existing}"),
        _ => add_str,
    };
    env.insert(key.into(), merged);
    env
}

/// Find the Freefall source tree next to a `squashfs-root` AppImage extraction.
fn bundled_python_root(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let python = dir
        .join("squashfs-root")
        .join("python")
        .join("bin")
        .join("python3");
    if !is_executable_file(&python) {
        return None;
    }
    for rel in ["freefall/src", "src"] {
        let src = dir.join(rel);
        if src.join("freefall").join("__init__.py").is_file() {
            return Some((python, src));
        }
    }
    None
}

/// Build the ordered list of stdio launch candidates for Freefall.
pub fn launch_candidates(cfg: &FreefallConfig) -> Vec<LaunchCandidate> {
    let env = env_map(cfg);
    let env_vec = |map: &BTreeMap<String, String>| -> Vec<(String, String)> {
        map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    let mut out: Vec<LaunchCandidate> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |program: String, args: Vec<String>, env: BTreeMap<String, String>| {
        let key = format!("{program}\0{}", args.join("\0"));
        if seen.insert(key) {
            out.push(LaunchCandidate {
                program,
                args,
                env: env_vec(&env),
            });
        }
    };

    let configured_path = Path::new(&cfg.command);
    let configured_found =
        if configured_path.components().count() > 1 || configured_path.is_absolute() {
            is_executable_file(configured_path)
        } else {
            crate::cli::which(&cfg.command).is_some()
        };
    if configured_found {
        push(cfg.command.clone(), cfg.args.clone(), env.clone());
    }

    if !cfg.auto_discover {
        return out;
    }

    // Explicit Python + PYTHONPATH (virtualenv / bundled Freefall).
    let py_path = env
        .get("FREEFALL_PYTHONPATH")
        .cloned()
        .or_else(|| env.get("PYTHONPATH").cloned())
        .or_else(|| std::env::var("FREEFALL_PYTHONPATH").ok())
        .or_else(|| std::env::var("PYTHONPATH").ok());
    let mut py_env = env.clone();
    if let Some(pp) = py_path {
        py_env.insert("PYTHONPATH".into(), pp);
    }
    let pythons: Vec<String> = {
        let mut v = Vec::new();
        for candidate in [
            env.get("FREEFALL_PYTHON").cloned(),
            std::env::var("FREEFALL_PYTHON").ok(),
            Some("python3".to_string()),
            Some("python".to_string()),
        ]
        .into_iter()
        .flatten()
        {
            let p = candidate.trim().to_string();
            if !p.is_empty() && !v.contains(&p) {
                v.push(p);
            }
        }
        v
    };

    // Bundled AppImage extraction in an explicit FREEFALL_HOME only. Never
    // discover code from the current folder or its parents.
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = env
        .get("FREEFALL_HOME")
        .cloned()
        .or_else(|| std::env::var("FREEFALL_HOME").ok())
    {
        if !home.trim().is_empty() {
            roots.push(PathBuf::from(home));
        }
    }
    for root in roots {
        if let Some((python, src)) = bundled_python_root(&root) {
            let mut bundled_env = with_pythonpath(env.clone(), &src);
            // Keep the workspace's local modules off Python's import path.
            bundled_env.insert("PYTHONSAFEPATH".into(), "1".into());
            push(
                python.to_string_lossy().to_string(),
                vec!["-m".into(), "freefall".into(), "mcp".into()],
                bundled_env,
            );
        }
    }

    // Python module (`python -m freefall mcp`) with configured/ambient PYTHONPATH.
    if !cfg.args.is_empty() || cfg.command == "freefall" {
        let mut safe_py_env = py_env.clone();
        safe_py_env.insert("PYTHONSAFEPATH".into(), "1".into());
        for py in &pythons {
            if let Some(path) = crate::cli::which(py) {
                push(
                    path.to_string_lossy().to_string(),
                    vec!["-m".into(), "freefall".into(), "mcp".into()],
                    safe_py_env.clone(),
                );
            }
        }
    }
    out
}

fn freefall_data_dir() -> PathBuf {
    let dir = home_dir().join(".freefall");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn python_bridge_hint(cfg: &FreefallConfig) -> String {
    format!(
        "No Freefall desktop client connected. Start the Freefall Linux client/bridge so it listens on the brain port (FREEFALL_PORT={}): e.g. run the Freefall app, or `FREEFALL_MCP_BRIDGE=1 freefall-linux --brain ws://127.0.0.1:8766/v1/session --mode dry-run`.",
        cfg.port
    )
}

/// Connect to Freefall using the configured transport (trying auto-discovered
/// local installs when the configured command is unavailable).
pub async fn connect(cfg: &FreefallConfig) -> Result<(Arc<McpClient>, String)> {
    if let Some(url) = cfg.http_url.as_deref().filter(|u| !u.trim().is_empty()) {
        let client = McpClient::connect_http("freefall", url, cfg.token.clone()).await?;
        return Ok((client, format!("http:{url}")));
    }

    let candidates = launch_candidates(cfg);
    if candidates.is_empty() {
        anyhow::bail!(
            "Freefall MCP server not found: `{}` is not on PATH and no local Freefall install was discovered. \
             Install Freefall, or set freefall.command/freefall.args/freefall.env (or FREEFALL_BIN / FREEFALL_MCP_URL). {}",
            cfg.command,
            python_bridge_hint(cfg)
        );
    }

    let mut errors = Vec::new();
    let cwd = freefall_data_dir();
    for cand in &candidates {
        match McpClient::connect_stdio_in(
            "freefall",
            &cand.program,
            &cand.args,
            &cand.env,
            Some(&cwd),
        )
        .await
        {
            Ok(client) => {
                return Ok((
                    client,
                    format!("stdio:{} {}", cand.program, cand.args.join(" ")),
                ));
            }
            Err(err) => {
                let short = truncate_chars(&format!("{err:#}").replace('\n', " "), 180);
                errors.push(format!("{} {}: {short}", cand.program, cand.args.join(" ")));
            }
        }
    }
    anyhow::bail!(
        "failed to start Freefall MCP server ({} attempt(s)): {}. {}",
        candidates.len(),
        errors.join("; "),
        python_bridge_hint(cfg)
    )
}

/// Live Freefall connection metadata shared by the runtime, status tool and
/// reconnect watcher.
pub struct FreefallShared {
    pub status: FreefallStatus,
    pub client: Option<Arc<McpClient>>,
    pub tools: Vec<String>,
    pub port: u16,
}

impl FreefallShared {
    pub fn live_status(&self) -> FreefallStatus {
        let mut status = self.status.clone();
        if status.connected {
            let dead = self.client.as_ref().map(|c| c.is_closed()).unwrap_or(true);
            if dead {
                status.connected = false;
                status.tool_count = 0;
                status.error = Some("Freefall server exited or closed its connection".into());
            }
        }
        status.session_socket_present = session_socket_path(self.port).exists();
        status
    }
}

pub fn new_shared(cfg: &FreefallConfig) -> Arc<StdMutex<FreefallShared>> {
    Arc::new(StdMutex::new(FreefallShared {
        status: FreefallStatus {
            enabled: cfg.enabled,
            connected: false,
            transport: if cfg.http_url.is_some() {
                "http".into()
            } else {
                "stdio".into()
            },
            tool_count: 0,
            session_socket_present: session_socket_path(cfg.port).exists(),
            error: if cfg.enabled {
                Some("connecting to Freefall...".into())
            } else {
                Some("Freefall is disabled in config".into())
            },
        },
        client: None,
        tools: Vec::new(),
        port: cfg.port,
    }))
}

pub fn register_status_tool(registry: &ToolRegistry, shared: Arc<StdMutex<FreefallShared>>) {
    registry.register_fn(
        "freefall_status",
        "Report whether the Freefall desktop agent is connected, which transport is used, and how many freefall_* tools are available.",
        object_schema(json!({}), &[]),
        move |_args| {
            let shared = shared.clone();
            async move {
                let client = {
                    let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    guard.client.clone()
                };
                if let Some(client) = client {
                    let _ = client.probe_alive().await;
                }
                let status = {
                    let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    guard.live_status()
                };
                Ok(CallToolResult::json(&status.to_tool_json()))
            }
        },
    );
}

/// Connect (if enabled) and register proxied Freefall tools plus `freefall_status`.
pub async fn register(registry: &ToolRegistry, cfg: FreefallConfig) -> FreefallStatus {
    register_with_hub(registry, cfg, None).await
}

/// Like [`register`], and also publishes the connected MCP client to a resource
/// hub so `list_mcp_resources` / `read_mcp_resource` can query it as `freefall`.
pub async fn register_with_hub(
    registry: &ToolRegistry,
    cfg: FreefallConfig,
    hub: Option<Arc<crate::resources::McpResourceHub>>,
) -> FreefallStatus {
    register_with_hub_shared(registry, cfg, hub, None).await.0
}

/// Like [`register_with_hub`] but reuses a shared live-status handle so a
/// background reconnect can update the same status tool.
pub async fn register_with_hub_shared(
    registry: &ToolRegistry,
    cfg: FreefallConfig,
    hub: Option<Arc<crate::resources::McpResourceHub>>,
    shared: Option<Arc<StdMutex<FreefallShared>>>,
) -> (FreefallStatus, Arc<StdMutex<FreefallShared>>) {
    let mut base_status = FreefallStatus {
        enabled: cfg.enabled,
        connected: false,
        transport: if cfg.http_url.is_some() {
            "http".into()
        } else {
            "stdio".into()
        },
        tool_count: 0,
        session_socket_present: session_socket_path(cfg.port).exists(),
        error: None,
    };
    let shared = shared.unwrap_or_else(|| {
        let s = new_shared(&cfg);
        {
            let mut g = s.lock().unwrap_or_else(|e| e.into_inner());
            g.status = base_status.clone();
        }
        s
    });

    let mut live_client: Option<Arc<McpClient>> = None;
    let mut registered_names: Vec<String> = Vec::new();
    if cfg.enabled {
        match connect(&cfg).await {
            Ok((client, transport)) => {
                let tools = client.cached_tools();
                let mut skipped: Vec<String> = Vec::new();
                for desc in &tools {
                    // External Freefall tools must use the freefall_ namespace
                    // and never replace a built-in or previously registered tool.
                    if !desc.name.starts_with("freefall_") || registry.contains(&desc.name) {
                        skipped.push(desc.name.clone());
                        continue;
                    }
                    registry.register_external(Arc::new(ProxyTool::new(
                        desc.name.clone(),
                        desc,
                        client.clone(),
                    )));
                    registered_names.push(desc.name.clone());
                }
                if let Some(hub) = &hub {
                    hub.add_client("freefall", client.clone());
                }
                base_status.connected = true;
                base_status.transport = transport;
                base_status.tool_count = registered_names.len();
                if !skipped.is_empty() {
                    let note = format!(
                        "skipped colliding or invalid Freefall tools: {}",
                        skipped.join(", ")
                    );
                    tracing::warn!("{note}");
                    base_status.error = Some(note);
                }
                live_client = Some(client);
                tracing::info!(tools = registered_names.len(), transport = %base_status.transport, "Freefall MCP tools registered");
            }
            Err(err) => {
                let msg = format!("{err:#}");
                tracing::info!(error = %msg, "Freefall not reachable; desktop tools unavailable until it is running");
                base_status.error = Some(truncate_chars(&msg, 500));
            }
        }
    }

    {
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.status = base_status.clone();
        guard.client = live_client;
        guard.tools = registered_names;
        guard.port = cfg.port;
    }

    // Status tool is always available so agents can diagnose the connection.
    register_status_tool(registry, shared.clone());

    (base_status, shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_candidates_pass_configured_env_and_port() {
        let cfg = FreefallConfig {
            command: "definitely-not-a-real-freefall-binary".into(),
            auto_discover: false,
            port: 8766,
            ..Default::default()
        };
        let mut cfg = cfg;
        cfg.env
            .insert("PYTHONPATH".into(), "/opt/freefall/src".into());
        let cands = launch_candidates(&cfg);
        // Configured binary is missing and auto-discover is off: nothing to try.
        assert!(cands.is_empty());
        // With auto-discover on, python fallbacks are produced with the env.
        let cfg = FreefallConfig {
            auto_discover: true,
            ..cfg
        };
        let cands = launch_candidates(&cfg);
        let py = cands
            .iter()
            .find(|c| c.args == ["-m", "freefall", "mcp"])
            .expect("python -m freefall candidate");
        let env: BTreeMap<_, _> = py.env.iter().cloned().collect();
        assert_eq!(
            env.get("PYTHONPATH").map(String::as_str),
            Some("/opt/freefall/src")
        );
        assert_eq!(env.get("FREEFALL_PORT").map(String::as_str), Some("8766"));
    }

    #[test]
    fn launch_candidates_discover_bundled_appimage_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let python = root.join("squashfs-root/python/bin/python3");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let src = root.join("freefall/src");
        std::fs::create_dir_all(src.join("freefall")).unwrap();
        std::fs::write(src.join("freefall/__init__.py"), "").unwrap();

        let mut cfg = FreefallConfig {
            command: "definitely-not-a-real-freefall-binary".into(),
            port: 8766,
            ..Default::default()
        };
        cfg.env
            .insert("FREEFALL_HOME".into(), root.display().to_string());
        let cands = launch_candidates(&cfg);
        let bundled = cands
            .iter()
            .find(|c| c.program == python.display().to_string())
            .expect("bundled python candidate");
        assert_eq!(bundled.args, ["-m", "freefall", "mcp"]);
        let env: BTreeMap<_, _> = bundled.env.iter().cloned().collect();
        assert_eq!(
            env.get("PYTHONPATH").map(String::as_str),
            Some(src.display().to_string().as_str())
        );
        assert_eq!(env.get("FREEFALL_PORT").map(String::as_str), Some("8766"));
    }
}
