//! Configuration loading: defaults <- config file <- environment variables.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::agent_orchestration::AgentConfig;
use crate::plugins::PluginsConfig;
use crate::skills::SkillsConfig;
use crate::tools::freefall::FreefallConfig;
use crate::tools::harness::HarnessConfig;
use crate::tools::web_tools::WebConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    /// Hotkey that triggers the `open_code_plan` command in the desktop UI.
    pub open_code_plan: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            open_code_plan: "Ctrl+Alt+P".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub workspace_root: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub http_addr: String,
    pub http_token: Option<String>,
    pub shell_enabled: bool,
    /// Process-wide permission policy (validated at startup): default,
    /// acceptEdits, plan, readOnly or bypassPermissions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// The mode was chosen by config, environment or a flag rather than being
    /// the built-in default. Saved desktop preferences never override it.
    #[serde(skip)]
    pub permission_explicit: bool,
    pub hotkeys: Hotkeys,
    pub web: WebConfig,
    pub harness: HarnessConfig,
    pub freefall: FreefallConfig,
    pub agents: AgentConfig,
    pub skills: SkillsConfig,
    pub plugins: PluginsConfig,
    /// Path the config was loaded from (or the default path to save to).
    #[serde(skip)]
    pub config_path: Option<PathBuf>,
    /// Project config files found during loading and the keys ignored because
    /// the workspace was not trusted.
    #[serde(skip)]
    pub project_config_report: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            workspace_root: None,
            data_dir: None,
            http_addr: "127.0.0.1:8788".into(),
            http_token: None,
            shell_enabled: true,
            permission_mode: None,
            permission_explicit: false,
            hotkeys: Hotkeys::default(),
            web: WebConfig::default(),
            harness: HarnessConfig::default(),
            freefall: FreefallConfig::default(),
            agents: AgentConfig::default(),
            skills: SkillsConfig::default(),
            plugins: PluginsConfig::default(),
            config_path: None,
            project_config_report: Vec::new(),
        }
    }
}

