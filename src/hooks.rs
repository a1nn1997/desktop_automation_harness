//! Trusted lifecycle hook compatibility (Claude Code-style `.claude/settings.json`
//! and `.harness/settings.json`).
//!
//! Supported events: `SessionStart`, `UserPromptSubmit`, `PreToolUse`,
//! `PostToolUse`, `ToolFailure`, `SubagentStart`, `SubagentStop`, `PreCompact`,
//! `Stop` and `SessionEnd`.
//! Project hook configuration is inert until explicitly trusted via
//! `/hooks trust` (persisted per canonical workspace in `<data_dir>/hooks_trust.json`)
//! or `HARNESS_TRUST_PROJECT_HOOKS=1`. Hooks run as bounded `bash -c` commands
//! with a structured JSON payload on stdin/context env, isolated stdout/stderr,
//! timeouts and output caps. Hooks never broaden permissions; policy is checked
//! before PreToolUse hooks, and recursive harness invocations skip hooks via
//! `HARNESS_HOOK=1`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MAX_HOOK_OUTPUT_BYTES: usize = 64 * 1024;
const DEFAULT_HOOK_TIMEOUT_SECS: u64 = 10;
const MAX_HOOK_TIMEOUT_SECS: u64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HookEvent {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    ToolFailure,
    SubagentStart,
    SubagentStop,
    PreCompact,
    Stop,
    SessionEnd,
}

impl HookEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            HookEvent::SessionStart => "SessionStart",
            HookEvent::UserPromptSubmit => "UserPromptSubmit",
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::ToolFailure => "ToolFailure",
            HookEvent::SubagentStart => "SubagentStart",
            HookEvent::SubagentStop => "SubagentStop",
            HookEvent::PreCompact => "PreCompact",
            HookEvent::Stop => "Stop",
            HookEvent::SessionEnd => "SessionEnd",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "SessionStart" => Some(HookEvent::SessionStart),
            "UserPromptSubmit" => Some(HookEvent::UserPromptSubmit),
            "PreToolUse" => Some(HookEvent::PreToolUse),
            "PostToolUse" => Some(HookEvent::PostToolUse),
            "ToolFailure" => Some(HookEvent::ToolFailure),
            "SubagentStart" => Some(HookEvent::SubagentStart),
            "SubagentStop" => Some(HookEvent::SubagentStop),
            "PreCompact" => Some(HookEvent::PreCompact),
            "Stop" => Some(HookEvent::Stop),
            "SessionEnd" => Some(HookEvent::SessionEnd),
            _ => None,
        }
    }

    pub fn supported() -> &'static [&'static str] {
        &[
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "ToolFailure",
            "SubagentStart",
            "SubagentStop",
            "PreCompact",
            "Stop",
            "SessionEnd",
        ]
    }
}

