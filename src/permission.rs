//! Typed permission modes and centralized tool-effect authorization.
//!
//! Every adapter (CLI direct calls, print mode, REPL, MCP stdio/HTTP, desktop
//! UI, model tool loop) routes tool execution through `ToolRegistry::call`, so
//! evaluating the policy there guarantees restricted modes cannot mutate files
//! or spawn side-effecting work through any alias or indirect call.

use anyhow::{bail, Result};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionMode {
    Default,
    AcceptEdits,
    Plan,
    ReadOnly,
    BypassPermissions,
}

impl PermissionMode {
    /// Parse one of the documented spellings (Claude/OpenCode aliases and UI
    /// labels). Rejects empty and unknown values with an actionable error.
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!(
                "permission mode must not be empty (use default, acceptEdits, plan, readOnly or bypassPermissions)"
            );
        }
        let normalized: String = trimmed
            .chars()
            .filter(|c| !matches!(c, '-' | '_' | ' '))
            .flat_map(|c| c.to_lowercase())
            .collect();
        let mode = match normalized.as_str() {
            "default" | "ask" | "manual" | "normal" | "askeverytime" => PermissionMode::Default,
            "acceptedits" | "auto" | "workspacewrite" | "edit" | "accept" => {
                PermissionMode::AcceptEdits
            }
            "plan" | "planmode" | "planning" => PermissionMode::Plan,
            "readonly" | "read" | "ro" => PermissionMode::ReadOnly,
            "bypasspermissions" | "bypass" | "danger" | "dangerouslyskip"
            | "dangerouslyskippermissions" | "yolo" => PermissionMode::BypassPermissions,
            _ => bail!(
                "unknown permission mode `{raw}` (use default, acceptEdits, plan, readOnly or bypassPermissions)"
            ),
        };
        Ok(mode)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Plan => "plan",
            PermissionMode::ReadOnly => "readOnly",
            PermissionMode::BypassPermissions => "bypassPermissions",
        }
    }

    pub fn is_restricted(self) -> bool {
        matches!(self, PermissionMode::Plan | PermissionMode::ReadOnly)
    }

    /// UI preference label -> mode.
    pub fn from_ui_label(label: &str) -> Self {
        match label.trim().to_ascii_lowercase().as_str() {
            "read only" => PermissionMode::ReadOnly,
            "workspace write" => PermissionMode::AcceptEdits,
            _ => PermissionMode::Default,
        }
    }

    pub fn ui_label(self) -> &'static str {
        match self {
            PermissionMode::ReadOnly => "Read Only",
            PermissionMode::AcceptEdits | PermissionMode::BypassPermissions => "Workspace Write",
            PermissionMode::Default | PermissionMode::Plan => "Ask Every Time",
        }
    }
}

/// Effective policy for desktop UI controls: Plan mode always enforces Plan;
/// otherwise the permission selector maps to a typed mode. In particular,
/// "Read Only" maps to `ReadOnly` and "Ask Every Time" maps to `Default`,
/// which requires scoped approval in the UI.
pub fn effective_ui_mode(ui_mode: &str, permission_label: &str) -> PermissionMode {
    if ui_mode.trim().eq_ignore_ascii_case("plan mode") {
        PermissionMode::Plan
    } else {
        PermissionMode::from_ui_label(permission_label)
    }
}

/// Normalize `--agent` values into plan/build intent. Unknown values are rejected.
pub fn parse_agent_mode(raw: &str) -> Result<Option<bool>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "plan" | "plan-mode" | "planmode" => Ok(Some(true)),
        "build" | "code" | "default" | "general" => Ok(Some(false)),
        other => bail!("unknown --agent `{other}` (use build or plan)"),
    }
}