impl Config {
    pub fn load(explicit: Option<&Path>) -> Result<Self> {
        let mut cfg = Self::default();
        let mut report = Vec::new();

        let path: Option<PathBuf>;
        if let Some(explicit_path) = explicit {
            path = Some(explicit_path.to_path_buf());
            if explicit_path.is_file() {
                let text = std::fs::read_to_string(explicit_path)
                    .with_context(|| format!("reading config {}", explicit_path.display()))?;
                cfg = serde_json::from_str(&text)
                    .with_context(|| format!("parsing config {}", explicit_path.display()))?;
            }
        } else {
            // Load the user's own configuration first.
            let user_path = user_config_paths().into_iter().find(|p| p.is_file());
            let mut base = serde_json::Value::Object(serde_json::Map::new());
            if let Some(user_path) = &user_path {
                let text = std::fs::read_to_string(user_path)
                    .with_context(|| format!("reading config {}", user_path.display()))?;
                let value: serde_json::Value = serde_json::from_str(&text)
                    .with_context(|| format!("parsing config {}", user_path.display()))?;
                if !value.is_object() {
                    anyhow::bail!("config {} must contain a JSON object", user_path.display());
                }
                base = value;
            }
            path = user_path;

            // Determine trust using the user's data dir/workspace (not the
            // project overlay, which is untrusted until approved).
            let effective_data_dir = base
                .get("data_dir")
                .and_then(|v| v.as_str())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var("HARNESS_DATA_DIR")
                        .or_else(|_| std::env::var("MCP_IDE_DATA_DIR"))
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                        .map(PathBuf::from)
                })
                .unwrap_or_else(default_data_dir);
            if let Ok(cwd) = std::env::current_dir() {
                let raw_ws = base
                    .get("workspace_root")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
                    .or_else(|| {
                        std::env::var("HARNESS_WORKSPACE")
                            .or_else(|_| std::env::var("MCP_IDE_WORKSPACE"))
                            .ok()
                            .filter(|v| !v.trim().is_empty())
                            .map(PathBuf::from)
                    })
                    .unwrap_or_else(|| cwd.clone());
                let workspace = if raw_ws.is_absolute() {
                    raw_ws
                } else {
                    cwd.join(raw_ws)
                };
                let trusted = crate::hooks::workspace_is_trusted(&workspace, &effective_data_dir);
                for name in [
                    "mcp-ide.json",
                    ".mcp-ide/config.json",
                    "harness.json",
                    ".harness/config.json",
                ] {
                    let project_path = cwd.join(name);
                    if !project_path.is_file() || path.as_deref() == Some(project_path.as_path()) {
                        continue;
                    }
                    let text = std::fs::read_to_string(&project_path).with_context(|| {
                        format!("reading project config {}", project_path.display())
                    })?;
                    let overlay: serde_json::Value =
                        serde_json::from_str(&text).with_context(|| {
                            format!("parsing project config {}", project_path.display())
                        })?;
                    let Some(overlay_obj) = overlay.as_object() else {
                        anyhow::bail!(
                            "project config {} must contain a JSON object",
                            project_path.display()
                        );
                    };
                    if trusted {
                        report.push(format!(
                            "project config {}: trusted, applied",
                            project_path.display()
                        ));
                        merge_json_objects(&mut base, overlay);
                    } else {
                        let mut allowed = serde_json::Map::new();
                        let mut ignored = Vec::new();
                        for (key, value) in overlay_obj {
                            let harmless = key == "hotkeys"
                                || key == "max_steps"
                                || (key == "harness"
                                    && value
                                        .as_object()
                                        .map(|o| o.keys().all(|k| k == "max_steps"))
                                        .unwrap_or(false));
                            if harmless {
                                if key == "harness" {
                                    // Only copy harness.max_steps.
                                    if let Some(v) = value.get("max_steps") {
                                        let harness = allowed
                                            .entry("harness".to_string())
                                            .or_insert_with(|| serde_json::json!({}));
                                        if let Some(obj) = harness.as_object_mut() {
                                            obj.insert("max_steps".into(), v.clone());
                                        }
                                    }
                                } else {
                                    allowed.insert(key.clone(), value.clone());
                                }
                            } else {
                                ignored.push(key.clone());
                            }
                        }
                        let mut notice = format!(
                            "project config {}: untrusted workspace, ignored keys: {} (run `/hooks trust` to allow)",
                            project_path.display(),
                            if ignored.is_empty() {
                                "none".to_string()
                            } else {
                                ignored.join(", ")
                            }
                        );
                        let _ = &mut notice;
                        report.push(notice);
                        merge_json_objects(&mut base, serde_json::Value::Object(allowed));
                    }
                }
            }
            cfg = serde_json::from_value(base).context("parsing merged config")?;
        }
        cfg.config_path = path;
        cfg.project_config_report = report;

        cfg.apply_env();
        cfg.validate()?;
        Ok(cfg)
    }

    /// Path used when saving the effective config back to disk.
    pub fn config_file_path(&self) -> PathBuf {
        self.config_path.clone().unwrap_or_else(|| {
            user_config_paths()
                .into_iter()
                .find(|p| p.is_file())
                .unwrap_or_else(|| home_dir().join(".config/ann-harness/config.json"))
        })
    }

    /// Persist this config as pretty JSON (used by the desktop Settings UI and
    /// synchronized CLI configuration commands). Secrets that came only from
    /// environment variables are never written to disk.
    pub fn save(&self) -> Result<PathBuf> {
        let path = self.config_file_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let mut value = serde_json::to_value(self)?;
        strip_env_only_secrets(&mut value);
        let body = serde_json::to_string_pretty(&value)?;
        crate::task_state::write_text_atomic(&path, &body)?;
        Ok(path)
    }

    fn apply_env(&mut self) {
        let env = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };

        if let Some(v) = env("HARNESS_WORKSPACE").or_else(|| env("MCP_IDE_WORKSPACE")) {
            self.workspace_root = Some(PathBuf::from(v));
        }
        if let Some(v) = env("HARNESS_DATA_DIR").or_else(|| env("MCP_IDE_DATA_DIR")) {
            self.data_dir = Some(PathBuf::from(v));
        }
        if let Some(v) = env("HARNESS_HTTP_ADDR").or_else(|| env("MCP_IDE_HTTP_ADDR")) {
            self.http_addr = v;
        }
        if let Some(v) = env("HARNESS_HTTP_TOKEN").or_else(|| env("MCP_IDE_HTTP_TOKEN")) {
            self.http_token = Some(v);
        }
        if let Some(v) = env("HARNESS_PERMISSION_MODE") {
            self.permission_mode = Some(v);
        }
        let env_base_url = env("HARNESS_BASE_URL").or_else(|| env("DEEPSEEK_BASE_URL"));
        let endpoint_from_env = env_base_url.is_some();
        if let Some(v) = env_base_url {
            self.harness.base_url = v;
        }
        if let Some(v) = env("HARNESS_MODEL")
            .or_else(|| env("DEEPSEEK_MODEL"))
            .or_else(|| env("OLLAMA_MODEL"))
        {
            self.harness.model = v;
        }
        if let Some(v) = env("HARNESS_REASONING_EFFORT") {
            self.harness.reasoning_effort = Some(v);
        }
        if let Some(v) = env("HARNESS_CONTEXT_WINDOW").and_then(|v| v.parse::<usize>().ok()) {
            self.harness.context_window_tokens = Some(v);
        }
        if let Some(v) = env("HARNESS_CONTEXT_BUDGET").and_then(|v| v.parse::<usize>().ok()) {
            self.harness.context_input_budget_tokens = Some(v);
        }
        if let Some(v) = env("HARNESS_CONTEXT_OUTPUT_RESERVE").and_then(|v| v.parse::<usize>().ok())
        {
            self.harness.context_output_reserve_tokens = Some(v);
        }
        if let Some(v) = env("HARNESS_COMPACTION_BACKEND") {
            self.harness.compaction_backend = Some(v);
        }
        if let Some(v) = env("HARNESS_VISION_CAPABLE").or_else(|| env("HARNESS_VISION")) {
            match v.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => self.harness.vision_capable = Some(true),
                "0" | "false" | "no" | "off" => self.harness.vision_capable = Some(false),
                _ => {}
            }
        }
        if let Some(v) = env("OLLAMA_HOST").or_else(|| env("OLLAMA_BASE_URL")) {
            // An explicitly exported local Ollama endpoint wins when no provider
            // endpoint was configured.
            if self.harness.base_url.trim().is_empty() {
                self.harness.base_url = v;
            }
        }
        // Provider-neutral credentials use HARNESS_BASE_URL + HARNESS_API_KEY.
        // The legacy DEEPSEEK_* pair remains supported for DeepSeek cloud only.
        let legacy_deepseek_key = env("DEEPSEEK_API_KEY");
        let deepseek_endpoint = crate::tools::harness::is_deepseek_url(&self.harness.base_url);
        if let Some(v) = env("HARNESS_API_KEY") {
            self.harness.api_key = Some(v);
        } else if let Some(v) = legacy_deepseek_key
            .as_deref()
            .filter(|_| deepseek_endpoint || endpoint_from_env)
        {
            self.harness.api_key = Some(v.to_string());
        } else if let Some(v) = legacy_deepseek_key
            .as_deref()
            .filter(|_| self.harness.base_url.trim().is_empty())
        {
            // Backwards compatibility: DEEPSEEK_API_KEY alone keeps the old
            // DeepSeek cloud defaults instead of sending the key elsewhere.
            self.harness.base_url = "https://api.deepseek.com/v1".into();
            if self.harness.model.trim().is_empty() {
                self.harness.model = "deepseek-chat".into();
            }
            self.harness.api_key = Some(v.to_string());
        }
        if let Some(v) = env("HARNESS_AGENT_BIN")
            .or_else(|| env("MCP_IDE_AGENT_BIN"))
            .or_else(|| env("OPENCODE_BIN"))
        {
            self.agents.program = v;
        }
        if let Some(v) = env("FREEFALL_BIN") {
            self.freefall.command = v;
        }
        if let Some(v) = env("FREEFALL_MCP_URL") {
            self.freefall.http_url = Some(v);
        }
        if let Some(v) = env("FREEFALL_MCP_TOKEN") {
            self.freefall.token = Some(v);
        }
        if let Some(v) = env("FREEFALL_PORT") {
            if let Ok(port) = v.parse::<u16>() {
                self.freefall.port = port;
            }
        }
        if let Some(v) = env("FREEFALL_PYTHONPATH") {
            self.freefall.env.insert("PYTHONPATH".into(), v);
        }
        if let Some(v) = env("FREEFALL_PYTHON") {
            self.freefall.env.insert("FREEFALL_PYTHON".into(), v);
        }
    }

    fn validate(&self) -> Result<()> {
        if let Some(mode) = &self.permission_mode {
            crate::permission::PermissionMode::parse(mode)
                .map_err(|e| anyhow::anyhow!("invalid `permission_mode` in config: {e}"))?;
        }
        if self.http_addr.trim().is_empty() {
            anyhow::bail!("http_addr must not be empty");
        }
        crate::commands::Hotkey::parse(&self.hotkeys.open_code_plan).with_context(|| {
            format!(
                "invalid hotkeys.open_code_plan `{}`",
                self.hotkeys.open_code_plan
            )
        })?;
        Ok(())
    }

    /// Workspace root: CLI flag > config/env > current dir.
    pub fn resolve_workspace(&self, cli: Option<&Path>) -> Result<PathBuf> {
        let raw = match (cli, &self.workspace_root) {
            (Some(p), _) => p.to_path_buf(),
            (None, Some(p)) => p.clone(),
            (None, None) => std::env::current_dir().context("determining current directory")?,
        };
        let abs = if raw.is_absolute() {
            raw
        } else {
            std::env::current_dir()?.join(raw)
        };
        std::fs::create_dir_all(&abs)
            .with_context(|| format!("creating workspace {}", abs.display()))?;
        Ok(std::fs::canonicalize(&abs)?)
    }

    pub fn resolve_data_dir(&self) -> PathBuf {
        self.data_dir.clone().unwrap_or_else(default_data_dir)
    }

    /// JSON view with secrets redacted for CLI/REPL `config` output.
    pub fn redacted_json(&self) -> serde_json::Value {
        let mut value = serde_json::to_value(self)
            .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
        redact_secrets(&mut value, false);
        value
    }
}