#[derive(Debug, Clone)]
pub struct HookCommand {
    pub event: HookEvent,
    pub matcher: String,
    pub command: String,
    pub timeout_secs: u64,
    pub source: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HookSourceStatus {
    pub path: String,
    pub trusted: bool,
    pub events: Vec<String>,
    pub commands: usize,
    pub unsupported_events: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct HookRunSummary {
    pub ran: usize,
    pub denied: Option<String>,
    pub outputs: Vec<String>,
    pub errors: Vec<String>,
}

impl HookRunSummary {
    pub fn context_output(&self) -> Option<String> {
        let joined = self
            .outputs
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if joined.is_empty() {
            None
        } else {
            Some(crate::tools::truncate_chars(&joined, 4_000))
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default)]
    trusted_workspaces: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct HookState {
    trusted: bool,
    sources: Vec<HookSourceStatus>,
    commands: Vec<HookCommand>,
    skip_reason: Option<String>,
}

pub struct HookManager {
    workspace_root: PathBuf,
    data_dir: PathBuf,
    state: RwLock<HookState>,
}

fn env_truthy(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

pub(crate) fn canonical_workspace(root: &Path) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

/// Whether `workspace` has an explicit persisted trust record in `data_dir`
/// (created by `/hooks trust`), or project trust was granted via environment.
pub fn workspace_is_trusted(workspace: &Path, data_dir: &Path) -> bool {
    let canonical = canonical_workspace(workspace).to_string_lossy().to_string();
    let env_trust = env_truthy("HARNESS_TRUST_PROJECT_HOOKS")
        || env_truthy("HARNESS_TRUST_HOOKS")
        || env_truthy("HARNESS_TRUST_PROJECT_CONFIG")
        || env_truthy("HARNESS_TRUST_PROJECT");
    env_trust || load_trust(data_dir).iter().any(|p| p == &canonical)
}

fn trust_path(data_dir: &Path) -> PathBuf {
    data_dir.join("hooks_trust.json")
}

fn load_trust(data_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(trust_path(data_dir))
        .ok()
        .and_then(|t| serde_json::from_str::<TrustFile>(&t).ok())
        .map(|f| f.trusted_workspaces)
        .unwrap_or_default()
}

fn save_trust(data_dir: &Path, workspaces: &[String]) -> Result<()> {
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("creating {}", data_dir.display()))?;
    let path = trust_path(data_dir);
    let body = serde_json::to_string_pretty(&TrustFile {
        trusted_workspaces: workspaces.to_vec(),
    })?;
    crate::task_state::write_text_atomic(&path, &body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn parse_hook_list(
    source: &str,
    event: HookEvent,
    value: &Value,
    commands: &mut Vec<HookCommand>,
    status: &mut HookSourceStatus,
) {
    let Some(items) = value.as_array() else {
        status.errors.push(format!(
            "{}: event {} must be an array",
            source,
            event.as_str()
        ));
        return;
    };
    for (idx, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            status.errors.push(format!(
                "{source}: {}[{idx}] must be an object",
                event.as_str()
            ));
            continue;
        };
        let entry_matcher = obj
            .get("matcher")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let entry_timeout = obj
            .get("timeout")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_HOOK_TIMEOUT_SECS)
            .clamp(1, MAX_HOOK_TIMEOUT_SECS);
        if let Some(inner) = obj.get("hooks") {
            let Some(inner_items) = inner.as_array() else {
                status.errors.push(format!(
                    "{source}: {}[{idx}].hooks must be an array",
                    event.as_str()
                ));
                continue;
            };
            for (hidx, hook) in inner_items.iter().enumerate() {
                let Some(hobj) = hook.as_object() else {
                    status.errors.push(format!(
                        "{source}: {}[{idx}].hooks[{hidx}] must be an object",
                        event.as_str()
                    ));
                    continue;
                };
                let kind = hobj
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("command");
                if kind != "command" {
                    status.errors.push(format!(
                        "{source}: unsupported hook type `{kind}` at {}[{idx}].hooks[{hidx}] (only `command` is supported)",
                        event.as_str()
                    ));
                    continue;
                }
                let Some(cmd) = hobj
                    .get("command")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                else {
                    status.errors.push(format!(
                        "{source}: missing command at {}[{idx}].hooks[{hidx}]",
                        event.as_str()
                    ));
                    continue;
                };
                let timeout = hobj
                    .get("timeout")
                    .and_then(Value::as_u64)
                    .unwrap_or(entry_timeout)
                    .clamp(1, MAX_HOOK_TIMEOUT_SECS);
                commands.push(HookCommand {
                    event,
                    matcher: entry_matcher.clone(),
                    command: cmd.to_string(),
                    timeout_secs: timeout,
                    source: source.to_string(),
                });
            }
        } else if let Some(cmd) = obj
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            commands.push(HookCommand {
                event,
                matcher: entry_matcher,
                command: cmd.to_string(),
                timeout_secs: entry_timeout,
                source: source.to_string(),
            });
        } else {
            status.errors.push(format!(
                "{source}: {}[{idx}] needs either `hooks` or a `command` string",
                event.as_str()
            ));
        }
    }
}

fn load_settings_source(
    path: &Path,
    display: &str,
    trusted: bool,
    commands: &mut Vec<HookCommand>,
) -> HookSourceStatus {
    let mut status = HookSourceStatus {
        path: display.to_string(),
        trusted,
        ..Default::default()
    };
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return status,
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            status
                .errors
                .push(format!("{display}: malformed JSON: {e}"));
            return status;
        }
    };
    let Some(hooks) = value.get("hooks") else {
        return status;
    };
    let Some(hooks_obj) = hooks.as_object() else {
        status
            .errors
            .push(format!("{display}: `hooks` must be an object"));
        return status;
    };
    let mut event_set = std::collections::BTreeSet::new();
    for (key, val) in hooks_obj {
        match HookEvent::parse(key) {
            Some(event) => {
                let mut local_cmds = Vec::new();
                parse_hook_list(display, event, val, &mut local_cmds, &mut status);
                let count = local_cmds.len();
                if count > 0 {
                    event_set.insert(event.as_str().to_string());
                    if trusted {
                        commands.extend(local_cmds);
                    }
                }
                status.commands += count;
            }
            None => {
                status.unsupported_events.push(format!(
                    "unsupported hook event `{key}` (supported: {})",
                    HookEvent::supported().join(", ")
                ));
            }
        }
    }
    status.events = event_set.into_iter().collect();
    status
}