/// Resolve and validate the effective permission mode from config, explicit
/// `--permission-mode`, `--auto` and `--agent` flags. Conflicting options are
/// rejected rather than silently widening permissions.
pub fn resolve_effective_permission(
    config_raw: Option<&str>,
    permission_raw: Option<&str>,
    auto: bool,
    agent_raw: Option<&str>,
) -> Result<PermissionMode> {
    let config_mode = match config_raw {
        Some(raw) => Some(
            PermissionMode::parse(raw)
                .map_err(|e| anyhow::anyhow!("invalid permission_mode in config: {e}"))?,
        ),
        None => None,
    };
    let explicit = match permission_raw {
        Some(raw) => Some(PermissionMode::parse(raw)?),
        None => None,
    };
    let agent_plan = match agent_raw {
        Some(raw) => parse_agent_mode(raw)?,
        None => None,
    };
    if auto {
        if let Some(m) = explicit {
            if m != PermissionMode::AcceptEdits {
                bail!(
                    "conflicting permission options: --auto selects acceptEdits but --permission-mode selects {}",
                    m.as_str()
                );
            }
        }
        if agent_plan == Some(true) {
            bail!("conflicting permission options: --auto conflicts with --agent plan");
        }
    }
    if agent_plan == Some(true) {
        if let Some(m) = explicit {
            if m != PermissionMode::Plan {
                bail!(
                    "conflicting permission options: --agent plan conflicts with --permission-mode {}",
                    m.as_str()
                );
            }
        }
    }
    if agent_plan == Some(false) && explicit == Some(PermissionMode::Plan) {
        bail!(
            "conflicting permission options: --agent build conflicts with --permission-mode plan"
        );
    }
    let mut effective = explicit
        .or(if auto {
            Some(PermissionMode::AcceptEdits)
        } else {
            None
        })
        .or(if agent_plan == Some(true) {
            Some(PermissionMode::Plan)
        } else {
            None
        })
        .or(config_mode)
        .unwrap_or(PermissionMode::Default);
    if agent_plan == Some(false) && effective == PermissionMode::Plan && explicit.is_none() && !auto
    {
        effective = PermissionMode::Default;
    }
    Ok(effective)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Inspect files, workspace, sessions, resources or read-only network data.
    Read,
    /// Planning / interaction control tools (no workspace or external mutation).
    Control,
    /// Modifies workspace files, persistent stores, processes or launches agents.
    Mutate,
    /// Unclassified tools (plugin/custom/connector/proxied); denied in restricted modes.
    Unknown,
}

impl Effect {
    pub fn as_str(self) -> &'static str {
        match self {
            Effect::Read => "read",
            Effect::Control => "control",
            Effect::Mutate => "mutate",
            Effect::Unknown => "unknown",
        }
    }
}