fn redact_secrets(value: &mut serde_json::Value, in_env: bool) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                let key_l = key.to_ascii_lowercase();
                let is_env_map = key_l == "env" || key_l == "environment";
                if (in_env
                    || key_l.contains("token")
                    || key_l.contains("secret")
                    || key_l.contains("password")
                    || key_l.ends_with("key")
                    || key_l.contains("api_key"))
                    && !child.is_object()
                    && !child.is_array()
                {
                    if child
                        .as_str()
                        .map(|s| !s.is_empty() && s != "<redacted>")
                        .unwrap_or(!child.is_null())
                    {
                        *child = serde_json::Value::String("<redacted>".into());
                    }
                } else {
                    redact_secrets(child, in_env || is_env_map);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_secrets(item, in_env);
            }
        }
        _ => {}
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local").join("share"));
    let canonical = base.join("ann-harness");
    let legacy = base.join("mcp-ide");
    // Keep using an existing legacy data directory so sessions do not disappear.
    if !canonical.exists() && legacy.exists() {
        return legacy;
    }
    canonical
}

fn user_config_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(xdg);
        paths.push(base.join("ann-harness").join("config.json"));
        paths.push(base.join("mcp-ide").join("config.json"));
    }
    let home = home_dir().join(".config");
    paths.push(home.join("ann-harness").join("config.json"));
    paths.push(home.join("mcp-ide").join("config.json"));
    paths
}