impl HookManager {
    pub fn open(workspace_root: &Path, data_dir: &Path) -> Result<Arc<Self>> {
        let workspace_root = canonical_workspace(workspace_root);
        let data_dir = data_dir.to_path_buf();
        let manager = Arc::new(Self {
            workspace_root,
            data_dir,
            state: RwLock::new(HookState::default()),
        });
        manager.reload();
        Ok(manager)
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn reload(&self) {
        let canonical = self.workspace_root.to_string_lossy().to_string();
        let stored = load_trust(&self.data_dir);
        let env_trust =
            env_truthy("HARNESS_TRUST_PROJECT_HOOKS") || env_truthy("HARNESS_TRUST_HOOKS");
        let trusted = env_trust || stored.iter().any(|p| p == &canonical);
        let disabled_reason = if env_truthy("HARNESS_DISABLE_HOOKS") || env_truthy("HARNESS_HOOK") {
            Some("hooks disabled by HARNESS_DISABLE_HOOKS/HARNESS_HOOK environment".to_string())
        } else {
            None
        };
        let candidates = [
            (
                self.workspace_root.join(".claude/settings.json"),
                ".claude/settings.json",
            ),
            (
                self.workspace_root.join(".harness/settings.json"),
                ".harness/settings.json",
            ),
        ];
        let mut all_commands: Vec<HookCommand> = Vec::new();
        let mut sources: Vec<HookSourceStatus> = Vec::new();
        let mut configured = 0usize;
        for (path, display) in candidates {
            if !path.is_file() {
                continue;
            }
            let mut local: Vec<HookCommand> = Vec::new();
            let st = load_settings_source(&path, display, trusted, &mut local);
            configured += st.commands;
            if trusted && disabled_reason.is_none() {
                all_commands.extend(local);
            }
            sources.push(st);
        }
        let skip_reason = if disabled_reason.is_some() {
            disabled_reason
        } else if configured == 0 {
            None
        } else if !trusted {
            Some(format!(
                "project hooks are untrusted and inert (run `/hooks trust` or set HARNESS_TRUST_PROJECT_HOOKS=1 for workspace {})",
                canonical
            ))
        } else {
            None
        };
        let state = HookState {
            trusted,
            sources,
            commands: all_commands,
            skip_reason,
        };
        *self.state.write().expect("hook state poisoned") = state;
    }

    pub fn is_trusted(&self) -> bool {
        self.state.read().expect("hook state poisoned").trusted
    }

    pub fn sources(&self) -> Vec<HookSourceStatus> {
        self.state
            .read()
            .expect("hook state poisoned")
            .sources
            .clone()
    }

    pub fn commands(&self) -> Vec<HookCommand> {
        self.state
            .read()
            .expect("hook state poisoned")
            .commands
            .clone()
    }

    pub fn skip_reason(&self) -> Option<String> {
        self.state
            .read()
            .expect("hook state poisoned")
            .skip_reason
            .clone()
    }

    pub fn trust_project(&self) -> Result<()> {
        let canonical = self.workspace_root.to_string_lossy().to_string();
        let mut list = load_trust(&self.data_dir);
        if !list.contains(&canonical) {
            list.push(canonical);
        }
        save_trust(&self.data_dir, &list)?;
        self.reload();
        Ok(())
    }

    pub fn untrust_project(&self) -> Result<()> {
        let canonical = self.workspace_root.to_string_lossy().to_string();
        let mut list = load_trust(&self.data_dir);
        list.retain(|p| p != &canonical);
        save_trust(&self.data_dir, &list)?;
        self.reload();
        Ok(())
    }

    /// Run every matching hook for `event`. Matcher regexes are case-insensitive
    /// and checked against the actual tool name plus Claude-compatible aliases.
    async fn run_event(
        &self,
        event: HookEvent,
        tool_name: Option<&str>,
        input: Value,
    ) -> HookRunSummary {
        let commands: Vec<HookCommand> = {
            let state = self.state.read().expect("hook state poisoned");
            state
                .commands
                .iter()
                .filter(|c| c.event == event)
                .cloned()
                .collect()
        };
        let mut summary = HookRunSummary::default();
        if commands.is_empty() {
            return summary;
        }
        let payload = serde_json::to_string(&input).unwrap_or_else(|_| "{}".into());
        for cmd in commands {
            if let Some(tool) = tool_name {
                if !matcher_matches(&cmd.matcher, tool) {
                    continue;
                }
            }
            summary.ran += 1;
            match run_command(&self.workspace_root, &cmd, &payload).await {
                Ok(outcome) => {
                    if outcome.timed_out {
                        summary.errors.push(format!(
                            "{} hook from {} timed out after {}s: `{}`",
                            event.as_str(),
                            cmd.source,
                            cmd.timeout_secs,
                            truncate_cmd(&cmd.command)
                        ));
                        if event == HookEvent::PreToolUse && summary.denied.is_none() {
                            summary.denied = Some(format!(
                                "PreToolUse hook timed out after {}s",
                                cmd.timeout_secs
                            ));
                        }
                        continue;
                    }
                    let stdout = outcome.stdout.trim().to_string();
                    let stderr = outcome.stderr.trim().to_string();
                    if outcome.exit_code == Some(2) {
                        let reason = if !stderr.is_empty() {
                            stderr
                        } else if !stdout.is_empty() {
                            stdout.clone()
                        } else {
                            "blocked by hook exit code 2".to_string()
                        };
                        if summary.denied.is_none() {
                            summary.denied = Some(crate::tools::truncate_chars(&reason, 400));
                        }
                        continue;
                    }
                    if let Some(reason) = parse_denial(&stdout) {
                        if summary.denied.is_none() {
                            summary.denied = Some(crate::tools::truncate_chars(&reason, 400));
                        }
                        continue;
                    }
                    if outcome.exit_code != Some(0) {
                        summary.errors.push(format!(
                            "{} hook from {} exited with {:?}: {}",
                            event.as_str(),
                            cmd.source,
                            outcome.exit_code,
                            crate::tools::truncate_chars(
                                if stderr.is_empty() { &stdout } else { &stderr },
                                240
                            )
                        ));
                    }
                    if !stdout.is_empty() && parse_denial(&stdout).is_none() {
                        summary.outputs.push(stdout);
                    }
                    if outcome.stdout_truncated || outcome.stderr_truncated {
                        summary.errors.push(format!(
                            "{} hook output exceeded {} bytes and was truncated",
                            event.as_str(),
                            MAX_HOOK_OUTPUT_BYTES
                        ));
                    }
                    if !stderr.is_empty() && outcome.exit_code != Some(0) {
                        // already included in nonzero error above
                    }
                }
                Err(e) => {
                    summary.errors.push(format!(
                        "{} hook from {} failed to start: {e:#}",
                        event.as_str(),
                        cmd.source
                    ));
                }
            }
        }
        summary
    }

    pub async fn user_prompt_submit(&self, session_id: &str, prompt: &str) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "UserPromptSubmit",
            "prompt": prompt,
        });
        self.run_event(HookEvent::UserPromptSubmit, None, input)
            .await
    }

    pub async fn pre_tool_use(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_input: &Value,
    ) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "PreToolUse",
            "tool_name": tool_name,
            "tool_input": tool_input,
        });
        self.run_event(HookEvent::PreToolUse, Some(tool_name), input)
            .await
    }

    pub async fn post_tool_use(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_input: &Value,
        is_error: bool,
        output: &str,
    ) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "PostToolUse",
            "tool_name": tool_name,
            "tool_input": tool_input,
            "tool_response": {"is_error": is_error, "output": crate::tools::truncate_chars(output, 4000)},
        });
        self.run_event(HookEvent::PostToolUse, Some(tool_name), input)
            .await
    }

    pub async fn session_start(&self, session_id: &str) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "SessionStart",
            "source": "harness",
        });
        self.run_event(HookEvent::SessionStart, None, input).await
    }

    pub async fn session_end(&self, session_id: &str, reason: &str) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "SessionEnd",
            "reason": reason,
        });
        self.run_event(HookEvent::SessionEnd, None, input).await
    }

    pub async fn tool_failure(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_input: &Value,
        output: &str,
    ) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "ToolFailure",
            "tool_name": tool_name,
            "tool_input": tool_input,
            "tool_response": {"is_error": true, "output": crate::tools::truncate_chars(output, 4000)},
        });
        self.run_event(HookEvent::ToolFailure, Some(tool_name), input)
            .await
    }

    pub async fn subagent_start(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_input: &Value,
    ) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "SubagentStart",
            "tool_name": tool_name,
            "tool_input": tool_input,
        });
        self.run_event(HookEvent::SubagentStart, Some(tool_name), input)
            .await
    }

    pub async fn subagent_stop(
        &self,
        session_id: &str,
        tool_name: &str,
        tool_input: &Value,
        is_error: bool,
        output: &str,
    ) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "SubagentStop",
            "tool_name": tool_name,
            "tool_input": tool_input,
            "tool_response": {"is_error": is_error, "output": crate::tools::truncate_chars(output, 4000)},
        });
        self.run_event(HookEvent::SubagentStop, Some(tool_name), input)
            .await
    }

    pub async fn pre_compact(&self, session_id: &str, message_count: usize) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "PreCompact",
            "message_count": message_count,
        });
        self.run_event(HookEvent::PreCompact, None, input).await
    }

    pub async fn stop(&self, session_id: &str, reason: &str) -> HookRunSummary {
        let input = json!({
            "session_id": session_id,
            "cwd": self.workspace_root,
            "hook_event_name": "Stop",
            "stop_hook_active": false,
            "reason": reason,
        });
        self.run_event(HookEvent::Stop, None, input).await
    }
}