fn action_of(args: &Value) -> String {
    args.get("action")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Classify a tool invocation centrally. Multiplexed management tools inspect
/// their `action` argument so read/list actions remain usable in restricted modes.
pub fn classify_call(name: &str, args: &Value) -> Effect {
    let n = name.trim();
    // Read-only workspace / web / diagnostics / explorer tools.
    match n {
        "read_file"
        | "list_dir"
        | "grep"
        | "read"
        | "read_image"
        | "glob"
        | "web_search"
        | "web_fetch"
        | "lsp"
        | "cordis_inspect"
        | "freefall_status"
        | "freefall_observe"
        | "freefall_tasks"
        | "freefall_task_status"
        | "list_mcp_resources"
        | "list_mcp_resource_templates"
        | "read_mcp_resource"
        | "skill"
        | "skills_list"
        | "list_session"
        | "list_workspace"
        | "session_search"
        | "session_trace"
        | "session_event_read"
        | "session_event_search"
        | "session_event_trace"
        | "get_goal"
        | "team_task_get"
        | "team_task_list"
        | "code_plan_get"
        | "code_plan_list"
        | "schedule_list"
        | "schedule_view"
        | "agent_status"
        | "agent_list"
        | "agent_wait"
        | "agent_output"
        | "list_agents"
        | "list_subagent_models"
        | "wait_agent"
        | "job_list"
        | "job_output"
        | "terminal_list"
        | "terminal_read" => return Effect::Read,
        _ => {}
    }
    // Control / planning interaction tools without workspace side effects.
    match n {
        "ask_user_question" | "present" | "exit_plan_mode" | "todo_write" => {
            return Effect::Control
        }
        _ => {}
    }
    // Mutating workspace / execution tools.
    match n {
        "write_file"
        | "edit_file"
        | "run_command"
        | "write"
        | "edit"
        | "apply_patch"
        | "str_replace_editor"
        | "bash"
        | "job_kill"
        | "enter_worktree"
        | "exit_worktree"
        | "run_code"
        | "workflow"
        | "ralph"
        | "agent_fork"
        | "subagent"
        | "send_message"
        | "interrupt_agent"
        | "agent_cancel"
        | "create_goal"
        | "update_goal"
        | "team_task_create"
        | "team_task_update"
        | "open_code_plan"
        | "load_workspace_dependencies"
        | "document_convert"
        | "document_recalculate"
        | "document_render"
        | "session_send_message"
        | "terminal_open"
        | "terminal_send"
        | "terminal_close"
        | "terminal_signal"
        | "mcp_connector_proxy" => return Effect::Mutate,
        _ => {}
    }
    if n.starts_with("terminal_") {
        return Effect::Mutate;
    }
    if n.starts_with("schedule_") {
        return match n {
            "schedule_list" | "schedule_view" => Effect::Read,
            _ => Effect::Mutate,
        };
    }
    if n.starts_with("freefall_") {
        return Effect::Mutate;
    }
    // Multiplexed managers: inspect `action`.
    // Personalized sidebar apps are UI state owned by Harness, not project
    // files; creating/managing them stays available in restricted modes while
    // list/get remain Read.
    if n == "sidebar_app_manager" {
        let action = action_of(args);
        return match action.as_str() {
            "list" | "get" => Effect::Read,
            "create" | "update" | "delete" | "add_item" | "toggle_item" | "delete_item"
            | "clear_completed" | "reset_items" | "write_preview" => Effect::Control,
            _ => Effect::Unknown,
        };
    }
    if matches!(
        n,
        "plugin_manager"
            | "plugin_market"
            | "project_manager"
            | "work_manager"
            | "design_manager"
            | "cowork_manager"
            | "custom_tool_manager"
            | "mcp_connector"
            | "agent_preset"
    ) {
        let action = action_of(args);
        return match action.as_str() {
            "list" | "list_plugins" | "list_bundles" | "list_versions" | "list_indexes" | "get"
            | "status" | "counts" | "catalog" | "apps" | "context" | "active" => Effect::Read,
            "create" | "update" | "delete" | "add" | "add_item" | "toggle_item" | "delete_item"
            | "clear_completed" | "reset_items" | "add_file" | "remove_file" | "attach_session"
            | "detach_session" | "import" | "connect" | "enable" | "disable" | "install"
            | "remove" | "install_bundle" | "remove_bundle" | "set_plugin" | "set_bundle"
            | "set_active" | "generate" | "write_preview" | "finish" | "publish" | "refresh"
            | "reload" | "uninstall" | "set_enabled" => Effect::Mutate,
            _ => Effect::Unknown,
        };
    }
    Effect::Unknown
}

/// Return a denial reason when `mode` restricts `name`/`args`.
pub fn denial_reason(mode: PermissionMode, name: &str, args: &Value) -> Option<String> {
    if !mode.is_restricted() {
        return None;
    }
    let effect = classify_call(name, args);
    match effect {
        Effect::Read | Effect::Control => None,
        Effect::Mutate => Some(format!(
            "permission denied: mode `{}` does not allow mutating tool `{name}` (effect: {})",
            mode.as_str(),
            effect.as_str()
        )),
        Effect::Unknown => Some(format!(
            "permission denied: tool `{name}` has unknown or mutating capabilities and is blocked in mode `{}`",
            mode.as_str()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_documented_and_alias_modes() {
        assert_eq!(
            PermissionMode::parse("default").unwrap(),
            PermissionMode::Default
        );
        assert_eq!(
            PermissionMode::parse("Accept-Edits").unwrap(),
            PermissionMode::AcceptEdits
        );
        assert_eq!(
            PermissionMode::parse("auto").unwrap(),
            PermissionMode::AcceptEdits
        );
        assert_eq!(PermissionMode::parse("PLAN").unwrap(), PermissionMode::Plan);
        assert_eq!(
            PermissionMode::parse("read_only").unwrap(),
            PermissionMode::ReadOnly
        );
        assert_eq!(
            PermissionMode::parse("read-only").unwrap(),
            PermissionMode::ReadOnly
        );
        assert_eq!(
            PermissionMode::parse("bypassPermissions").unwrap(),
            PermissionMode::BypassPermissions
        );
        assert_eq!(
            PermissionMode::parse("Workspace Write").unwrap(),
            PermissionMode::AcceptEdits
        );
        assert!(PermissionMode::parse("").is_err());
        assert!(PermissionMode::parse("   ").is_err());
        assert!(PermissionMode::parse("bogus").is_err());
    }

    #[test]
    fn resolves_and_rejects_conflicting_permission_inputs() {
        assert_eq!(
            resolve_effective_permission(None, None, false, None).unwrap(),
            PermissionMode::Default
        );
        assert_eq!(
            resolve_effective_permission(Some("plan"), None, false, None).unwrap(),
            PermissionMode::Plan
        );
        assert_eq!(
            resolve_effective_permission(Some("readOnly"), None, true, None).unwrap(),
            PermissionMode::AcceptEdits
        );
        assert_eq!(
            resolve_effective_permission(Some("plan"), None, false, Some("build")).unwrap(),
            PermissionMode::Default
        );
        assert_eq!(
            resolve_effective_permission(None, None, false, Some("plan")).unwrap(),
            PermissionMode::Plan
        );
        assert!(resolve_effective_permission(None, Some("bogus"), false, None).is_err());
        assert!(resolve_effective_permission(None, Some(""), false, None).is_err());
        assert!(resolve_effective_permission(Some("nonsense"), None, false, None).is_err());
        assert!(resolve_effective_permission(None, None, true, Some("plan")).is_err());
        assert!(resolve_effective_permission(None, Some("plan"), true, None).is_err());
        assert!(resolve_effective_permission(None, Some("plan"), false, Some("build")).is_err());
        assert!(resolve_effective_permission(None, None, false, Some("weird")).is_err());
    }

    #[test]
    fn ui_permission_mapping_and_plan_override_are_deterministic() {
        assert_eq!(
            effective_ui_mode("Standard mode", "Read Only"),
            PermissionMode::ReadOnly
        );
        assert_eq!(
            effective_ui_mode("Standard mode", "Workspace Write"),
            PermissionMode::AcceptEdits
        );
        assert_eq!(
            effective_ui_mode("Standard mode", "Ask Every Time"),
            PermissionMode::Default
        );
        assert_eq!(
            effective_ui_mode("Plan mode", "Workspace Write"),
            PermissionMode::Plan
        );
        assert_eq!(
            effective_ui_mode("Plan mode", "Ask Every Time"),
            PermissionMode::Plan
        );
        assert!(denial_reason(
            effective_ui_mode("Standard mode", "Read Only"),
            "write_file",
            &json!({"path": "x", "content": "y"})
        )
        .is_some());
    }

    #[test]
    fn classifies_reads_writes_and_managers() {
        assert_eq!(classify_call("read_file", &json!({})), Effect::Read);
        assert_eq!(classify_call("write_file", &json!({})), Effect::Mutate);
        assert_eq!(classify_call("bash", &json!({})), Effect::Mutate);
        assert_eq!(
            classify_call("project_manager", &json!({"action": "list"})),
            Effect::Read
        );
        assert_eq!(
            classify_call("project_manager", &json!({"action": "create"})),
            Effect::Mutate
        );
        assert_eq!(
            classify_call("some_proxy_tool", &json!({})),
            Effect::Unknown
        );
        assert!(denial_reason(PermissionMode::Plan, "write_file", &json!({})).is_some());
        assert!(denial_reason(PermissionMode::ReadOnly, "bash", &json!({})).is_some());
        assert!(denial_reason(PermissionMode::Plan, "read_file", &json!({})).is_none());
        assert!(denial_reason(PermissionMode::ReadOnly, "some_proxy_tool", &json!({})).is_some());
        assert!(denial_reason(PermissionMode::AcceptEdits, "write_file", &json!({})).is_none());
    }
}