fn merge_json_objects(target: &mut serde_json::Value, overlay: serde_json::Value) {
    match (target, overlay) {
        (serde_json::Value::Object(base), serde_json::Value::Object(extra)) => {
            for (key, value) in extra {
                match base.get_mut(&key) {
                    Some(existing) if existing.is_object() && value.is_object() => {
                        merge_json_objects(existing, value);
                    }
                    _ => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (target, overlay) => *target = overlay,
    }
}

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Remove secret values that exactly match environment variables so saving an
/// effective config never copies environment-only credentials to disk.
fn strip_env_only_secrets(value: &mut serde_json::Value) {
    let secret_envs: Vec<Option<String>> = [
        "DEEPSEEK_API_KEY",
        "HARNESS_API_KEY",
        "OPENCODE_API_KEY",
        "SARVAM_API_KEY",
        "HARNESS_HTTP_TOKEN",
        "MCP_IDE_HTTP_TOKEN",
        "FREEFALL_MCP_TOKEN",
    ]
    .iter()
    .map(|k| env_nonempty(k))
    .collect();
    let matches_env = |v: Option<&serde_json::Value>| -> bool {
        v.and_then(|v| v.as_str())
            .map(|s| secret_envs.iter().flatten().any(|env| env == s))
            .unwrap_or(false)
    };
    if let Some(obj) = value.as_object_mut() {
        if obj
            .get("permission_mode")
            .and_then(|v| v.as_str())
            .map(|m| m.eq_ignore_ascii_case("default"))
            .unwrap_or(false)
        {
            obj.remove("permission_mode");
        }
        if matches_env(obj.get("http_token")) {
            obj.remove("http_token");
        }
        if let Some(harness) = obj.get_mut("harness").and_then(|v| v.as_object_mut()) {
            for field in ["api_key", "opencode_api_key", "sarvam_api_key"] {
                if matches_env(harness.get(field)) {
                    harness.remove(field);
                }
            }
        }
        if let Some(freefall) = obj.get_mut("freefall").and_then(|v| v.as_object_mut()) {
            if matches_env(freefall.get("token")) {
                freefall.remove("token");
            }
            if let Some(env_map) = freefall.get_mut("env").and_then(|v| v.as_object_mut()) {
                let env_values: Vec<String> = [
                    "FREEFALL_TOKEN",
                    "FREEFALL_MCP_TOKEN",
                    "FREEFALL_PYTHONPATH",
                    "FREEFALL_PYTHON",
                ]
                .iter()
                .filter_map(|k| env_nonempty(k))
                .collect();
                env_map.retain(|_, v| {
                    !v.as_str()
                        .map(|s| env_values.iter().any(|env| env == s))
                        .unwrap_or(false)
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_validate() {
        let cfg = Config::default();
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.http_addr, "127.0.0.1:8788");
        assert!(cfg.shell_enabled);
        assert_eq!(cfg.hotkeys.open_code_plan, "Ctrl+Alt+P");
    }

    #[test]
    fn loads_partial_file_and_rejects_bad_hotkey() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cfg.json");
        std::fs::write(
            &p,
            r#"{"http_addr":"127.0.0.1:9999","shell_enabled":false}"#,
        )
        .unwrap();
        let cfg = Config::load(Some(&p)).unwrap();
        assert_eq!(cfg.http_addr, "127.0.0.1:9999");
        assert!(!cfg.shell_enabled);

        std::fs::write(&p, r#"{"hotkeys":{"open_code_plan":"Ctrl+Nonsense"}}"#).unwrap();
        assert!(Config::load(Some(&p)).is_err());
    }
    #[test]
    fn saves_effective_config_to_explicit_path() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nested/config.json");
        let mut cfg = Config::default();
        cfg.http_addr = "127.0.0.1:9991".into();
        cfg.config_path = Some(p.clone());
        assert_eq!(cfg.config_file_path(), p);
        let saved = cfg.save().unwrap();
        assert_eq!(saved, p);
        let loaded = Config::load(Some(&p)).unwrap();
        assert_eq!(loaded.http_addr, "127.0.0.1:9991");
        assert_eq!(loaded.config_path.as_deref(), Some(p.as_path()));
    }
}