fn truncate_cmd(cmd: &str) -> String {
    crate::tools::truncate_chars(cmd, 80).replace('\n', " ")
}

fn aliases_for_tool(tool: &str) -> Vec<&str> {
    let mut out = vec![tool];
    match tool {
        "bash" | "run_command" => out.push("Bash"),
        "write_file" | "write" => out.push("Write"),
        "edit_file" | "edit" | "apply_patch" | "str_replace_editor" => out.push("Edit"),
        "read_file" | "read" => out.push("Read"),
        "glob" => out.push("Glob"),
        "grep" => out.push("Grep"),
        "web_fetch" => out.push("WebFetch"),
        "web_search" => out.push("WebSearch"),
        "agent_fork" | "subagent" => out.push("Task"),
        n if n.starts_with("terminal_") => out.push("Bash"),
        _ => {}
    }
    out
}

pub fn matcher_matches(matcher: &str, tool: &str) -> bool {
    let m = matcher.trim();
    if m.is_empty() || m == "*" {
        return true;
    }
    let Ok(re) = RegexBuilder::new(m).case_insensitive(true).build() else {
        return false;
    };
    aliases_for_tool(tool)
        .iter()
        .any(|candidate| re.is_match(candidate))
}

fn parse_denial(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let value: Value = serde_json::from_str(trimmed).ok()?;
    let top_decision = value.get("decision").and_then(Value::as_str).unwrap_or("");
    if matches!(top_decision.to_ascii_lowercase().as_str(), "deny" | "block") {
        return Some(
            value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("denied by hook")
                .to_string(),
        );
    }
    if let Some(hso) = value.get("hookSpecificOutput") {
        let pd = hso
            .get("permissionDecision")
            .and_then(Value::as_str)
            .unwrap_or("");
        if matches!(pd.to_ascii_lowercase().as_str(), "deny" | "block") {
            return Some(
                hso.get("permissionDecisionReason")
                    .and_then(Value::as_str)
                    .or_else(|| value.get("reason").and_then(Value::as_str))
                    .unwrap_or("denied by hook")
                    .to_string(),
            );
        }
    }
    None
}

struct HookCommandOutcome {
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
    timed_out: bool,
}

async fn drain_capped<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> (Vec<u8>, bool) {
    use tokio::io::AsyncReadExt;
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let remaining = limit.saturating_sub(out.len());
                if remaining > 0 {
                    let take = remaining.min(n);
                    out.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
        }
    }
    (out, truncated)
}

async fn run_command(
    workspace_root: &Path,
    cmd: &HookCommand,
    payload: &str,
) -> Result<HookCommandOutcome> {
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new("bash")
        .arg("-c")
        .arg(&cmd.command)
        .current_dir(workspace_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env("HARNESS_HOOK", "1")
        .env("HARNESS_NO_HOOKS", "1")
        .env("HARNESS_HOOK_EVENT", cmd.event.as_str())
        .env("HARNESS_HOOK_SOURCE", &cmd.source)
        .env("HARNESS_WORKSPACE", workspace_root)
        .spawn()
        .with_context(|| format!("spawning hook `{}`", truncate_cmd(&cmd.command)))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let payload_bytes = payload.as_bytes().to_vec();
    let writer = tokio::spawn(async move {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(&payload_bytes).await;
            let _ = stdin.shutdown().await;
        }
    });
    let out_task = tokio::spawn(async move {
        match stdout {
            Some(s) => drain_capped(s, MAX_HOOK_OUTPUT_BYTES).await,
            None => (Vec::new(), false),
        }
    });
    let err_task = tokio::spawn(async move {
        match stderr {
            Some(s) => drain_capped(s, MAX_HOOK_OUTPUT_BYTES).await,
            None => (Vec::new(), false),
        }
    });
    let timeout = Duration::from_secs(cmd.timeout_secs.clamp(1, MAX_HOOK_TIMEOUT_SECS));
    let wait_result = tokio::time::timeout(timeout, child.wait()).await;
    let (exit_code, timed_out) = match wait_result {
        Ok(Ok(status)) => (status.code(), false),
        Ok(Err(e)) => {
            let _ = child.kill().await;
            return Err(anyhow::anyhow!("waiting for hook failed: {e}"));
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            (None, true)
        }
    };
    let _ = writer.await;
    let (stdout_bytes, stdout_truncated) = tokio::time::timeout(Duration::from_secs(2), out_task)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or((Vec::new(), false));
    let (stderr_bytes, stderr_truncated) = tokio::time::timeout(Duration::from_secs(2), err_task)
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or((Vec::new(), false));
    Ok(HookCommandOutcome {
        exit_code,
        stdout: String::from_utf8_lossy(&stdout_bytes).to_string(),
        stderr: String::from_utf8_lossy(&stderr_bytes).to_string(),
        stdout_truncated,
        stderr_truncated,
        timed_out,
    })
}

/// Structured diagnostic snapshot for `/hooks` and tests.
pub fn status_json(manager: &HookManager) -> Value {
    json!({
        "trusted": manager.is_trusted(),
        "skip_reason": manager.skip_reason(),
        "supported_events": HookEvent::supported(),
        "commands": manager.commands().iter().map(|c| json!({
            "event": c.event.as_str(),
            "matcher": c.matcher,
            "command": c.command,
            "timeout_secs": c.timeout_secs,
            "source": c.source,
        })).collect::<Vec<_>>(),
        "sources": manager.sources(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_settings(ws: &Path, value: Value, name: &str) {
        let dir = ws.join(".claude");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(name),
            serde_json::to_string_pretty(&value).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn parses_all_supported_lifecycle_events() {
        for name in HookEvent::supported() {
            let parsed = HookEvent::parse(name).expect(name);
            assert_eq!(parsed.as_str(), *name);
        }
        assert_eq!(HookEvent::supported().len(), 10);
        assert!(HookEvent::parse("NotAnEvent").is_none());
    }

    #[tokio::test]
    async fn untrusted_hooks_are_inert_and_trust_runs_marker_once() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        write_settings(
            &ws,
            json!({
                "hooks": {
                    "UserPromptSubmit": [{
                        "matcher": "",
                        "hooks": [{"type": "command", "command": "echo marker >> hook-marker.txt"}]
                    }]
                }
            }),
            "settings.json",
        );
        let data = dir.path().join("data");
        let manager = HookManager::open(&ws, &data).unwrap();
        assert!(!manager.is_trusted());
        let reason = manager.skip_reason().unwrap();
        assert!(reason.contains("untrusted"), "{reason}");
        assert!(manager.commands().is_empty());
        let summary = manager.user_prompt_submit("s", "hello").await;
        assert_eq!(summary.ran, 0);
        assert!(!ws.join("hook-marker.txt").exists());

        manager.trust_project().unwrap();
        assert!(manager.is_trusted());
        assert_eq!(manager.commands().len(), 1);
        let summary = manager.user_prompt_submit("s", "hello").await;
        assert_eq!(summary.ran, 1, "{:?}", summary.errors);
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        assert_eq!(
            std::fs::read_to_string(ws.join("hook-marker.txt"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        // A second manager in the same data dir sees persisted trust.
        let reopened = HookManager::open(&ws, &data).unwrap();
        assert!(reopened.is_trusted());
        reopened.untrust_project().unwrap();
        assert!(!reopened.is_trusted());
    }

    #[tokio::test]
    async fn pre_tool_hooks_match_aliases_deny_timeout_and_cap_output() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        write_settings(
            &ws,
            json!({
                "hooks": {
                    "PreToolUse": [
                        {"matcher": "Write", "hooks": [{"type": "command", "command": "echo '{\"decision\":\"deny\",\"reason\":\"no writes\"}'"}]},
                        {"matcher": "Bash", "hooks": [{"type": "command", "command": "sleep 5", "timeout": 1}]},
                        {"matcher": "read_file", "hooks": [{"type": "command", "command": "python3 -c \"print('x'*70000)\""}]},
                        {"matcher": "grep", "hooks": [{"type": "command", "command": "echo failing >&2; exit 3"}]}
                    ],
                    "UnsupportedEvent": [{"hooks": [{"type": "command", "command": "echo x"}]}]
                }
            }),
            "settings.json",
        );
        std::fs::write(ws.join("bad.json"), "{not json").unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("hooks_trust.json"),
            "{\"trusted_workspaces\": []}",
        )
        .unwrap();
        let manager = HookManager::open(&ws, &data).unwrap();
        manager.trust_project().unwrap();
        assert!(manager.sources().iter().any(|s| s
            .unsupported_events
            .iter()
            .any(|u| u.contains("UnsupportedEvent"))));
        assert!(manager
            .commands()
            .iter()
            .any(|c| c.event == HookEvent::PreToolUse));
        assert!(matcher_matches("Write", "write_file"));
        assert!(matcher_matches("Bash", "bash"));
        let denied = manager
            .pre_tool_use("s", "write_file", &json!({"path": "x"}))
            .await;
        assert_eq!(
            denied.denied.as_deref(),
            Some("no writes"),
            "{:?}",
            denied.errors
        );
        let timed = manager
            .pre_tool_use("s", "bash", &json!({"command": "true"}))
            .await;
        assert!(
            timed.denied.as_deref().unwrap_or("").contains("timed out"),
            "{:?}",
            timed.errors
        );
        assert!(timed.errors.iter().any(|e| e.contains("timed out")));
        let big = manager.pre_tool_use("s", "read_file", &json!({})).await;
        assert!(
            big.errors.iter().any(|e| e.contains("truncated")),
            "{:?}",
            big.errors
        );
        let failed = manager.pre_tool_use("s", "grep", &json!({})).await;
        assert!(
            failed.denied.is_none(),
            "non-blocking failure should not deny: {:?}",
            failed.errors
        );
        assert!(
            failed
                .errors
                .iter()
                .any(|e| e.contains("exited with Some(3)")),
            "{:?}",
            failed.errors
        );
        let s = status_json(&manager);
        assert_eq!(s["trusted"], true);
    }

    #[tokio::test]
    async fn untrusted_malformed_and_bad_matcher_configs_report_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join(".claude")).unwrap();
        std::fs::write(ws.join(".claude/settings.json"), "{bad").unwrap();
        let data = dir.path().join("data");
        let manager = HookManager::open(&ws, &data).unwrap();
        assert!(manager.sources()[0].errors[0].contains("malformed"));
        // Trusted malformed matcher should not match and should not panic.
        assert!(!matcher_matches("[", "write_file"));
        assert!(parse_denial("not json").is_none());
    }
}
