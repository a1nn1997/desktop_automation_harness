//! Desktop UI (egui/eframe), enabled by default with the `ui` feature.
//!
//! Visually mirrors the DeepSeek Harness desktop/web client: a 276px sidebar
//! with workspaces and sessions, a hero "Into the Unknown" composer, the
//! chat/trajectory conversation view with an Environment card, and DSH-style
//! Plugins, Automation tasks, Code review, Tools, Skills, Subagents and
//! Settings surfaces — while keeping every Harness capability (streaming
//! chat, tool calls, Freefall reconnect, plugins, schedules, plans,
//! `ask_user_question`, `open_code_plan` hotkey) functional.

mod chat;
mod pages;
mod settings;
mod sidebar;
mod slash_commands;
mod theme;
mod widgets;
mod workspace_pages;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use eframe::egui;
use eframe::egui::{Color32, Margin, Pos2, Rect};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent_orchestration::{AgentRequest, AgentState};
use crate::approval::{ApprovalDecision, ApprovalRequest};
use crate::chat::{AgentEvent, ChatSession, SessionUsage};
use crate::commands::CodePlan;
use crate::tools::freefall::{self, FreefallStatus};
use crate::tools::harness::TerminalOutcome;
use crate::AppRuntime;

use theme::{resolve_dark, Theme, ThemeMode};

pub fn run(runtime: AppRuntime, handle: tokio::runtime::Handle) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([980.0, 640.0])
            .with_title("Ann Harness"),
        ..Default::default()
    };
    eframe::run_native(
        "Ann Harness",
        options,
        Box::new(move |cc| {
            theme::setup_fonts(&cc.egui_ctx);
            let mut app = IdeApp::new(runtime, handle);
            app.load_prefs();
            app.apply_preview_env();
            app.applied_dark = None;
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow!("eframe failed: {e}"))
}

struct ToolOutcome {
    tool: String,
    ok: bool,
    is_error: bool,
    text: String,
}

struct AgentOutcome {
    id: String,
    state: AgentState,
    summary: String,
    output: String,
}

/// One event and repaint per outstanding burst. The first token is sent
/// immediately. Only contiguous text shares a buffer, never across tool events.
#[derive(Default, Clone)]
struct TextBatch(Arc<std::sync::Mutex<String>>);

impl TextBatch {
    fn append(&self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let notify = pending.is_empty();
        pending.push_str(text);
        notify
    }

    fn take(&self) -> String {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

enum UiEvent {
    SessionsListed(Vec<SessionRow>),
    ToolDone(ToolOutcome),
    AgentDone(AgentOutcome),
    Note(String),
    ChatText {
        turn_id: u64,
        text: TextBatch,
    },
    ChatToolStart {
        turn_id: u64,
        tool: String,
        arguments: Value,
    },
    ChatToolEnd {
        turn_id: u64,
        tool: String,
        is_error: bool,
        output: String,
    },
    ChatDone {
        turn_id: u64,
        answer: String,
        stop_reason: String,
        steps: usize,
        outcome: TerminalOutcome,
        usage_delta: SessionUsage,
        error: Option<String>,
    },
    /// Another process added turns to the open session.
    SessionReloaded {
        turn_id: u64,
    },
    ContextDone {
        message: String,
        error: Option<String>,
    },
    ModelsLoaded(std::result::Result<Vec<String>, String>),
    FreefallDone(FreefallStatus),
    Question {
        payload: Value,
        reply: tokio::sync::oneshot::Sender<Result<Value>>,
    },
    Approval {
        request: ApprovalRequest,
        reply: tokio::sync::oneshot::Sender<Result<ApprovalDecision>>,
    },
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Tab {
    Chat,
    Cowork,
    Projects,
    Work,
    Design,
    Agent,
    SidebarApp,
    Tools,
    Skills,
    Plugins,
    Plans,
    Tasks,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum PluginsTab {
    Installed,
    Connectors,
    Discover,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum SettingsTab {
    General,
    Models,
    AgentPresets,
    Remote,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum ChatView {
    Chat,
    Trajectory,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Popover {
    None,
    More,
    Model,
    Permission,
    Mode,
    Workspace,
    PluginAdd,
    TaskNew,
}

struct PendingQuestion {
    questions: Vec<Value>,
    reply: Option<tokio::sync::oneshot::Sender<Result<Value>>>,
    selected: Vec<Vec<String>>,
    free_text: Vec<String>,
}

struct PendingApproval {
    request: ApprovalRequest,
    reply: Option<tokio::sync::oneshot::Sender<Result<ApprovalDecision>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatKind {
    User,
    Assistant,
    Tool,
    ToolError,
    Error,
    Info,
}

#[derive(Clone)]
struct ChatEntry {
    kind: ChatKind,
    text: String,
    args: String,
    detail: String,
    expanded: bool,
    time: String,
    turn_usage_label: Option<String>,
    /// Height from the last layout and what it was measured for. Lets the
    /// transcript skip entries outside the visible area.
    measured: Option<(chat::LayoutKey, f32)>,
}

impl ChatEntry {
    fn new(kind: ChatKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            args: String::new(),
            detail: String::new(),
            expanded: false,
            time: chrono::Local::now().format("%H:%M").to_string(),
            turn_usage_label: None,
            measured: None,
        }
    }
}

#[derive(Clone)]
struct SessionRow {
    id: String,
    title: String,
}

#[derive(Serialize, Deserialize, Default)]
struct UiPrefs {
    #[serde(default)]
    theme: String,
    #[serde(default)]
    font_px: Option<u8>,
    #[serde(default)]
    permission: Option<String>,
    #[serde(default)]
    work_details: Option<bool>,
    #[serde(default)]
    collapse_work: Option<String>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    model_roster: Option<Vec<String>>,
    #[serde(default)]
    review_model: Option<String>,
    #[serde(default)]
    review_depth: Option<String>,
    #[serde(default)]
    review_security: Option<bool>,
    #[serde(default)]
    agent_preset_id: Option<String>,
    #[serde(default)]
    agent_model: Option<String>,
}

/// Git status entry parsed from `git status --porcelain=v1 -z`.
/// Path identity is kept raw (NUL-delimited) so names with spaces, tabs, newlines
/// or Unicode survive exactly; display escaping is applied only at render time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitStatusEntry {
    pub index: char,
    pub worktree: char,
    pub path: String,
    pub original_path: Option<String>,
}

pub(crate) fn parse_git_status_porcelain_v1_z(raw: &[u8]) -> Result<Vec<GitStatusEntry>, String> {
    let records: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    let mut entries = Vec::new();
    let mut idx = 0usize;
    while idx < records.len() {
        let record = records[idx];
        idx += 1;
        if record.is_empty() {
            continue;
        }
        if record.len() < 4 || record[2] != b' ' {
            return Err(format!(
                "malformed git porcelain record (expected `XY <path>`): {:?}",
                String::from_utf8_lossy(record)
            ));
        }
        let index = record[0] as char;
        let worktree = record[1] as char;
        let path = String::from_utf8_lossy(&record[3..]).into_owned();
        let original_path = if matches!(index, 'R' | 'C') || matches!(worktree, 'R' | 'C') {
            let Some(source) = records.get(idx) else {
                return Err(format!(
                    "malformed git porcelain rename/copy record missing source path for `{path}`"
                ));
            };
            if source.is_empty() {
                return Err(format!(
                    "malformed git porcelain rename/copy record with empty source path for `{path}`"
                ));
            }
            idx += 1;
            Some(String::from_utf8_lossy(source).into_owned())
        } else {
            None
        };
        entries.push(GitStatusEntry {
            index,
            worktree,
            path,
            original_path,
        });
    }
    Ok(entries)
}

pub(crate) fn escape_git_path_for_display(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn git_status_summary_lines(entries: &[GitStatusEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|e| {
            let mut line = format!(
                "{}{} {}",
                e.index,
                e.worktree,
                escape_git_path_for_display(&e.path)
            );
            if let Some(source) = &e.original_path {
                line.push_str(&format!(" <- {}", escape_git_path_for_display(source)));
            }
            line
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitHealth {
    Loading,
    Clean,
    Changed,
    Unavailable,
    Failed,
}

pub(crate) fn git_retry_status_message(
    health: GitHealth,
    changed_count: usize,
    error: Option<&str>,
) -> String {
    match health {
        GitHealth::Clean => "Refreshed repository status: working tree clean".into(),
        GitHealth::Changed => format!(
            "Refreshed repository status: {changed_count} changed file(s)"
        ),
        GitHealth::Loading => "Refreshing repository status...".into(),
        GitHealth::Unavailable => error
            .filter(|e| !e.trim().is_empty())
            .map(|e| format!("Repository status unavailable: {}", truncate(e, 180)))
            .unwrap_or_else(|| "Repository status unavailable: git is not installed or this workspace is not a Git repository".into()),
        GitHealth::Failed => error
            .filter(|e| !e.trim().is_empty())
            .map(|e| format!("Repository status refresh failed: {}", truncate(e, 180)))
            .unwrap_or_else(|| "Repository status refresh failed; previous data preserved as stale".into()),
    }
}

pub(crate) fn permission_display_label(mode: crate::permission::PermissionMode) -> &'static str {
    match mode {
        crate::permission::PermissionMode::Plan => "Plan (restricted)",
        crate::permission::PermissionMode::ReadOnly => "Read Only",
        crate::permission::PermissionMode::Default => "Ask Every Time",
        crate::permission::PermissionMode::AcceptEdits => "Workspace Write",
        crate::permission::PermissionMode::BypassPermissions => "Bypass Permissions",
    }
}

pub(crate) fn permission_restriction_explanation(
    mode: crate::permission::PermissionMode,
    saved_preference: &str,
) -> String {
    match mode {
        crate::permission::PermissionMode::Plan => format!(
            "Plan mode is active: workspace mutations are blocked until you switch to Standard mode. Saved permission preference: {saved_preference}."
        ),
        crate::permission::PermissionMode::ReadOnly => format!(
            "Read Only is enforced: workspace writes and mutations are blocked. Saved permission preference: {saved_preference}."
        ),
        crate::permission::PermissionMode::Default => format!(
            "Ask Every Time governs mutating tools; each action requires a scoped approval. Saved permission preference: {saved_preference}."
        ),
        crate::permission::PermissionMode::AcceptEdits => format!(
            "Workspace Write permits workspace edits under the execution policy. Saved permission preference: {saved_preference}."
        ),
        crate::permission::PermissionMode::BypassPermissions => format!(
            "Bypass Permissions skips approval prompts; use with care. Saved permission preference: {saved_preference}."
        ),
    }
}

pub(crate) struct UiContextCapacity {
    pub input_budget: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct GitStatusSnapshot {
    pub entries: Vec<GitStatusEntry>,
    pub summary: String,
    pub health: GitHealth,
    pub error: Option<String>,
}

/// Collect Git health and changed-file data from one `git status
/// --porcelain=v1 -z` parse. Failures never fabricate a clean/changed state.
pub(crate) fn collect_git_status(root: &std::path::Path) -> GitStatusSnapshot {
    let status = std::process::Command::new("git")
        .args(["status", "--porcelain=v1", "-z"])
        .current_dir(root)
        .output();
    let out = match status {
        Ok(out) => out,
        Err(err) => {
            let (health, message) = if err.kind() == std::io::ErrorKind::NotFound {
                (
                    GitHealth::Unavailable,
                    "git is not installed or not on PATH; install git to enable repository status"
                        .to_string(),
                )
            } else {
                (
                    GitHealth::Failed,
                    format!("could not run git status: {err}"),
                )
            };
            return GitStatusSnapshot {
                entries: Vec::new(),
                summary: String::new(),
                health,
                error: Some(message),
            };
        }
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = if stderr.to_ascii_lowercase().contains("not a git repository") {
            format!("not a Git repository: {stderr}")
        } else if stderr.is_empty() {
            format!("git status failed with {}", out.status)
        } else {
            stderr
        };
        let health = if msg.to_ascii_lowercase().contains("not a git repository") {
            GitHealth::Unavailable
        } else {
            GitHealth::Failed
        };
        return GitStatusSnapshot {
            entries: Vec::new(),
            summary: String::new(),
            health,
            error: Some(msg),
        };
    }
    let entries = match parse_git_status_porcelain_v1_z(&out.stdout) {
        Ok(entries) => entries,
        Err(err) => {
            return GitStatusSnapshot {
                entries: Vec::new(),
                summary: String::new(),
                health: GitHealth::Failed,
                error: Some(err),
            };
        }
    };
    let mut summary = String::new();
    if entries.is_empty() {
        summary.push_str("Working tree clean (no uncommitted changes).\n");
    } else {
        summary.push_str("git status --porcelain=v1 -z:\n");
        summary.push_str(&truncate(
            &git_status_summary_lines(&entries).join("\n"),
            4000,
        ));
        summary.push('\n');
    }
    if let Ok(diff) = std::process::Command::new("git")
        .args(["diff", "--stat"])
        .current_dir(root)
        .output()
    {
        if diff.status.success() {
            let text = String::from_utf8_lossy(&diff.stdout);
            if !text.trim().is_empty() {
                summary.push_str("\ngit diff --stat:\n");
                summary.push_str(&truncate(text.trim(), 4000));
                summary.push('\n');
            }
        }
    }
    let health = if entries.is_empty() {
        GitHealth::Clean
    } else {
        GitHealth::Changed
    };
    GitStatusSnapshot {
        entries,
        summary,
        health,
        error: None,
    }
}

pub(crate) fn build_review_prompt(
    security: bool,
    security_pref: bool,
    depth_label: &str,
    changed_files: &[String],
    git_summary: &str,
) -> String {
    let security_focus = security || security_pref;
    let depth = match depth_label {
        "Quick" => "Be quick: focus on the highest-risk changes and obvious defects.",
        "Deep" => "Be thorough: trace call sites, edge cases, error handling, concurrency, performance and test coverage.",
        _ => "Give a balanced, focused review of the changed files.",
    };
    let kind = if security {
        "security review"
    } else {
        "code review"
    };
    let focus = if security_focus {
        "Pay special attention to injection, path traversal, secret exposure, unsafe shell usage and authorization gaps."
    } else {
        "Look for concrete bugs, regressions, missing tests and maintainability risks."
    };
    let files = if changed_files.is_empty() {
        "(no changed files detected by git)".to_string()
    } else {
        changed_files
            .iter()
            .take(60)
            .map(|f| format!("- {f}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "Please perform a {kind} of the current workspace. {depth} {focus}\n\nChanged files:\n{files}\n\nGit summary:\n{}\n\nInspect the relevant files and diffs directly, then report findings with file paths and suggested fixes. If no issues are found, say so explicitly.",
        if git_summary.trim().is_empty() {
            "(no git summary available)"
        } else {
            git_summary.trim()
        }
    )
}

pub(crate) fn format_turn_usage_label(usage: &SessionUsage) -> String {
    if usage.total_tokens == 0 && usage.requests > 0 {
        "Turn usage unavailable (provider omitted usage)".to_string()
    } else {
        let mut label = format!("Turn {} tok", usage.total_tokens);
        // One request: the turn's output is the final output. Several requests:
        // the total spans tool-calling steps, so both are shown.
        let last = if usage.requests == 1 {
            Some(usage.completion_tokens)
        } else {
            label.push_str(&format!(" · total output {} tok", usage.completion_tokens));
            usage.final_completion_tokens
        };
        if let Some(last) = last {
            label.push_str(&format!(" · final output {last} tok"));
        }
        label
    }
}

pub(crate) fn format_session_usage_label(usage: &SessionUsage) -> String {
    if usage.total_tokens == 0 && usage.requests > 0 {
        "Session usage unavailable (provider omitted usage)".to_string()
    } else {
        format!("Session {} tok", usage.total_tokens)
    }
}

/// Workspace and conversation that own a draft. A conversation is a stored
/// session, or a temporary identity for a new one that has not been sent yet.
type DraftKey = (std::path::PathBuf, String);

/// Marks temporary identities. Session ids cannot contain a colon, so the two
/// never collide and a temporary identity can never be stored as a session.
const NEW_DRAFT_PREFIX: &str = "new:";

fn new_draft_id() -> String {
    format!("{NEW_DRAFT_PREFIX}{}", uuid::Uuid::new_v4().simple())
}

/// Unsent composer text of a conversation that is not open right now.
struct Draft {
    key: DraftKey,
    text: String,
    /// Project a new conversation will be attached to.
    project_id: Option<String>,
}

struct IdeApp {
    runtime: AppRuntime,
    handle: tokio::runtime::Handle,
    tab: Tab,
    events_tx: Sender<UiEvent>,
    events_rx: Receiver<UiEvent>,
    status: String,
    status_at: Instant,
    last_status_seen: String,

    // Shell / appearance
    theme_mode: ThemeMode,
    applied_dark: Option<bool>,
    font_px: u8,
    permission: String,
    /// Restricted startup policy (config/env/CLI) that must win over a saved
    /// permissive UI preference until the user explicitly changes permission.
    startup_restricted_override: Option<crate::permission::PermissionMode>,
    work_details: bool,
    collapse_work: String,
    sidebar_open: bool,
    sidebar_search: String,
    sidebar_search_open: bool,
    popover: Popover,
    popover_anchor: Rect,
    settings_open: bool,
    settings_tab: SettingsTab,

    // Chat
    chat: Arc<tokio::sync::Mutex<ChatSession>>,
    initial_prompt: Option<String>,
    initial_cowork_goal: Option<String>,
    session_id: String,
    sessions_list: Vec<SessionRow>,
    sessions_loading: bool,
    /// Context estimate for the status strip. Building it scans the skill
    /// directories, so it is not repeated on every frame.
    occupancy: Option<(Instant, usize)>,
    pending_question: Option<PendingQuestion>,
    pending_approvals: VecDeque<PendingApproval>,
    chat_entries: Vec<ChatEntry>,
    chat_input: String,
    /// Selected row in the composer slash-command palette.
    slash_selected: usize,
    /// Input value for which the slash palette was dismissed with Escape.
    slash_suppressed: String,
    /// Unsent composer text of inactive sessions. Memory only, never written to
    /// disk and never submitted automatically.
    drafts: Vec<Draft>,
    /// Temporary identity of the open conversation while it has no session.
    draft_id: String,
    /// Changes with every conversation switch so the composer widget never
    /// carries undo history or cursor state into another conversation.
    composer_epoch: u64,
    chat_busy: bool,
    chat_stream_open: bool,
    chat_turn_had_text: bool,
    chat_model: String,
    chat_provider: String,
    models: Vec<String>,
    models_loading: bool,
    chat_view: ChatView,
    mode: String,
    turn_count: u32,
    total_steps: usize,
    turn_started: Option<Instant>,
    last_turn_secs: Option<f32>,

    // Freefall reconnect
    freefall_busy: bool,

    // Settings / preferences
    language: String,
    model_roster: Vec<String>,
    base_system_prompt: String,
    chat_cancel: Arc<AtomicBool>,
    chat_turn_id: u64,
    chat_project_id: Option<String>,
    session_usage: SessionUsage,
    turn_usage: SessionUsage,

    // Co-work page
    cowork_app: String,
    cowork_title: String,
    cowork_goal: String,
    cowork_project_id: String,
    cowork_work_item_id: String,
    cowork_model: String,
    cowork_preset_id: String,
    cowork_selected: Option<String>,
    cowork_cancel_flags: std::collections::HashMap<String, Arc<AtomicBool>>,

    // Projects page
    projects_selected: Option<String>,
    project_form_open: bool,
    project_form_editing: Option<String>,
    project_form_name: String,
    project_form_description: String,
    project_form_instructions: String,
    project_form_error: String,
    project_file_name: String,
    project_file_content: String,
    project_file_error: String,

    // Work page
    work_selected: Option<String>,
    work_form_open: bool,
    work_form_editing: Option<String>,
    work_form_title: String,
    work_form_description: String,
    work_form_status: String,
    work_form_priority: String,
    work_form_project_id: String,
    work_form_preset_id: String,
    work_form_model: String,
    work_form_notes: String,
    work_form_error: String,
    work_filter_status: String,
    work_search: String,

    // Design page
    design_selected: Option<String>,
    design_new_title: String,
    design_new_brief: String,
    design_new_kind: String,
    design_new_style: String,
    design_new_accent: String,
    design_title: String,
    design_brief: String,
    design_kind: String,
    design_style: String,
    design_accent: String,
    design_error: String,
    design_html_edit: String,
    design_notes_edit: String,
    design_loaded_id: Option<String>,

    // User-created apps in the sidebar (personalized pages)
    selected_sidebar_app: Option<String>,
    sidebar_app_input: String,
    sidebar_app_filter: String,
    settings_provider_url: String,
    settings_api_key: String,
    settings_new_model: String,
    settings_remote_addr: String,
    settings_remote_token: String,
    remote_server: Option<tokio::task::JoinHandle<()>>,
    settings_preset_editing: Option<String>,
    settings_preset_name: String,
    settings_preset_desc: String,
    settings_preset_model: String,
    settings_preset_agent: String,
    settings_preset_permission: String,
    settings_preset_prompt: String,
    settings_preset_error: String,

    // Plugins page
    plugins_tab: PluginsTab,
    plugin_path_input: String,
    plugin_error: String,
    market_index_input: String,
    connector_dialog: Option<String>,
    connector_form_name: String,
    connector_form_description: String,
    connector_form_transport: String,
    connector_form_command: String,
    connector_form_args: String,
    connector_form_env: String,
    connector_form_url: String,
    connector_form_token: String,
    connector_form_enabled: bool,
    connector_form_error: String,
    connector_import_text: String,
    connector_busy: bool,

    // Agent page
    agent_prompt: String,
    agent_wait: bool,
    agent_busy: bool,
    agent_log: Vec<String>,
    agent_output: String,
    agent_preset_id: String,
    agent_model: String,

    // Tools page
    tool_names: Vec<String>,
    selected_tool: Option<String>,
    tool_search: String,
    tool_args: String,
    tool_busy: bool,
    tool_result: String,
    tool_result_error: bool,
    tool_form_open: bool,
    tool_form_editing: Option<String>,
    tool_form_name: String,
    tool_form_description: String,
    tool_form_command: String,
    tool_form_schema: String,
    tool_form_timeout: String,
    tool_form_error: String,

    // Skills page
    skill_form_open: bool,
    skill_form_editing: Option<String>,
    skill_form_name: String,
    skill_form_description: String,
    skill_form_when: String,
    skill_form_body: String,
    skill_form_error: String,

    // Code review / plans page
    plan_topic: String,
    plan: Option<CodePlan>,
    plan_list: Vec<CodePlan>,
    review_model: String,
    review_depth: String,
    review_security: bool,
    review_summary: String,
    review_changed_files: Vec<String>,
    review_summary_loaded: Option<Instant>,
    git_health: GitHealth,
    git_error: Option<String>,
    git_stale: bool,

    // Automation tasks page
    tasks: Vec<crate::scheduled_tasks::ScheduledTask>,
    task_title: String,
    task_prompt: String,
    task_every_mins: String,
    task_error: String,
    task_freq: String,
    task_time: String,
    task_weekday: String,
    task_target: String,
    task_model: String,
    last_refresh: Instant,
}

impl IdeApp {
    fn new(runtime: AppRuntime, handle: tokio::runtime::Handle) -> Self {
        let (events_tx, events_rx) = channel();
        let tool_names: Vec<String> = runtime
            .registry
            .descriptors()
            .into_iter()
            .map(|d| d.name)
            .collect();
        let plan = runtime.plans.current();
        let plan_list = runtime.plans.list();
        let tasks = runtime.scheduler.list();
        let status = format!(
            "Workspace {} · {} tools · Freefall {}",
            runtime.workspace_root.display(),
            runtime.registry.len(),
            {
                let ff = runtime.freefall_status();
                if ff.connected {
                    format!("connected ({} tools)", ff.tool_count)
                } else {
                    "not connected".to_string()
                }
            }
        );
        let mut chat_session = ChatSession::new(&runtime.workspace_root, &runtime.registry.names())
            .with_integrations(runtime.skills.clone(), runtime.plugins.clone());
        let base_system_prompt = chat_session.system_prompt.clone();
        let active_preset = runtime.agent_presets.active();
        let agent_preset_id = active_preset
            .as_ref()
            .map(|p| p.id.clone())
            .unwrap_or_default();
        let preset_model = active_preset.as_ref().and_then(|p| p.model.clone());
        if let Some(preset) = &active_preset {
            if !preset.system_prompt.trim().is_empty() {
                chat_session.system_prompt = format!(
                    "{}\n\n# Active agent preset: {}\n{}",
                    base_system_prompt,
                    preset.name,
                    preset.system_prompt.trim()
                );
            }
            if let Some(model) = &preset.model {
                if !model.trim().is_empty() {
                    runtime.harness.set_model(model);
                }
            }
        }
        let chat_cancel = chat_session.cancel_flag.clone();
        let chat = Arc::new(tokio::sync::Mutex::new(chat_session));
        // Interactive ask_user_question: forward questions to the UI thread and
        // await the user's answer through a oneshot channel.
        {
            let tx = events_tx.clone();
            runtime
                .task_state
                .set_question_handler(Arc::new(move |payload| {
                    let tx = tx.clone();
                    Box::pin(async move {
                        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                        tx.send(UiEvent::Question {
                            payload,
                            reply: reply_tx,
                        })
                        .map_err(|_| {
                            anyhow!("desktop UI is not available to answer the question")
                        })?;
                        reply_rx
                            .await
                            .map_err(|_| anyhow!("the question was cancelled"))?
                    })
                }));
        }
        // Native desktop approval cards for AskEveryTime (Default) mode:
        // forward governed tool requests to the UI thread and await a scoped,
        // expiring decision. The registry independently re-validates it.
        {
            let tx = events_tx.clone();
            runtime
                .registry
                .set_approval_handler(Arc::new(move |request: ApprovalRequest| {
                    let tx = tx.clone();
                    Box::pin(async move {
                        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                        tx.send(UiEvent::Approval {
                            request,
                            reply: reply_tx,
                        })
                        .map_err(|_| {
                            anyhow!("desktop UI is not available to approve governed actions")
                        })?;
                        reply_rx.await.map_err(|_| {
                            anyhow!("approval request was cancelled before a decision")
                        })?
                    })
                }));
        }
        let chat_model = runtime.harness.config().model;
        let chat_provider = runtime.harness.provider_label();
        let models = vec![chat_model.clone()];
        let mode = if runtime.task_state.plan_mode() {
            "Plan mode".to_string()
        } else {
            "Standard mode".to_string()
        };
        let settings_provider_url = runtime.harness.config().base_url;
        let settings_remote_addr = runtime.config.http_addr.clone();
        let settings_remote_token = runtime.config.http_token.clone().unwrap_or_default();
        let agent_model = preset_model
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| chat_model.clone());
        let review_model_init = chat_model.clone();
        let agent_preset_id_init = agent_preset_id.clone();

        let harness = runtime.harness.clone();
        let tx_models = events_tx.clone();
        handle.spawn(async move {
            let res = harness.list_models().await.map_err(|e| format!("{e:#}"));
            let _ = tx_models.send(UiEvent::ModelsLoaded(res));
        });

        let app = Self {
            runtime,
            handle,
            tab: Tab::Chat,
            events_tx,
            events_rx,
            status,
            status_at: Instant::now() - Duration::from_secs(10),
            last_status_seen: String::new(),
            theme_mode: ThemeMode::System,
            applied_dark: None,
            font_px: 14,
            permission: "Workspace Write".into(),
            startup_restricted_override: None,
            work_details: true,
            collapse_work: "On completion".into(),
            sidebar_open: true,
            sidebar_search: String::new(),
            sidebar_search_open: false,
            popover: Popover::None,
            popover_anchor: Rect::NOTHING,
            settings_open: false,
            settings_tab: SettingsTab::General,
            chat,
            initial_prompt: std::env::var("HARNESS_UI_PROMPT")
                .ok()
                .filter(|p| !p.trim().is_empty()),
            initial_cowork_goal: std::env::var("HARNESS_UI_COWORK_PROMPT")
                .ok()
                .filter(|p| !p.trim().is_empty()),
            session_id: String::new(),
            sessions_list: Vec::new(),
            sessions_loading: false,
            occupancy: None,
            pending_question: None,
            pending_approvals: VecDeque::new(),
            chat_entries: Vec::new(),
            chat_input: String::new(),
            slash_selected: 0,
            slash_suppressed: String::new(),
            drafts: Vec::new(),
            draft_id: new_draft_id(),
            composer_epoch: 0,
            chat_busy: false,
            chat_stream_open: false,
            chat_turn_had_text: false,
            chat_model,
            chat_provider,
            models,
            models_loading: true,
            chat_view: ChatView::Chat,
            mode,
            turn_count: 0,
            total_steps: 0,
            turn_started: None,
            last_turn_secs: None,
            freefall_busy: false,
            language: "English".into(),
            model_roster: Vec::new(),
            base_system_prompt,
            chat_cancel,
            chat_turn_id: 0,
            chat_project_id: None,
            session_usage: SessionUsage::default(),
            turn_usage: SessionUsage::default(),
            cowork_app: "chat".into(),
            cowork_title: String::new(),
            cowork_goal: String::new(),
            cowork_project_id: String::new(),
            cowork_work_item_id: String::new(),
            cowork_model: String::new(),
            cowork_preset_id: agent_preset_id_init.clone(),
            cowork_selected: None,
            cowork_cancel_flags: std::collections::HashMap::new(),
            projects_selected: None,
            project_form_open: false,
            project_form_editing: None,
            project_form_name: String::new(),
            project_form_description: String::new(),
            project_form_instructions: String::new(),
            project_form_error: String::new(),
            project_file_name: String::new(),
            project_file_content: String::new(),
            project_file_error: String::new(),
            work_selected: None,
            work_form_open: false,
            work_form_editing: None,
            work_form_title: String::new(),
            work_form_description: String::new(),
            work_form_status: "backlog".into(),
            work_form_priority: "medium".into(),
            work_form_project_id: String::new(),
            work_form_preset_id: String::new(),
            work_form_model: String::new(),
            work_form_notes: String::new(),
            work_form_error: String::new(),
            work_filter_status: "all".into(),
            work_search: String::new(),
            design_selected: None,
            design_new_title: String::new(),
            design_new_brief: String::new(),
            design_new_kind: "landing".into(),
            design_new_style: "minimal".into(),
            design_new_accent: "#ff5a1f".into(),
            design_title: String::new(),
            design_brief: String::new(),
            design_kind: "landing".into(),
            design_style: "minimal".into(),
            design_accent: "#ff5a1f".into(),
            design_error: String::new(),
            design_html_edit: String::new(),
            design_notes_edit: String::new(),
            design_loaded_id: None,
            selected_sidebar_app: None,
            sidebar_app_input: String::new(),
            sidebar_app_filter: "all".into(),
            settings_provider_url,
            settings_api_key: String::new(),
            settings_new_model: String::new(),
            settings_remote_addr,
            settings_remote_token,
            remote_server: None,
            settings_preset_editing: None,
            settings_preset_name: String::new(),
            settings_preset_desc: String::new(),
            settings_preset_model: String::new(),
            settings_preset_agent: String::new(),
            settings_preset_permission: "Workspace Write".into(),
            settings_preset_prompt: String::new(),
            settings_preset_error: String::new(),
            plugins_tab: PluginsTab::Installed,
            plugin_path_input: String::new(),
            plugin_error: String::new(),
            market_index_input: String::new(),
            connector_dialog: None,
            connector_form_name: String::new(),
            connector_form_description: String::new(),
            connector_form_transport: "stdio".into(),
            connector_form_command: String::new(),
            connector_form_args: String::new(),
            connector_form_env: String::new(),
            connector_form_url: String::new(),
            connector_form_token: String::new(),
            connector_form_enabled: true,
            connector_form_error: String::new(),
            connector_import_text: String::new(),
            connector_busy: false,
            agent_prompt: String::new(),
            agent_wait: true,
            agent_busy: false,
            agent_log: Vec::new(),
            agent_output: String::new(),
            agent_preset_id,
            agent_model,
            tool_names,
            selected_tool: None,
            tool_search: String::new(),
            tool_args: "{}".into(),
            tool_busy: false,
            tool_result: String::new(),
            tool_result_error: false,
            tool_form_open: false,
            tool_form_editing: None,
            tool_form_name: String::new(),
            tool_form_description: String::new(),
            tool_form_command: String::new(),
            tool_form_schema: "{\"type\": \"object\", \"properties\": {}}".into(),
            tool_form_timeout: "120".into(),
            tool_form_error: String::new(),
            skill_form_open: false,
            skill_form_editing: None,
            skill_form_name: String::new(),
            skill_form_description: String::new(),
            skill_form_when: String::new(),
            skill_form_body: String::new(),
            skill_form_error: String::new(),
            plan_topic: String::new(),
            plan,
            plan_list,
            review_model: review_model_init,
            review_depth: "Standard".into(),
            review_security: false,
            review_summary: String::new(),
            review_changed_files: Vec::new(),
            review_summary_loaded: None,
            git_health: GitHealth::Loading,
            git_error: None,
            git_stale: false,
            tasks,
            task_title: String::new(),
            task_prompt: String::new(),
            task_every_mins: "60".into(),
            task_error: String::new(),
            task_freq: "minutes".into(),
            task_time: "09:00".into(),
            task_weekday: "MO".into(),
            task_target: "new_once".into(),
            task_model: String::new(),
            last_refresh: Instant::now(),
        };
        let mut app = app;
        app.last_status_seen = app.status.clone();
        app.refresh_review_summary();
        app
    }

    /// Optional screenshot/demo mode driven by `HARNESS_UI_PREVIEW`
    /// (comma-separated tokens such as `plugins`, `settings`, `chat`, `dark`).
    fn apply_preview_env(&mut self) {
        let Ok(spec) = std::env::var("HARNESS_UI_PREVIEW") else {
            return;
        };
        for token in spec.split(',').map(|s| s.trim().to_ascii_lowercase()) {
            match token.as_str() {
                "plugins" => self.tab = Tab::Plugins,
                "tasks" => self.tab = Tab::Tasks,
                "plans" => self.tab = Tab::Plans,
                "tools" => {
                    self.tab = Tab::Tools;
                    if self.selected_tool.is_none() {
                        self.selected_tool = self.tool_names.first().cloned();
                        if let Some(d) = self
                            .runtime
                            .registry
                            .descriptors()
                            .into_iter()
                            .find(|d| Some(&d.name) == self.selected_tool.as_ref())
                        {
                            self.tool_args = example_from_schema(&d.input_schema.to_string());
                        }
                    }
                }
                "skills" => self.tab = Tab::Skills,
                "agent" => self.tab = Tab::Agent,
                "settings" => {
                    self.settings_open = true;
                    self.settings_tab = SettingsTab::General;
                }
                "settings-models" => {
                    self.settings_open = true;
                    self.settings_tab = SettingsTab::Models;
                }
                "settings-presets" => {
                    self.settings_open = true;
                    self.settings_tab = SettingsTab::AgentPresets;
                }
                "settings-remote" => {
                    self.settings_open = true;
                    self.settings_tab = SettingsTab::Remote;
                }
                "cowork" => self.tab = Tab::Cowork,
                "projects" => self.tab = Tab::Projects,
                "project-new" => {
                    self.tab = Tab::Projects;
                    self.project_form_open = true;
                }
                "work" => self.tab = Tab::Work,
                "work-new" => {
                    self.tab = Tab::Work;
                    self.work_form_open = true;
                }
                "design" => self.tab = Tab::Design,
                "sidebar-app" => {
                    if let Some(first) = self.runtime.sidebar_apps.list().into_iter().next() {
                        self.selected_sidebar_app = Some(first.id);
                        self.tab = Tab::SidebarApp;
                    }
                }
                "design-sample" => {
                    self.tab = Tab::Design;
                    if self.runtime.designs.list().is_empty() {
                        if let Ok(d) = self.runtime.designs.create(
                            "Ann Harness Launch",
                            "A local-first AI desktop that works alongside you across chat, code, projects, work and design.",
                            "landing",
                            "minimal",
                            "#ff5a1f",
                        ) {
                            self.design_selected = Some(d.id);
                        }
                    } else if let Some(d) = self.runtime.designs.list().first() {
                        self.design_selected = Some(d.id.clone());
                    }
                }
                "connectors" => {
                    self.tab = Tab::Plugins;
                    self.plugins_tab = PluginsTab::Connectors;
                }
                "discover" => {
                    self.tab = Tab::Plugins;
                    self.plugins_tab = PluginsTab::Discover;
                }
                "installed" => {
                    self.tab = Tab::Plugins;
                    self.plugins_tab = PluginsTab::Installed;
                }
                "connector-add" | "connector-import" | "connector-custom" => {
                    self.tab = Tab::Plugins;
                    self.plugins_tab = PluginsTab::Connectors;
                    self.connector_dialog =
                        Some(token.trim_start_matches("connector-").to_string());
                }
                "tool-add" => {
                    self.tab = Tab::Tools;
                    self.tool_form_open = true;
                }
                "skill-add" => {
                    self.tab = Tab::Skills;
                    self.skill_form_open = true;
                }
                "review" => self.tab = Tab::Plans,
                "more" => self.popover = Popover::More,
                "plugin-add" => {
                    self.tab = Tab::Plugins;
                    self.popover = Popover::PluginAdd;
                    self.popover_anchor =
                        Rect::from_min_size(Pos2::new(1180.0, 190.0), egui::vec2(120.0, 34.0));
                }
                "task-new" => {
                    self.tab = Tab::Tasks;
                    self.popover = Popover::TaskNew;
                    self.popover_anchor =
                        Rect::from_min_size(Pos2::new(1180.0, 190.0), egui::vec2(120.0, 34.0));
                }
                "model" => {
                    self.popover = Popover::Model;
                    self.popover_anchor =
                        Rect::from_min_size(Pos2::new(1300.0, 690.0), egui::vec2(140.0, 24.0));
                }
                "permission" => {
                    self.popover = Popover::Permission;
                    self.popover_anchor =
                        Rect::from_min_size(Pos2::new(760.0, 730.0), egui::vec2(140.0, 24.0));
                }
                "nosidebar" => self.sidebar_open = false,
                "dark" => self.theme_mode = ThemeMode::Dark,
                "light" => self.theme_mode = ThemeMode::Light,
                "nofreefall" => {
                    self.runtime.set_freefall_status(FreefallStatus {
                        enabled: true,
                        connected: false,
                        tool_count: 0,
                        transport: "stdio".into(),
                        session_socket_present: false,
                        error: Some("Git and change request details may be out of date".into()),
                    });
                }
                "chat" | "dark-chat" | "trajectory" => {
                    if token == "dark-chat" {
                        self.theme_mode = ThemeMode::Dark;
                    }
                    self.session_id = "preview-session".into();
                    self.sessions_list = vec![
                        SessionRow {
                            id: "preview-session".into(),
                            title: "Refactor the MCP bridge".into(),
                        },
                        SessionRow {
                            id: "s2".into(),
                            title: "Explain workspace layout".into(),
                        },
                    ];
                    self.turn_count = 2;
                    self.total_steps = 2;
                    self.last_turn_secs = Some(14.0);
                    self.chat_entries = vec![
                        ChatEntry::new(ChatKind::User, "Inspect the workspace and tell me what the project does."),
                        ChatEntry::new(ChatKind::Assistant, "I'll take a quick look at the project files first."),
                        {
                            let mut e = ChatEntry::new(ChatKind::Tool, "list_dir");
                            e.args = "{\"path\":\".\"}".into();
                            e.detail = "Cargo.toml\nREADME.md\nsrc/\nassets/\nscripts/".into();
                            e
                        },
                        ChatEntry::new(
                            ChatKind::Assistant,
                            "This is **Harness**, a local MCP server and desktop IDE written in Rust.\n\n### Highlights\n- Unified MCP server over `stdio` and streamable HTTP\n- Streaming chat with visible tool calls and persistent sessions\n- Plugins, skills, scheduled tasks and code plans\n\n```rust\nlet runtime = AppRuntime::build(config).await?;\nprintln!(\"{} tools ready\", runtime.registry.len());\n```\n\nAsk me to run a [tool](#) or open a code plan with the hotkey.",
                        ),
                    ];
                    if token == "trajectory" {
                        self.chat_view = ChatView::Trajectory;
                    }
                }
                _ => {}
            }
        }
        self.popover_anchor = if self.popover_anchor == Rect::NOTHING {
            Rect::from_min_size(Pos2::new(320.0, 900.0), egui::vec2(140.0, 24.0))
        } else {
            self.popover_anchor
        };
    }

    fn prefs_path(&self) -> std::path::PathBuf {
        self.runtime.data_dir.join("ui.json")
    }

    /// Reconcile the effective tool policy with the UI controls: Plan mode is
    /// always enforced while active, otherwise the selected permission label
    /// maps to a typed PermissionMode (Read Only / Workspace Write / Ask).
    pub(crate) fn effective_permission(&self) -> crate::permission::PermissionMode {
        if self.mode == "Plan mode" {
            crate::permission::PermissionMode::Plan
        } else if let Some(restricted) = self.startup_restricted_override {
            restricted
        } else {
            crate::permission::effective_ui_mode(&self.mode, &self.permission)
        }
    }

    pub(crate) fn effective_permission_label(&self) -> &'static str {
        permission_display_label(self.effective_permission())
    }

    pub(crate) fn permission_explanation(&self) -> String {
        permission_restriction_explanation(self.effective_permission(), &self.permission)
    }

    fn sync_registry_permission(&self) {
        self.runtime
            .registry
            .set_permission_mode(self.effective_permission());
    }

    pub(crate) fn context_capacity(&self) -> UiContextCapacity {
        // Replaced by the shared ContextManager capacity resolver in context.rs;
        // kept here as a thin adapter for the desktop status strip.
        let input_budget =
            crate::context::resolve_capacity(&self.runtime.harness.config()).input_budget;
        UiContextCapacity { input_budget }
    }

    fn load_prefs(&mut self) {
        // Without saved preferences the controls show what is really enforced.
        // Plan startup is represented by the Plan/Standard mode control itself.
        let startup_mode = self.runtime.registry.permission_mode();
        self.permission = startup_mode.ui_label().into();
        let parsed_prefs = std::fs::read_to_string(self.prefs_path())
            .ok()
            .and_then(|text| serde_json::from_str::<UiPrefs>(&text).ok());
        let saved_permission = parsed_prefs.as_ref().and_then(|p| p.permission.clone());
        let saved_is_stricter = matches!(
            saved_permission.as_deref(),
            Some("Read Only") | Some("Workspace Write")
        );
        // Migrate configs written by older versions that persisted an implicit
        // permission_mode="default": a stricter saved UI preference must win.
        let implicit_stale_default = startup_mode == crate::permission::PermissionMode::Default
            && self.runtime.config.permission_explicit
            && self
                .runtime
                .config
                .permission_mode
                .as_deref()
                .map(|m| m.eq_ignore_ascii_case("default"))
                .unwrap_or(false)
            && saved_is_stricter;
        let pinned = (self.runtime.config.permission_explicit || startup_mode.is_restricted())
            && startup_mode != crate::permission::PermissionMode::Plan
            && !implicit_stale_default;
        self.startup_restricted_override = pinned.then_some(startup_mode);
        if let Some(prefs) = parsed_prefs {
            {
                self.theme_mode = ThemeMode::parse(&prefs.theme);
                if let Some(px) = prefs.font_px {
                    self.font_px = px.clamp(12, 18);
                }
                // Load the saved preference separately. A restricted startup
                // mode (config/env/CLI) remains the effective policy and cannot
                // be widened by presentation preferences.
                if let Some(p) = prefs.permission {
                    if matches!(
                        p.as_str(),
                        "Workspace Write" | "Read Only" | "Ask Every Time"
                    ) {
                        self.permission = p;
                    }
                }
                // An explicit startup mode stays pinned over saved preferences and
                // saved presets until the user changes it in the app.
                self.sync_registry_permission();
                if let Some(w) = prefs.work_details {
                    self.work_details = w;
                }
                if let Some(c) = prefs.collapse_work {
                    if matches!(c.as_str(), "Never" | "On completion" | "Always") {
                        self.collapse_work = c;
                    }
                }
                if let Some(lang) = prefs.language.filter(|l| !l.trim().is_empty()) {
                    self.language = lang;
                }
                if let Some(roster) = prefs.model_roster {
                    self.model_roster = roster;
                }
                if let Some(model) = prefs.review_model.filter(|m| !m.trim().is_empty()) {
                    self.review_model = model;
                }
                if let Some(depth) = prefs
                    .review_depth
                    .filter(|d| matches!(d.as_str(), "Quick" | "Standard" | "Deep"))
                {
                    self.review_depth = depth;
                }
                if let Some(sec) = prefs.review_security {
                    self.review_security = sec;
                }
                if let Some(preset_id) = prefs.agent_preset_id.filter(|id| !id.is_empty()) {
                    if self.runtime.agent_presets.get(&preset_id).is_some() {
                        // Re-selecting the saved preset must not replace the
                        // permission saved next to it, nor a pinned startup mode.
                        let saved = self.permission.clone();
                        self.apply_agent_preset(&preset_id);
                        self.permission = saved;
                        self.startup_restricted_override = pinned.then_some(startup_mode);
                        self.sync_registry_permission();
                    }
                }
                if let Some(model) = prefs.agent_model.filter(|m| !m.trim().is_empty()) {
                    self.agent_model = model;
                }
            }
        }
    }

    fn save_prefs(&self) {
        let prefs = UiPrefs {
            theme: self.theme_mode.as_str().to_string(),
            font_px: Some(self.font_px),
            permission: Some(self.permission.clone()),
            work_details: Some(self.work_details),
            collapse_work: Some(self.collapse_work.clone()),
            language: Some(self.language.clone()),
            model_roster: Some(self.model_roster.clone()),
            review_model: Some(self.review_model.clone()),
            review_depth: Some(self.review_depth.clone()),
            review_security: Some(self.review_security),
            agent_preset_id: Some(self.agent_preset_id.clone()),
            agent_model: Some(self.agent_model.clone()),
        };
        if let Ok(text) = serde_json::to_string_pretty(&prefs) {
            let _ = crate::task_state::write_text_atomic(&self.prefs_path(), &text);
        }
    }

    fn set_theme_mode(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        self.theme_mode = mode;
        self.applied_dark = None;
        self.apply_prefs_visuals(ctx);
        self.save_prefs();
    }

    fn apply_prefs_visuals(&mut self, ctx: &egui::Context) {
        let dark = resolve_dark(ctx, self.theme_mode);
        if self.applied_dark != Some(dark) {
            theme::apply_visuals(ctx, dark);
            self.applied_dark = Some(dark);
        }
        let zoom = self.font_px as f32 / 14.0;
        if (ctx.zoom_factor() - zoom).abs() > 0.001 {
            ctx.set_zoom_factor(zoom);
        }
    }

    fn refresh_sessions(&mut self) {
        if self.sessions_loading {
            return;
        }
        self.sessions_loading = true;
        let sessions = Arc::clone(&self.runtime.sessions);
        let root = self.runtime.workspace_root.clone();
        let tx = self.events_tx.clone();
        self.handle.spawn_blocking(move || {
            let ws_id = crate::sessions::workspace_id_for(&root);
            let rows = sessions
                .session_summaries(Some(&ws_id), false, 60, 0)
                .into_iter()
                .map(|row| SessionRow {
                    id: row.id.clone(),
                    title: row
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("New Session")
                        .to_owned(),
                })
                .collect();
            let _ = tx.send(UiEvent::SessionsListed(rows));
        });
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.events_rx.try_recv() {
            match event {
                UiEvent::SessionsListed(rows) => {
                    self.sessions_loading = false;
                    self.sessions_list = rows;
                }
                UiEvent::ToolDone(out) => {
                    self.tool_busy = false;
                    self.tool_result_error = out.is_error || !out.ok;
                    self.tool_result = out.text;
                    self.status = format!(
                        "{} {} ({})",
                        out.tool,
                        if out.is_error {
                            "returned an error"
                        } else {
                            "finished"
                        },
                        if out.is_error { "isError" } else { "ok" }
                    );
                }
                UiEvent::AgentDone(out) => {
                    self.agent_busy = false;
                    let summary = format!(
                        "agent {} -> {:?}: {}",
                        &out.id[..8.min(out.id.len())],
                        out.state,
                        out.summary
                    );
                    self.agent_log.push(summary.clone());
                    self.agent_output = out.output;
                    self.status = summary;
                }
                UiEvent::Note(note) => {
                    self.connector_busy = false;
                    self.status = note;
                }
                UiEvent::ChatText { turn_id, text } => {
                    if turn_id != self.chat_turn_id || self.chat_cancel.load(Ordering::SeqCst) {
                        continue;
                    }
                    let text = text.take();
                    if !self.chat_stream_open
                        || !matches!(self.chat_entries.last(), Some(e) if e.kind == ChatKind::Assistant)
                    {
                        self.chat_entries
                            .push(ChatEntry::new(ChatKind::Assistant, ""));
                        self.chat_stream_open = true;
                    }
                    if let Some(last) = self.chat_entries.last_mut() {
                        last.text.push_str(&text);
                    }
                    self.chat_turn_had_text = true;
                    self.status = "Harness is replying...".into();
                }
                UiEvent::ChatToolStart {
                    turn_id,
                    tool,
                    arguments,
                } => {
                    if turn_id != self.chat_turn_id || self.chat_cancel.load(Ordering::SeqCst) {
                        continue;
                    }
                    self.chat_stream_open = false;
                    let args = compact_json(&arguments, 200);
                    let mut entry = ChatEntry::new(ChatKind::Tool, tool.clone());
                    entry.args = args;
                    self.chat_entries.push(entry);
                    self.status = format!("Running tool: {tool}");
                }
                UiEvent::ChatToolEnd {
                    turn_id,
                    tool,
                    is_error,
                    output,
                } => {
                    if turn_id != self.chat_turn_id || self.chat_cancel.load(Ordering::SeqCst) {
                        continue;
                    }
                    self.chat_stream_open = false;
                    let pos = self.chat_entries.iter().rposition(|e| {
                        matches!(e.kind, ChatKind::Tool | ChatKind::ToolError)
                            && e.text == tool
                            && e.detail.is_empty()
                    });
                    if let Some(idx) = pos {
                        let entry = &mut self.chat_entries[idx];
                        entry.kind = if is_error {
                            ChatKind::ToolError
                        } else {
                            ChatKind::Tool
                        };
                        entry.detail = output;
                    } else {
                        let mut entry = ChatEntry::new(
                            if is_error {
                                ChatKind::ToolError
                            } else {
                                ChatKind::Tool
                            },
                            tool.clone(),
                        );
                        entry.detail = output;
                        self.chat_entries.push(entry);
                    }
                    self.status =
                        format!("{tool} {}", if is_error { "failed" } else { "finished" });
                }
                UiEvent::ChatDone {
                    turn_id,
                    answer,
                    stop_reason,
                    steps,
                    outcome,
                    usage_delta,
                    error,
                } => {
                    if turn_id != self.chat_turn_id {
                        continue;
                    }
                    self.chat_busy = false;
                    self.chat_stream_open = false;
                    self.chat_cancel.store(false, Ordering::SeqCst);
                    self.session_usage.accumulate(&usage_delta);
                    self.turn_usage = usage_delta.clone();
                    self.total_steps += steps;
                    if let Some(started) = self.turn_started.take() {
                        self.last_turn_secs = Some(started.elapsed().as_secs_f32());
                    }
                    if let Some(err) = error {
                        self.chat_entries
                            .push(ChatEntry::new(ChatKind::Error, format!("error: {err}")));
                        self.status = "Chat request failed".into();
                    } else {
                        if stop_reason == "cancelled" {
                            // Exactly one terminal entry, even if a partial answer
                            // was streamed before the cancellation landed.
                            self.chat_entries
                                .push(ChatEntry::new(ChatKind::Info, "Stopped by user."));
                            self.status = "Stopped — ready for the next message".into();
                        } else {
                            if !self.chat_turn_had_text && !answer.trim().is_empty() {
                                self.chat_entries
                                    .push(ChatEntry::new(ChatKind::Assistant, answer));
                            }
                            if stop_reason == "max_steps" {
                                self.chat_entries.push(ChatEntry::new(
                                    ChatKind::Info,
                                    "Stopped after reaching max steps; send another message to continue.",
                                ));
                                self.status = "Stopped after reaching max steps".into();
                            } else if !outcome.is_completed() {
                                let label = match stop_reason.as_str() {
                                    "empty_response" => {
                                        "empty model response (no assistant content or tool calls)"
                                    }
                                    "output_truncated" => "output truncated before completion",
                                    "invalid_provider_response" => {
                                        "invalid provider response structure"
                                    }
                                    "invalid_tool_arguments" => {
                                        "invalid or truncated tool arguments (no tool executed)"
                                    }
                                    other => other,
                                };
                                self.chat_entries.push(ChatEntry::new(
                                    ChatKind::Error,
                                    format!("Incomplete response: {label}"),
                                ));
                                self.status = format!("Incomplete response — {label}");
                            } else {
                                self.status = format!("Ready — {steps} tool call(s) this turn");
                            }
                        }
                    }
                    if let Some(entry) = self
                        .chat_entries
                        .iter_mut()
                        .rev()
                        .find(|e| e.kind == ChatKind::Assistant)
                    {
                        entry.turn_usage_label = Some(format_turn_usage_label(&usage_delta));
                    }
                    self.refresh_sessions();
                }
                UiEvent::SessionReloaded { turn_id } => {
                    if turn_id != self.chat_turn_id || self.chat_busy {
                        continue;
                    }
                    if let Ok(record) = self.runtime.sessions.get(&self.session_id) {
                        self.chat_entries = entries_from_record(&record);
                        self.session_usage = record.usage;
                        self.status =
                            "Session was updated by another process; transcript refreshed".into();
                    }
                }
                UiEvent::ContextDone { message, error } => {
                    self.chat_busy = false;
                    self.chat_cancel.store(false, Ordering::SeqCst);
                    self.occupancy = None;
                    let (kind, text) = match error {
                        Some(err) => (ChatKind::Error, format!("Context compaction failed: {err}")),
                        None => (ChatKind::Info, message),
                    };
                    self.status = text.clone();
                    if let Some(entry) = self
                        .chat_entries
                        .iter_mut()
                        .rev()
                        .find(|e| e.kind == ChatKind::Info && e.text == "Compacting context...")
                    {
                        entry.kind = kind;
                        entry.text = text;
                    } else if !text.trim().is_empty() {
                        self.chat_entries.push(ChatEntry::new(kind, text));
                    }
                }
                UiEvent::ModelsLoaded(res) => {
                    self.models_loading = false;
                    match res {
                        Ok(list) => {
                            let mut list = list;
                            let current = self.runtime.harness.config().model;
                            if !current.is_empty() && !list.contains(&current) {
                                list.insert(0, current.clone());
                            }
                            self.models = list;
                            self.chat_model = current;
                            self.chat_provider = self.runtime.harness.provider_label();
                        }
                        Err(err) => {
                            self.status = format!("Could not list models: {err}");
                        }
                    }
                }
                UiEvent::Question { payload, reply } => {
                    let questions = payload
                        .get("questions")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    self.pending_question = Some(PendingQuestion {
                        selected: vec![Vec::new(); questions.len()],
                        free_text: vec![String::new(); questions.len()],
                        questions,
                        reply: Some(reply),
                    });
                    self.status = "Waiting for your answer...".into();
                }
                UiEvent::Approval { request, reply } => {
                    let tool = request.tool.clone();
                    // Cancellation racing a tool/approval boundary must never
                    // resurrect a modal after the user already stopped the turn.
                    if self.chat_cancel.load(Ordering::SeqCst) {
                        let decision =
                            ApprovalDecision::deny(&request, "request cancelled by user");
                        let _ = reply.send(Ok(decision));
                        self.status = format!("Denied cancelled action: {tool}");
                        continue;
                    }
                    self.pending_approvals.push_back(PendingApproval {
                        request,
                        reply: Some(reply),
                    });
                    self.status = format!("Waiting for approval: {tool}");
                }
                UiEvent::FreefallDone(status) => {
                    self.freefall_busy = false;
                    self.runtime.set_freefall_status(status.clone());
                    if status.connected {
                        self.tool_names = self
                            .runtime
                            .registry
                            .descriptors()
                            .into_iter()
                            .map(|d| d.name)
                            .collect();
                        self.status = format!(
                            "Freefall connected ({} tools via {})",
                            status.tool_count, status.transport
                        );
                    } else {
                        self.status = format!(
                            "Freefall not connected: {}",
                            status.error.unwrap_or_else(|| "unknown error".into())
                        );
                    }
                }
            }
        }
    }

    /// Answer the front pending governed-action approval with an explicit,
    /// one-shot decision. The execution engine validates expiry, scope and the
    /// current permission mode again before acting.
    fn resolve_next_approval(&mut self, approved: bool, reason: Option<&str>) {
        let Some(mut pending) = self.pending_approvals.pop_front() else {
            return;
        };
        let tool = pending.request.tool.clone();
        let decision = if approved {
            ApprovalDecision::approve(&pending.request)
        } else {
            ApprovalDecision::deny(&pending.request, reason.unwrap_or("denied by user"))
        };
        if let Some(reply) = pending.reply.take() {
            let _ = reply.send(Ok(decision));
        }
        self.status = if approved {
            format!("Approved once: {tool}")
        } else {
            format!("Denied: {tool}")
        };
    }

    /// Fail closed for every queued approval request (used when the user
    /// cancels execution or closes the application).
    fn deny_all_pending_approvals(&mut self, reason: &str) {
        while !self.pending_approvals.is_empty() {
            self.resolve_next_approval(false, Some(reason));
        }
    }

    /// Execute the `open_code_plan` command and show the result in Code review.
    fn trigger_open_code_plan(&mut self) {
        let topic = self.plan_topic.trim().to_string();
        let topic_opt = if topic.is_empty() {
            None
        } else {
            Some(topic.as_str())
        };
        match self.runtime.plans.open_code_plan(topic_opt, None) {
            Ok(plan) => {
                self.status = format!("Opened code plan: {} ({})", plan.title, plan.path);
                self.plan = Some(plan);
                self.plan_list = self.runtime.plans.list();
                self.plan_topic.clear();
                self.tab = Tab::Plans;
            }
            Err(e) => {
                self.status = format!("open_code_plan failed: {e:#}");
            }
        }
    }

    fn check_hotkey(&mut self, ctx: &egui::Context) {
        let hk = self.runtime.hotkey.clone();
        let Some(egui_key) = egui_key(&hk.key) else {
            return;
        };
        let pressed = ctx.input(|i| {
            i.key_pressed(egui_key)
                && i.modifiers.ctrl == hk.ctrl
                && i.modifiers.alt == hk.alt
                && i.modifiers.shift == hk.shift
                && i.modifiers.mac_cmd == hk.meta
        });
        if pressed {
            self.trigger_open_code_plan();
        }
    }

    fn send_chat(&mut self, ctx: &egui::Context) {
        let raw = self.chat_input.trim().to_string();
        if raw.is_empty() {
            return;
        }
        let mut display = raw.clone();
        let mut prompt = raw.clone();
        if raw.starts_with('/') {
            match slash_commands::handle_slash(self, ctx, &raw) {
                slash_commands::SlashOutcome::Handled { keep_input } => {
                    if !keep_input {
                        self.chat_input.clear();
                        self.slash_suppressed.clear();
                    }
                    return;
                }
                slash_commands::SlashOutcome::Send {
                    display: d,
                    prompt: p,
                } => {
                    if self.chat_busy {
                        self.status =
                            "Still answering — wait for the current turn to finish".into();
                        return;
                    }
                    display = d;
                    prompt = p;
                }
            }
        } else if self.chat_busy {
            self.status = "Still answering — wait for the current turn to finish".into();
            return;
        }
        self.chat_input.clear();
        self.slash_selected = 0;
        self.slash_suppressed.clear();
        self.tab = Tab::Chat;
        self.chat_entries
            .push(ChatEntry::new(ChatKind::User, display.clone()));
        self.chat_busy = true;
        self.chat_cancel.store(false, Ordering::SeqCst);
        self.chat_stream_open = false;
        self.chat_turn_had_text = false;
        self.chat_turn_id = self.chat_turn_id.wrapping_add(1);
        let turn_id = self.chat_turn_id;
        self.turn_count += 1;
        self.turn_started = Some(Instant::now());
        self.status = "Thinking...".into();

        // Persist a new session lazily: the draft hero creates the record on
        // the first message, mirroring DSH's "New Session" behaviour.
        if self.session_id.is_empty() {
            match self
                .runtime
                .sessions
                .create_session(&self.runtime.workspace_root, None)
            {
                Ok(record) => {
                    self.session_id = record.id.clone();
                    self.runtime.sessions.set_current_session(&record.id);
                    if let Some(pid) = &self.chat_project_id {
                        let _ = self.runtime.projects.attach_session(pid, &record.id);
                    }
                }
                Err(e) => {
                    self.chat_entries.push(ChatEntry::new(
                        ChatKind::Error,
                        format!("Could not create session: {e:#}"),
                    ));
                    self.status = "Could not create session".into();
                    self.chat_input = raw;
                    self.chat_busy = false;
                    return;
                }
            }
        }

        // Reserve the user turn durably before spawning model execution. The
        // cross-process lock is released immediately; the worker finalizes onto
        // the latest committed revision after generation completes.
        let sessions = self.runtime.sessions.clone();
        let session_id_task = self.session_id.clone();
        let operation_id = format!("turn-{}", uuid::Uuid::new_v4().simple());
        let reservation =
            match sessions.begin_turn(&self.session_id, &operation_id, json!(display.clone())) {
                Ok(reservation) => Some(reservation),
                Err(e) => {
                    self.chat_entries.push(ChatEntry::new(
                        ChatKind::Error,
                        format!("session persistence error: {e:#}"),
                    ));
                    self.status = "Could not start session turn".into();
                    self.chat_input = raw;
                    self.chat_busy = false;
                    return;
                }
            };

        let session = self.chat.clone();
        let agents = self.runtime.agents.clone();
        let harness = self.runtime.harness.clone();
        let registry = self.runtime.registry.clone();
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        self.handle.spawn(async move {
            let (result, usage_delta, external) = {
                let mut batch = TextBatch::default();
                let mut sink = |event: AgentEvent| {
                    if matches!(
                        &event,
                        AgentEvent::ToolStart { .. } | AgentEvent::ToolEnd { .. }
                    ) {
                        batch = TextBatch::default();
                    }
                    let ev = match event {
                        AgentEvent::TextDelta(text) => {
                            if !batch.append(&text) {
                                return;
                            }
                            UiEvent::ChatText {
                                turn_id,
                                text: batch.clone(),
                            }
                        }
                        AgentEvent::ThinkingDelta(_) => return,
                        AgentEvent::StepStart(_) => return,
                        AgentEvent::ToolStart {
                            tool, arguments, ..
                        } => UiEvent::ChatToolStart {
                            turn_id,
                            tool,
                            arguments,
                        },
                        AgentEvent::ToolEnd {
                            tool,
                            is_error,
                            output,
                            ..
                        } => UiEvent::ChatToolEnd {
                            turn_id,
                            tool,
                            is_error,
                            output,
                        },
                    };
                    let _ = tx.send(ev);
                    ctx2.request_repaint();
                };
                let mut guard = session.lock().await;
                let mut external = false;
                if let Ok(record) = sessions.get(&session_id_task) {
                    external = guard.refresh_from(&record.context, &record.usage);
                }
                guard.operation_id = Some(operation_id.clone());
                guard.bind_session_store(sessions.clone(), session_id_task.clone());
                let usage_before = guard.usage.clone();
                let (attached, reported) = agents.take_reports(&session_id_task).unzip();
                guard.background_reports = attached;
                let mut result = crate::agent_orchestration::in_session(
                    &session_id_task,
                    guard.send(&harness, &registry, &prompt, None, None, &mut sink),
                )
                .await;
                if let Some(ids) = &reported {
                    if !result.as_ref().is_ok_and(|out| !out.session_should_abort()) {
                        agents.restore_reports(ids);
                    }
                }
                let usage_delta = guard.usage.delta_since(&usage_before);
                if let Some(reservation) = &reservation {
                    match &result {
                        Ok(out) => {
                            if out.session_should_abort() {
                                let kind = if out.stop_reason == "cancelled" {
                                    "turn_cancelled"
                                } else {
                                    "turn_error"
                                };
                                let data = json!({
                                    "outcome": out.outcome.as_str(),
                                    "stop_reason": out.stop_reason,
                                    "provider_termination": out.provider_termination.as_str(),
                                    "provider_finish_reason": out.provider_finish_reason,
                                    "steps": out.steps.len(),
                                });
                                if let Err(e) =
                                    sessions.abort_turn(reservation, kind, data, Some(&usage_delta))
                                {
                                    result = Err(e.context("persisting aborted session turn"));
                                }
                            } else {
                                let finalize = crate::sessions::TurnFinalize {
                                    assistant_content: json!(out.answer),
                                    tool_events: out
                                        .steps
                                        .iter()
                                        .map(|step| crate::sessions::TurnToolEvent {
                                            step: step.step,
                                            tool: step.tool.clone(),
                                            arguments: step.arguments.clone(),
                                            output: step.output.clone(),
                                            is_error: step.is_error,
                                        })
                                        .collect(),
                                    outcome: out.outcome.as_str().to_string(),
                                    stop_reason: out.stop_reason.clone(),
                                    provider_finish_reason: out.provider_finish_reason.clone(),
                                    usage_delta: Some(usage_delta.clone()),
                                    context: Some(guard.context.clone()),
                                };
                                match sessions.finalize_turn(reservation, finalize) {
                                    Ok(commit) => external |= guard.apply_commit(&commit),
                                    Err(e) => {
                                        // Not durable: reload committed state next turn and
                                        // release inbox claims so the queued message survives.
                                        let _ = sessions
                                            .release_inbox_claims(&session_id_task, &operation_id);
                                        guard.context.context_revision = u64::MAX;
                                        result = Err(e.context("persisting session turn"));
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            let data = json!({
                                "error": format!("{e:#}"),
                                "outcome": "provider_error",
                            });
                            if let Err(pe) = sessions.abort_turn(
                                reservation,
                                "turn_error",
                                data,
                                Some(&usage_delta),
                            ) {
                                result = Err(pe.context("persisting failed session turn"));
                            }
                        }
                    }
                }
                (result, usage_delta, external)
            };
            let event = match result {
                Ok(out) => UiEvent::ChatDone {
                    turn_id,
                    answer: out.answer,
                    stop_reason: out.stop_reason,
                    steps: out.steps.len(),
                    outcome: out.outcome,
                    usage_delta,
                    error: None,
                },
                Err(e) => {
                    let msg = format!("{e:#}");
                    let outcome = if msg.contains("persisting") {
                        TerminalOutcome::PersistenceFailure
                    } else {
                        TerminalOutcome::InternalError
                    };
                    UiEvent::ChatDone {
                        turn_id,
                        answer: String::new(),
                        stop_reason: String::new(),
                        steps: 0,
                        outcome,
                        usage_delta,
                        error: Some(msg),
                    }
                }
            };
            let _ = tx.send(event);
            if external {
                let _ = tx.send(UiEvent::SessionReloaded { turn_id });
            }
            ctx2.request_repaint();
        });
    }

    /// Snapshot the shared context status for desktop surfaces. Uses the same
    /// Rust ContextManager as the CLI; busy turns report the last persisted
    /// status without blocking the UI thread.
    pub(crate) fn context_status_lines(&self) -> Vec<String> {
        let cfg = self.runtime.harness.config();
        match self.chat.try_lock() {
            Ok(mut session) => {
                let system_overhead = crate::context::estimate_text_tokens(&session.effective_system_prompt());
                let overhead = session.last_overhead_tokens.max(system_overhead);
                let status = session.context_status_with_overhead(&cfg, overhead);
                let mut lines = vec![format!(
                    "Backend: {} · budget {} in / {} reserve · occupancy ~{} tok ({:.1}% est.)",
                    status.backend_label(),
                    status.capacity.input_budget,
                    status.capacity.output_reserve,
                    status.occupancy_tokens,
                    status.occupancy_pct()
                )];
                lines.push(format!(
                    "Projection v{} · {} model msgs · {} recoverable history msgs · {}",
                    status.projection_version,
                    status.message_count,
                    status.history_count,
                    if status.degraded { "degraded" } else { "healthy" }
                ));
                if let Some(last) = &status.last_compaction {
                    lines.push(format!(
                        "Last compaction: {} via {} · source {} · retained {} · model {} · usage {} tok",
                        last.id,
                        last.backend.as_str(),
                        last.source_range.display(),
                        last.retained_range
                            .as_ref()
                            .map(|r| r.display())
                            .unwrap_or_else(|| "none".into()),
                        last.model,
                        last.usage.total_tokens
                    ));
                } else {
                    lines.push("Last compaction: none".into());
                }
                if let Some(reason) = &status.degraded_reason {
                    lines.push(format!("Degraded: {reason}"));
                }
                if let Some(err) = &status.last_error {
                    lines.push(format!("Last error: {err}"));
                }
                lines
            }
            Err(_) => vec![
                "Context is busy with an active turn or compaction; status will refresh when it finishes.".into(),
            ],
        }
    }

    /// Trigger an explicit desktop context compaction through the shared
    /// Rust ContextManager. Cancellation is wired through the same stop control
    /// as chat turns (the worker honors the session cancellation flag).
    pub(crate) fn compact_chat(&mut self, ctx: &egui::Context) {
        self.compact_chat_with_instructions(ctx, None);
    }

    pub(crate) fn compact_chat_with_instructions(
        &mut self,
        ctx: &egui::Context,
        instructions: Option<String>,
    ) {
        if self.chat_busy {
            self.status =
                "Wait for the current turn or compaction to finish before compacting".into();
            return;
        }
        self.chat_busy = true;
        self.chat_cancel.store(false, Ordering::SeqCst);
        self.status = "Compacting context with configured backend...".into();
        self.chat_entries
            .push(ChatEntry::new(ChatKind::Info, "Compacting context..."));
        let session = self.chat.clone();
        let harness = self.runtime.harness.clone();
        let sessions = self.runtime.sessions.clone();
        let session_id = self.session_id.clone();
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        self.handle.spawn(async move {
            let (message, error) = {
                let mut guard = session.lock().await;
                match guard
                    .compact_with_options(&harness, instructions.as_deref(), None)
                    .await
                {
                    Ok(Some(result)) => {
                        if !session_id.is_empty() {
                            let saved = sessions.set_context_state(&session_id, &guard.context);
                            let usage = guard.usage.clone();
                            match &saved {
                                Ok(commit) => {
                                    guard.refresh_from(&commit.context, &usage);
                                }
                                Err(_) => guard.context.context_revision = u64::MAX,
                            }
                            drop(guard);
                            if let Err(e) = saved {
                                (
                                    String::new(),
                                    Some(format!("persisting context state: {e:#}")),
                                )
                            } else if saved.is_ok_and(|commit| !commit.applied) {
                                (
                                    String::new(),
                                    Some("the session changed in another process; compact again".into()),
                                )
                            } else {
                                (
                                    format!(
                                        "Compacted context: {} -> {} messages via {} (projection v{}; source {}; retained {}; {} tok{})",
                                        result.before_messages,
                                        result.after_messages,
                                        result.backend,
                                        result.projection_version,
                                        result.source_range.as_deref().unwrap_or("none"),
                                        result.retained_range.as_deref().unwrap_or("none"),
                                        result.usage.total_tokens,
                                        result
                                            .fallback_reason
                                            .as_ref()
                                            .map(|r| format!("; degraded: {r}"))
                                            .unwrap_or_default()
                                    ),
                                    None,
                                )
                            }
                        } else {
                            (
                                format!(
                                    "Compacted context: {} -> {} messages via {} (projection v{})",
                                    result.before_messages,
                                    result.after_messages,
                                    result.backend,
                                    result.projection_version
                                ),
                                None,
                            )
                        }
                    }
                    Ok(None) => ("Nothing to compact — no conversation messages.".into(), None),
                    Err(failure) if failure.cancelled || guard.is_cancelled() => (
                        "Compaction cancelled; projection unchanged.".into(),
                        None,
                    ),
                    Err(failure) => (String::new(), Some(failure.message)),
                }
            };
            let _ = tx.send(UiEvent::ContextDone { message, error });
            ctx2.request_repaint();
        });
    }

    fn draft_key(&self, session_id: &str) -> DraftKey {
        (self.runtime.workspace_root.clone(), session_id.to_string())
    }

    /// Park the composer text under the conversation it belongs to and show the
    /// destination's own draft. `destination` is a session id or the temporary
    /// identity of a new conversation. Returns the project of a restored draft.
    fn switch_draft(&mut self, destination: &str) -> Option<String> {
        let sessions = self.runtime.sessions.clone();
        self.drafts
            .retain(|d| d.key.1.starts_with(NEW_DRAFT_PREFIX) || sessions.exists(&d.key.1));
        let text = std::mem::take(&mut self.chat_input);
        if !text.trim().is_empty() {
            let unsaved = self.session_id.is_empty();
            let owner = if unsaved {
                &self.draft_id
            } else {
                &self.session_id
            };
            self.drafts.push(Draft {
                key: self.draft_key(owner),
                text,
                project_id: self.chat_project_id.clone().filter(|_| unsaved),
            });
        }
        self.composer_epoch = self.composer_epoch.wrapping_add(1);
        self.slash_selected = 0;
        self.slash_suppressed.clear();
        let key = self.draft_key(destination);
        let at = self.drafts.iter().position(|d| d.key == key)?;
        let draft = self.drafts.remove(at);
        self.chat_input = draft.text;
        draft.project_id
    }

    /// Parked drafts of conversations that were never sent: temporary identity
    /// and a one-line label, newest first.
    pub(crate) fn new_session_drafts(&self) -> Vec<(String, String)> {
        self.drafts
            .iter()
            .rev()
            .filter(|d| {
                d.key.0 == self.runtime.workspace_root && d.key.1.starts_with(NEW_DRAFT_PREFIX)
            })
            .map(|d| {
                let line = d.text.split_whitespace().collect::<Vec<_>>().join(" ");
                (d.key.1.clone(), format!("Draft: {}", truncate(&line, 60)))
            })
            .collect()
    }

    /// Return to a conversation that was typed but never sent.
    pub(crate) fn open_new_draft(&mut self, draft_id: &str) {
        if self.start_conversation(draft_id.to_string()) {
            self.status = "Draft restored — not sent yet".into();
        }
    }

    /// Start a fresh draft "New Session" (the hero screen). Returns false, with
    /// the open conversation untouched, while a turn is still running.
    fn new_session(&mut self) -> bool {
        self.start_conversation(new_draft_id())
    }

    fn start_conversation(&mut self, draft_id: String) -> bool {
        if self.chat_busy {
            self.status =
                "Wait for the current turn to finish before starting a new session".into();
            return false;
        }
        let prompt = self.default_chat_system_prompt();
        match self.chat.try_lock() {
            Ok(mut session) => {
                session.reset();
                session.system_prompt = prompt;
            }
            Err(_) => {
                self.status = "The conversation is still busy; try again".into();
                return false;
            }
        }
        let project = self.switch_draft(&draft_id);
        self.draft_id = draft_id;
        self.chat_project_id = None;
        self.session_id.clear();
        self.chat_entries.clear();
        self.chat_stream_open = false;
        self.chat_turn_had_text = false;
        self.turn_count = 0;
        self.total_steps = 0;
        self.last_turn_secs = None;
        self.session_usage = SessionUsage::default();
        self.turn_usage = SessionUsage::default();
        self.chat_view = ChatView::Chat;
        self.tab = Tab::Chat;
        self.popover = Popover::None;
        self.status = "Started a new session".into();
        if let Some(project) = project {
            self.attach_project(&project);
        }
        true
    }

    /// Load a stored session into the transcript and chat history.
    fn open_session(&mut self, id: &str) {
        if self.chat_busy {
            self.status = "Wait for the current turn to finish before switching sessions".into();
            return;
        }
        let record = match self.runtime.sessions.get(id) {
            Ok(r) => r,
            Err(e) => {
                self.status = format!("Could not open session: {e:#}");
                return;
            }
        };
        let chat = self.chat.clone();
        let Ok(mut session) = chat.try_lock() else {
            self.status = "The conversation is still busy; try again".into();
            return;
        };
        if record.id != self.session_id {
            self.switch_draft(&record.id);
        }
        self.session_id = record.id.clone();
        self.runtime.sessions.set_current_session(&record.id);
        self.chat_entries = entries_from_record(&record);
        self.session_usage = record.usage.clone();
        self.turn_usage = SessionUsage::default();
        self.turn_count = self
            .chat_entries
            .iter()
            .filter(|e| e.kind == ChatKind::User)
            .count() as u32;
        self.total_steps = self
            .chat_entries
            .iter()
            .filter(|e| matches!(e.kind, ChatKind::Tool | ChatKind::ToolError))
            .count();
        self.last_turn_secs = None;
        self.chat_project_id = None;
        self.chat_stream_open = false;
        self.chat_turn_had_text = false;
        self.chat_view = ChatView::Chat;
        session.usage = record.usage.clone();
        let mut fallback = Vec::new();
        for m in &record.messages {
            let text = m.text();
            if text.trim().is_empty() {
                continue;
            }
            match m.role.as_str() {
                "user" => fallback.push(json!({ "role": "user", "content": text })),
                "assistant" => fallback.push(json!({ "role": "assistant", "content": text })),
                _ => {}
            }
        }
        session.restore_context(record.context.clone(), &fallback);
        drop(session);
        self.tab = Tab::Chat;
        self.popover = Popover::None;
        self.status = format!(
            "Opened session {}",
            record.title.unwrap_or_else(|| record.id.clone())
        );
    }

    pub(crate) fn set_chat_model(&mut self, model: String) {
        let harness = self.runtime.harness.clone();
        let mut model = model;
        if let Some(preset) = crate::model_presets::find_model_preset(&model) {
            let mut config = harness.config();
            if let Err(err) = crate::model_presets::apply_model_preset(&mut config, preset) {
                self.status = format!("Could not switch to {}: {err:#}", preset.label);
                return;
            }
            self.settings_provider_url = config.base_url.clone();
            harness.replace_config(config);
            self.models = crate::model_presets::models_for_provider(preset.provider);
            model = preset.model.to_string();
            if let Err(err) = self.persist_config() {
                self.status = format!("Model selected, but saving config failed: {err:#}");
            }
        } else {
            harness.set_model(&model);
            // Persist manual model switches too when the app has a config file
            // (tests with an in-memory config keep config_path = None).
            if self.runtime.config.config_path.is_some() {
                if let Err(err) = self.persist_config() {
                    self.status = format!("Model selected, but saving config failed: {err:#}");
                }
            }
        }
        if let Ok(mut session) = self.chat.try_lock() {
            session.add_system_note(&format!("The user switched the model to {model}."));
        }
        self.chat_model = harness.config().model;
        self.chat_provider = harness.provider_label();
        self.status = format!("Model: {} ({})", self.chat_model, self.chat_provider);
    }

    fn refresh_models(&mut self, ctx: &egui::Context) {
        let harness = self.runtime.harness.clone();
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        self.models_loading = true;
        self.handle.spawn(async move {
            let res = harness.list_models().await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(UiEvent::ModelsLoaded(res));
            ctx2.request_repaint();
        });
    }

    fn reconnect_freefall(&mut self, ctx: &egui::Context) {
        if self.freefall_busy {
            return;
        }
        self.freefall_busy = true;
        self.status = "Connecting to Freefall...".into();
        let registry = self.runtime.registry.clone();
        let resources = self.runtime.resources.clone();
        let cfg = self.runtime.config.freefall.clone();
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        self.handle.spawn(async move {
            let status = freefall::register_with_hub(&registry, cfg, Some(resources)).await;
            let _ = tx.send(UiEvent::FreefallDone(status));
            ctx2.request_repaint();
        });
    }

    fn default_chat_system_prompt_for(&self, preset: &crate::agent_presets::AgentPreset) -> String {
        let mut prompt = self.base_system_prompt.clone();
        if !preset.system_prompt.trim().is_empty() {
            prompt.push_str(&format!(
                "\n\n# Active agent preset: {}\n{}",
                preset.name,
                preset.system_prompt.trim()
            ));
        }
        prompt
    }

    fn default_chat_system_prompt(&self) -> String {
        match self.runtime.agent_presets.active() {
            Some(preset) => self.default_chat_system_prompt_for(&preset),
            None => self.base_system_prompt.clone(),
        }
    }

    /// Give the new conversation a project's instructions and knowledge files.
    fn attach_project(&mut self, project_id: &str) {
        let Some(project) = self.runtime.projects.get(project_id) else {
            return;
        };
        self.chat_project_id = Some(project.id.clone());
        let base = self.default_chat_system_prompt();
        let context = self.runtime.projects.context_prompt(&project.id);
        if let Ok(mut session) = self.chat.try_lock() {
            session.system_prompt = format!("{base}\n\n{context}");
            session.add_system_note(&format!(
                "Project chat: {}. Project instructions and knowledge files are active for this conversation.",
                project.name
            ));
        }
    }

    /// Start a fresh chat draft scoped to a project: its instructions and
    /// knowledge files are injected into the system prompt and the first new
    /// session is attached to the project automatically.
    fn new_project_chat(&mut self, project_id: &str) {
        if self.chat_busy {
            self.status =
                "Wait for the current turn to finish before starting a project chat".into();
            return;
        }
        let Some(project) = self.runtime.projects.get(project_id) else {
            self.status = format!("Unknown project `{project_id}`");
            return;
        };
        if !self.new_session() {
            return;
        }
        self.attach_project(&project.id);
        self.tab = Tab::Chat;
        self.status = format!("New chat in project {} — type a message", project.name);
    }

    /// Launch an autonomous co-work run in the background. The run uses a fresh
    /// tool-calling chat session with the selected app blueprint, preset,
    /// project and work-item context, persists steps/results in cowork.json and
    /// records the session/tool calls.
    fn start_cowork(&mut self, ctx: &egui::Context) {
        let goal = self.cowork_goal.trim().to_string();
        if goal.is_empty() {
            self.status = "Enter a goal for the co-work agent first".into();
            return;
        }
        let model_override = {
            let m = self.cowork_model.trim().to_string();
            if m.is_empty() {
                None
            } else {
                Some(m)
            }
        };
        let preset = self
            .runtime
            .agent_presets
            .get(&self.cowork_preset_id)
            .or_else(|| self.runtime.agent_presets.active());
        let preset_id = preset.as_ref().map(|p| p.id.clone());
        let run = match self.runtime.cowork.create(
            self.cowork_title.trim(),
            &goal,
            &self.cowork_app,
            if self.cowork_project_id.trim().is_empty() {
                None
            } else {
                Some(self.cowork_project_id.trim())
            },
            if self.cowork_work_item_id.trim().is_empty() {
                None
            } else {
                Some(self.cowork_work_item_id.trim())
            },
            model_override
                .as_deref()
                .or_else(|| preset.as_ref().and_then(|p| p.model.as_deref())),
            preset_id.as_deref(),
        ) {
            Ok(run) => run,
            Err(e) => {
                self.status = format!("Could not start co-work run: {e:#}");
                return;
            }
        };
        // Fresh persisted session for this run.
        let session_id = self
            .runtime
            .sessions
            .create_session(&self.runtime.workspace_root, Some(&run.title))
            .map(|r| r.id)
            .unwrap_or_default();
        if !session_id.is_empty() {
            let _ = self.runtime.cowork.set_session(&run.id, &session_id);
            self.runtime.sessions.set_current_session(&session_id);
        }
        let mut project_context = String::new();
        if let Some(pid) = &run.project_id {
            if let Some(project) = self.runtime.projects.get(pid) {
                project_context = self.runtime.projects.context_prompt(&project.id);
                if !session_id.is_empty() {
                    let _ = self
                        .runtime
                        .projects
                        .attach_session(&project.id, &session_id);
                }
            }
        }
        let mut work_context = String::new();
        if let Some(wid) = &run.work_item_id {
            work_context = self.runtime.work_items.context_prompt(wid);
            if !session_id.is_empty() {
                let _ = self.runtime.work_items.attach_run(
                    wid,
                    &run.id,
                    &session_id,
                    Some("in_progress"),
                );
            }
        }
        let prompt = crate::cowork::build_run_prompt(
            &run,
            preset.as_ref().map(|p| p.name.as_str()),
            preset
                .as_ref()
                .map(|p| p.system_prompt.as_str())
                .unwrap_or(""),
            &project_context,
            &work_context,
        );
        let model = run.model.clone();
        let mut chat =
            ChatSession::new(&self.runtime.workspace_root, &self.runtime.registry.names())
                .with_integrations(self.runtime.skills.clone(), self.runtime.plugins.clone());
        if let Some(preset) = &preset {
            if !preset.system_prompt.trim().is_empty() {
                chat.system_prompt = format!(
                    "{}\n\n# Agent preset: {}\n{}",
                    chat.system_prompt,
                    preset.name,
                    preset.system_prompt.trim()
                );
            }
        }
        chat.max_steps = Some(24);
        // Autonomous co-work runs must not block on interactive question/plan
        // tools; hide them (and the agent loop's own deepseek_agent tool).
        for name in [
            "ask_user_question",
            "present",
            "exit_plan_mode",
            "deepseek_agent",
            "agent_preset",
            "cowork_manager",
        ] {
            chat.excluded_tools.insert(name.to_string());
        }
        let cancel_flag = chat.cancel_flag.clone();
        self.cowork_cancel_flags.insert(run.id.clone(), cancel_flag);

        let harness = self.runtime.harness.clone();
        let registry = self.runtime.registry.clone();
        let store = self.runtime.cowork.clone();
        let sessions = self.runtime.sessions.clone();
        let work_items = self.runtime.work_items.clone();
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        let run_id = run.id.clone();
        let run_id_sink = run.id.clone();
        let session_id_task = session_id.clone();
        let work_id_task = run.work_item_id.clone();
        let prompt_for_log = prompt.clone();
        let model_for_task = model.clone();
        let app_title = crate::cowork::app_title(&run.app);
        let user_content = json!(format!(
            "[Co-work · {}] {}\n{}",
            app_title, run.title, run.goal
        ));
        let reservation = if session_id.is_empty() {
            None
        } else {
            let operation_id = format!("turn-{}", uuid::Uuid::new_v4().simple());
            match sessions.begin_turn(&session_id, &operation_id, user_content) {
                Ok(reservation) => {
                    chat.operation_id = Some(operation_id);
                    Some(reservation)
                }
                Err(e) => {
                    let msg = format!("session persistence error: {e:#}");
                    let _ = store.finish(&run.id, "failed", "", Some(&msg));
                    self.status = format!("Co-work run {} failed: {msg}", run.id);
                    return;
                }
            }
        };
        self.cowork_selected = Some(run.id.clone());
        self.status = format!("Co-work run {} started ({})", run.id, app_title);
        self.handle.spawn(async move {
            let store_sink = store.clone();
            let run_sink = run_id_sink.clone();
            let mut sink = |event: AgentEvent| {
                match event {
                    AgentEvent::TextDelta(_)
                    | AgentEvent::ThinkingDelta(_)
                    | AgentEvent::StepStart(_) => {}
                    AgentEvent::ToolStart {
                        tool, arguments, ..
                    } => {
                        let _ = store_sink.append_step(
                            &run_sink,
                            "tool_start",
                            Some(&tool),
                            &format!("Calling {tool}"),
                            &compact_json(&arguments, 400),
                        );
                    }
                    AgentEvent::ToolEnd {
                        tool,
                        is_error,
                        output,
                        ..
                    } => {
                        let _ = store_sink.append_step(
                            &run_sink,
                            "tool_end",
                            Some(&tool),
                            &format!("{tool} {}", if is_error { "failed" } else { "finished" }),
                            &truncate(&output, 1800),
                        );
                    }
                }
                ctx2.request_repaint();
            };
            let usage_before = chat.usage.clone();
            chat.bind_session_store(sessions.clone(), session_id_task.clone());
            let result = chat
                .send(
                    &harness,
                    &registry,
                    &prompt_for_log,
                    model_for_task.as_deref(),
                    None,
                    &mut sink,
                )
                .await;
            let usage_delta = chat.usage.delta_since(&usage_before);
            let context_snapshot = chat.context.clone();
            let mut final_status = "completed".to_string();
            let mut terminal_error: Option<String> = None;
            match &result {
                Ok(out) => {
                    if out.stop_reason == "cancelled" {
                        final_status = "cancelled".into();
                        if let Some(reservation) = &reservation {
                            if let Err(e) = sessions.abort_turn(
                                reservation,
                                "turn_cancelled",
                                json!({
                                    "reason": "cancelled",
                                    "steps": out.steps.len(),
                                    "outcome": out.outcome.as_str(),
                                }),
                                Some(&usage_delta),
                            ) {
                                final_status = "failed".into();
                                terminal_error = Some(format!("session persistence failed: {e:#}"));
                            }
                        }
                    } else if out.session_should_abort() {
                        final_status = "failed".into();
                        terminal_error = Some(format!("incomplete response: {}", out.stop_reason));
                        if let Some(reservation) = &reservation {
                            if let Err(e) = sessions.abort_turn(
                                reservation,
                                "turn_error",
                                json!({
                                    "error": out.stop_reason,
                                    "outcome": out.outcome.as_str(),
                                    "provider_termination": out.provider_termination.as_str(),
                                    "provider_finish_reason": out.provider_finish_reason,
                                }),
                                Some(&usage_delta),
                            ) {
                                terminal_error = Some(format!("session persistence failed: {e:#}"));
                            }
                        }
                    } else {
                        if !out.outcome.is_completed() {
                            final_status = "failed".into();
                            terminal_error =
                                Some(format!("incomplete response: {}", out.stop_reason));
                        }
                        if let Some(reservation) = &reservation {
                            let finalize = crate::sessions::TurnFinalize {
                                assistant_content: json!(out.answer),
                                tool_events: out
                                    .steps
                                    .iter()
                                    .map(|step| crate::sessions::TurnToolEvent {
                                        step: step.step,
                                        tool: step.tool.clone(),
                                        arguments: step.arguments.clone(),
                                        output: step.output.clone(),
                                        is_error: step.is_error,
                                    })
                                    .collect(),
                                outcome: out.outcome.as_str().to_string(),
                                stop_reason: out.stop_reason.clone(),
                                provider_finish_reason: out.provider_finish_reason.clone(),
                                usage_delta: Some(usage_delta.clone()),
                                context: Some(context_snapshot.clone()),
                            };
                            if let Err(e) = sessions.finalize_turn(reservation, finalize) {
                                final_status = "failed".into();
                                terminal_error = Some(format!("session persistence failed: {e:#}"));
                            }
                        }
                    }
                    let _ = store.finish(
                        &run_id,
                        &final_status,
                        &out.answer,
                        terminal_error.as_deref(),
                    );
                    if let Some(wid) = &work_id_task {
                        let next = if final_status == "completed" {
                            "review"
                        } else {
                            "in_progress"
                        };
                        let _ = work_items.attach_run(wid, &run_id, &session_id_task, Some(next));
                    }
                    let note = if final_status == "cancelled" {
                        format!(
                            "Co-work run {} cancelled ({} tool calls)",
                            run_id,
                            out.steps.len()
                        )
                    } else if final_status == "completed" {
                        format!(
                            "Co-work run {} completed ({} tool calls)",
                            run_id,
                            out.steps.len()
                        )
                    } else {
                        format!(
                            "Co-work run {} failed: {}",
                            run_id,
                            terminal_error
                                .clone()
                                .unwrap_or_else(|| "incomplete response".into())
                        )
                    };
                    let _ = tx.send(UiEvent::Note(note));
                }
                Err(e) => {
                    final_status = "failed".into();
                    let msg = format!("{e:#}");
                    let mut persistence_error = None;
                    if let Some(reservation) = &reservation {
                        if let Err(pe) = sessions.abort_turn(
                            reservation,
                            "turn_error",
                            json!({"error": msg, "outcome": "provider_error"}),
                            Some(&usage_delta),
                        ) {
                            persistence_error = Some(format!("session persistence failed: {pe:#}"));
                        }
                    }
                    let _ = store.finish(&run_id, "failed", "", Some(&msg));
                    let note = if let Some(pe) = persistence_error {
                        format!("Co-work run {} failed: {msg} ({pe})", run_id)
                    } else {
                        format!("Co-work run {} failed: {msg}", run_id)
                    };
                    let _ = tx.send(UiEvent::Note(note));
                }
            }
            let _ = final_status;
            ctx2.request_repaint();
        });
    }

    /// Apply a named agent preset to the active chat (system prompt, model,
    /// permission) and persist it as the active preset.
    fn apply_agent_preset(&mut self, id_or_name: &str) {
        let Some(preset) = self.runtime.agent_presets.get(id_or_name) else {
            self.status = format!("Unknown agent preset `{id_or_name}`");
            return;
        };
        let _ = self.runtime.agent_presets.set_active(&preset.id);
        self.agent_preset_id = preset.id.clone();
        self.permission = preset.permission.clone();
        self.startup_restricted_override = None;
        self.sync_registry_permission();
        if let Some(model) = preset.model.clone().filter(|m| !m.trim().is_empty()) {
            self.agent_model = model.clone();
            self.set_chat_model(model);
        }
        let prompt = self.default_chat_system_prompt_for(&preset);
        if let Ok(mut session) = self.chat.try_lock() {
            session.system_prompt = prompt;
            session.add_system_note(&format!(
                "Active agent preset: {} ({}).",
                preset.name, preset.description
            ));
        }
        self.save_prefs();
        self.status = format!("Agent preset: {}", preset.name);
    }

    /// Write the effective config (model endpoint, remote addr/token, etc.) to
    /// disk so the CLI and a restart see the same values.
    fn persist_config(&mut self) -> Result<std::path::PathBuf> {
        self.runtime.config.harness = self.runtime.harness.config();
        self.runtime.config.save()
    }

    fn save_provider_settings(&mut self, ctx: &egui::Context) {
        let url = self
            .settings_provider_url
            .trim()
            .trim_end_matches('/')
            .to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            self.status = "Endpoint must start with http:// or https://".into();
            return;
        }
        let key = self.settings_api_key.trim().to_string();
        if key.eq_ignore_ascii_case("clear") {
            self.runtime.harness.set_provider(&url, None, None);
            self.runtime.harness.set_api_key(None);
        } else if !key.is_empty() {
            self.runtime
                .harness
                .set_provider(&url, None, Some(key.as_str()));
        } else {
            self.runtime.harness.set_provider(&url, None, None);
        }
        self.settings_api_key.clear();
        match self.persist_config() {
            Ok(path) => {
                self.status = format!("Saved provider endpoint {} to {}", url, path.display());
                self.refresh_models(ctx);
            }
            Err(e) => self.status = format!("Provider updated, but saving config failed: {e:#}"),
        }
    }

    fn open_config_file(&mut self) {
        let path = match self.persist_config() {
            Ok(path) => path,
            Err(e) => {
                self.status = format!("Could not save config: {e:#}");
                return;
            }
        };
        let opened = std::process::Command::new("xdg-open")
            .arg(&path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match opened {
            Ok(_) => self.status = format!("Opened config file {}", path.display()),
            Err(_) => {
                self.status = format!(
                    "Config file saved at {} (open it in your editor)",
                    path.display()
                )
            }
        }
    }

    fn add_custom_model(&mut self) {
        let model = self.settings_new_model.trim().to_string();
        if model.is_empty() {
            self.status = "Enter a model id first (for example qwen3.5:4b)".into();
            return;
        }
        if !self.models.iter().any(|m| m == &model) {
            self.models.push(model.clone());
        }
        if !self.model_roster.iter().any(|m| m == &model) {
            self.model_roster.push(model.clone());
        }
        self.settings_new_model.clear();
        self.save_prefs();
        self.status = format!("Added model {} to the multi-model roster", model);
    }

    fn reset_connector_form(&mut self) {
        self.connector_form_name.clear();
        self.connector_form_description.clear();
        self.connector_form_transport = "stdio".into();
        self.connector_form_command.clear();
        self.connector_form_args.clear();
        self.connector_form_env.clear();
        self.connector_form_url.clear();
        self.connector_form_token.clear();
        self.connector_form_enabled = true;
        self.connector_form_error.clear();
        self.connector_import_text.clear();
    }

    fn open_connector_dialog(&mut self, mode: &str) {
        self.reset_connector_form();
        self.connector_dialog = Some(mode.to_string());
        if mode == "import" {
            self.connector_import_text = "{\n  \"mcpServers\": {\n    \"example\": {\n      \"command\": \"npx\",\n      \"args\": [\"-y\", \"@modelcontextprotocol/server-filesystem\", \".\"]\n    }\n  }\n}".into();
        }
    }

    fn fill_connector_preset(&mut self, preset: &Value) {
        self.connector_form_name = preset
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_description = preset
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_transport = preset
            .get("transport")
            .and_then(Value::as_str)
            .unwrap_or("stdio")
            .to_string();
        self.connector_form_command = preset
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_args = preset
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        self.connector_form_env = preset
            .get("env")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        self.connector_form_url = preset
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_token = preset
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_enabled = true;
        self.connector_form_error.clear();
        self.connector_dialog = Some("custom".into());
    }

    fn edit_connector_form(&mut self, row: &Value) {
        self.reset_connector_form();
        self.connector_form_name = row
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_description = row
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_transport = row
            .get("transport")
            .and_then(Value::as_str)
            .unwrap_or("stdio")
            .to_string();
        self.connector_form_command = row
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_args = row
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        self.connector_form_env = row
            .get("env")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        self.connector_form_url = row
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_token = row
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.connector_form_enabled = row.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        self.connector_dialog = Some("edit".into());
    }

    fn connector_form_to_def(&self) -> Result<crate::connectors::ConnectorDef> {
        let mut env = std::collections::BTreeMap::new();
        for line in self.connector_form_env.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                anyhow::bail!("environment lines must look like KEY=VALUE (got `{line}`)");
            };
            if !k.trim().is_empty() {
                env.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        let token = self.connector_form_token.trim();
        Ok(crate::connectors::ConnectorDef {
            name: self.connector_form_name.trim().to_string(),
            description: self.connector_form_description.trim().to_string(),
            transport: self.connector_form_transport.clone(),
            command: self.connector_form_command.trim().to_string(),
            args: self
                .connector_form_args
                .split_whitespace()
                .map(str::to_string)
                .collect(),
            env,
            url: self.connector_form_url.trim().to_string(),
            token: if token.is_empty() {
                None
            } else {
                Some(token.to_string())
            },
            enabled: self.connector_form_enabled,
        })
    }

    fn spawn_connector_connect(&mut self, name: String, ctx: &egui::Context) {
        let manager = self.runtime.connectors.clone();
        let registry = self.runtime.registry.clone();
        let hub = self.runtime.resources.clone();
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        self.connector_busy = true;
        self.status = format!("Connecting connector {name}...");
        self.handle.spawn(async move {
            let message = match manager.connect(&name, &registry, &hub).await {
                Ok(status) if status.connected => {
                    format!(
                        "Connector {} connected ({} tools)",
                        status.name, status.tool_count
                    )
                }
                Ok(status) => format!(
                    "Connector {} failed: {}",
                    status.name,
                    status.error.unwrap_or_else(|| "not connected".into())
                ),
                Err(e) => format!("Connector {name} failed: {e:#}"),
            };
            let _ = tx.send(UiEvent::Note(message));
            ctx2.request_repaint();
        });
    }

    fn submit_connector_form(&mut self, ctx: &egui::Context) {
        let mode = self
            .connector_dialog
            .clone()
            .unwrap_or_else(|| "add".into());
        if mode == "import" {
            let text = self.connector_import_text.trim().to_string();
            if text.is_empty() {
                self.connector_form_error = "Paste MCP server JSON to import".into();
                return;
            }
            match self.runtime.connectors.import_json(&text) {
                Ok(defs) => {
                    let names: Vec<String> = defs.iter().map(|d| d.name.clone()).collect();
                    self.connector_dialog = None;
                    self.status = format!(
                        "Imported {} MCP connector(s): {}",
                        names.len(),
                        names.join(", ")
                    );
                    for name in names {
                        self.spawn_connector_connect(name, ctx);
                    }
                }
                Err(e) => self.connector_form_error = format!("{e:#}"),
            }
            return;
        }
        let def = match self.connector_form_to_def() {
            Ok(def) => def,
            Err(e) => {
                self.connector_form_error = format!("{e:#}");
                return;
            }
        };
        let name = def.name.clone();
        let enabled = def.enabled;
        if let Err(e) = self.runtime.connectors.upsert(def) {
            self.connector_form_error = format!("{e:#}");
            return;
        }
        if let Err(e) = self.runtime.connectors.set_enabled(
            &name,
            enabled,
            &self.runtime.registry,
            &self.runtime.resources,
        ) {
            self.connector_form_error = format!("{e:#}");
            return;
        }
        self.connector_dialog = None;
        if enabled {
            self.spawn_connector_connect(name, ctx);
        } else {
            self.status = format!("Saved connector {} (disabled)", name);
        }
    }

    fn toggle_connector(&mut self, name: &str, enabled: bool, ctx: &egui::Context) {
        match self.runtime.connectors.set_enabled(
            name,
            enabled,
            &self.runtime.registry,
            &self.runtime.resources,
        ) {
            Ok(_) if enabled => self.spawn_connector_connect(name.to_string(), ctx),
            Ok(_) => {
                self.tool_names = self.runtime.registry.all_names();
                self.status = format!("Connector {} disabled", name);
            }
            Err(e) => self.status = format!("Could not update connector: {e:#}"),
        }
    }

    fn remove_connector(&mut self, name: &str) {
        match self
            .runtime
            .connectors
            .remove(name, &self.runtime.registry, &self.runtime.resources)
        {
            Ok(_) => {
                self.tool_names = self.runtime.registry.all_names();
                self.status = format!("Removed connector {}", name);
            }
            Err(e) => self.status = format!("Could not remove connector: {e:#}"),
        }
    }

    fn toggle_tool(&mut self, name: &str) {
        if self.runtime.custom_tools.is_custom(name) {
            let current = self
                .runtime
                .custom_tools
                .get(name)
                .map(|t| t.enabled)
                .unwrap_or(true);
            match self
                .runtime
                .custom_tools
                .set_enabled(name, !current, &self.runtime.registry)
            {
                Ok(def) => {
                    self.status = format!(
                        "Custom tool {} {}",
                        def.name,
                        if def.enabled { "enabled" } else { "disabled" }
                    )
                }
                Err(e) => self.status = format!("Could not update custom tool: {e:#}"),
            }
        } else {
            let current = self.runtime.registry.is_enabled(name);
            match self.runtime.registry.set_enabled(name, !current) {
                Ok(()) => {
                    self.status = format!(
                        "Tool {} {}",
                        name,
                        if current { "disabled" } else { "enabled" }
                    )
                }
                Err(e) => self.status = format!("Could not update tool: {e:#}"),
            }
        }
        self.tool_names = self.runtime.registry.all_names();
    }

    fn open_tool_editor(&mut self, name: Option<&str>) {
        self.tool_form_error.clear();
        self.tool_form_editing = name.map(str::to_string);
        if let Some(name) = name {
            if let Some(def) = self.runtime.custom_tools.get(name) {
                self.tool_form_name = def.name;
                self.tool_form_description = def.description;
                self.tool_form_command = def.command;
                self.tool_form_schema =
                    serde_json::to_string_pretty(&def.input_schema).unwrap_or_else(|_| "{}".into());
                self.tool_form_timeout = def.timeout_secs.to_string();
            }
        } else {
            self.tool_form_name.clear();
            self.tool_form_description.clear();
            self.tool_form_command.clear();
            self.tool_form_schema = "{\"type\": \"object\", \"properties\": {}}".into();
            self.tool_form_timeout = "120".into();
        }
        self.tool_form_open = true;
    }

    fn submit_tool_form(&mut self) {
        let schema: Value = match serde_json::from_str(if self.tool_form_schema.trim().is_empty() {
            "{\"type\": \"object\", \"properties\": {}}"
        } else {
            self.tool_form_schema.trim()
        }) {
            Ok(v @ Value::Object(_)) => v,
            Ok(_) => {
                self.tool_form_error = "Input schema must be a JSON object".into();
                return;
            }
            Err(e) => {
                self.tool_form_error = format!("Invalid schema JSON: {e}");
                return;
            }
        };
        let timeout_secs: u64 = self.tool_form_timeout.trim().parse().unwrap_or(0);
        let existing = self
            .tool_form_editing
            .as_ref()
            .and_then(|n| self.runtime.custom_tools.get(n));
        let def = crate::custom_tools::CustomToolDef {
            name: self.tool_form_name.trim().to_string(),
            description: self.tool_form_description.trim().to_string(),
            command: self.tool_form_command.trim().to_string(),
            input_schema: schema,
            timeout_secs,
            enabled: existing.as_ref().map(|d| d.enabled).unwrap_or(true),
        };
        match self
            .runtime
            .custom_tools
            .upsert(def, &self.runtime.registry)
        {
            Ok(saved) => {
                self.status = format!("Saved custom tool {}", saved.name);
                self.tool_form_open = false;
                self.tool_form_editing = None;
                self.tool_names = self.runtime.registry.all_names();
                self.selected_tool = Some(saved.name);
            }
            Err(e) => self.tool_form_error = format!("{e:#}"),
        }
    }

    fn delete_custom_tool(&mut self, name: &str) {
        match self
            .runtime
            .custom_tools
            .delete(name, &self.runtime.registry)
        {
            Ok(_) => {
                if self.selected_tool.as_deref() == Some(name) {
                    self.selected_tool = None;
                }
                self.tool_names = self.runtime.registry.all_names();
                self.status = format!("Deleted custom tool {}", name);
            }
            Err(e) => self.status = format!("Could not delete custom tool: {e:#}"),
        }
    }

    fn open_skill_editor(&mut self, name: Option<&str>) {
        self.skill_form_error.clear();
        self.skill_form_editing = name.map(str::to_string);
        if let Some(name) = name {
            let body = self
                .runtime
                .skills
                .load_any(name)
                .map(|s| s.body)
                .unwrap_or_default();
            let summary = self
                .runtime
                .skills
                .all_summaries()
                .into_iter()
                .find(|s| s.name == name);
            self.skill_form_name = name.to_string();
            self.skill_form_description = summary
                .as_ref()
                .map(|s| s.description.clone())
                .unwrap_or_default();
            self.skill_form_when = summary
                .as_ref()
                .and_then(|s| s.when_to_use.clone())
                .unwrap_or_default();
            self.skill_form_body = body;
        } else {
            self.skill_form_name.clear();
            self.skill_form_description.clear();
            self.skill_form_when.clear();
            self.skill_form_body.clear();
        }
        self.skill_form_open = true;
    }

    fn submit_skill_form(&mut self) {
        let name = self.skill_form_name.trim().to_string();
        let result = if let Some(existing) = self.skill_form_editing.clone() {
            self.runtime.skills.update_skill(
                &existing,
                &self.skill_form_description,
                Some(&self.skill_form_when),
                &self.skill_form_body,
            )
        } else {
            self.runtime.skills.create_skill(
                &name,
                &self.skill_form_description,
                Some(&self.skill_form_when),
                &self.skill_form_body,
            )
        };
        match result {
            Ok(path) => {
                self.skill_form_open = false;
                self.skill_form_editing = None;
                self.status = format!("Saved skill to {}", path.display());
            }
            Err(e) => self.skill_form_error = format!("{e:#}"),
        }
    }

    fn delete_skill(&mut self, name: &str) {
        match self.runtime.skills.delete_skill(name) {
            Ok(()) => self.status = format!("Deleted skill {}", name),
            Err(e) => self.status = format!("Could not delete skill: {e:#}"),
        }
    }

    fn refresh_review_summary(&mut self) {
        self.git_health = GitHealth::Loading;
        let snapshot = collect_git_status(&self.runtime.workspace_root);
        self.git_health = snapshot.health;
        self.git_error = snapshot.error;
        match snapshot.health {
            GitHealth::Clean | GitHealth::Changed => {
                self.review_summary = snapshot.summary;
                self.review_changed_files =
                    snapshot.entries.iter().map(|e| e.path.clone()).collect();
                self.review_summary_loaded = Some(Instant::now());
                self.git_stale = false;
            }
            GitHealth::Loading | GitHealth::Unavailable | GitHealth::Failed => {
                // Keep the last good parsed data, explicitly marked stale.
                self.git_stale = self.review_summary_loaded.is_some();
            }
        }
    }

    fn review_prompt(&self, security: bool) -> String {
        build_review_prompt(
            security,
            self.review_security,
            &self.review_depth,
            &self.review_changed_files,
            &self.review_summary,
        )
    }

    fn start_review(&mut self, ctx: &egui::Context, security: bool) {
        if self.chat_busy {
            self.status = "Wait for the current turn to finish before starting a review".into();
            return;
        }
        if !self.review_model.trim().is_empty() && self.review_model != self.chat_model {
            self.set_chat_model(self.review_model.clone());
        }
        let prompt = self.review_prompt(security);
        if !self.new_session() {
            return;
        }
        self.chat_input = prompt;
        self.send_chat(ctx);
        self.status = format!(
            "{} started ({})",
            if security {
                "Security review"
            } else {
                "Code review"
            },
            self.review_model
        );
    }

    fn send_review_to_agent(&mut self, security: bool) {
        let prompt = self.review_prompt(security);
        self.agent_prompt = prompt;
        self.tab = Tab::Agent;
        if let Some(preset) = self.runtime.agent_presets.get("code-reviewer") {
            self.agent_preset_id = preset.id.clone();
            if let Some(model) = preset.model {
                self.agent_model = model;
            }
        }
        self.status = "Review prompt prepared — choose a preset/model and fork the subagent".into();
    }

    fn start_remote_server(&mut self, ctx: &egui::Context) {
        if self.remote_server.is_some() {
            self.status = "Remote MCP server is already running".into();
            return;
        }
        let addr = self.settings_remote_addr.trim().to_string();
        if addr.is_empty() {
            self.status = "Enter a listen address such as 127.0.0.1:8788".into();
            return;
        }
        let token = self.settings_remote_token.trim().to_string();
        self.runtime.config.http_addr = addr.clone();
        self.runtime.config.http_token = if token.is_empty() {
            None
        } else {
            Some(token.clone())
        };
        if let Err(e) = self.persist_config() {
            self.status = format!("Could not save remote settings: {e:#}");
            return;
        }
        let server = self.runtime.server.clone();
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        let token_opt = if token.is_empty() { None } else { Some(token) };
        let addr_for_task = addr.clone();
        let handle = self.handle.spawn(async move {
            let res = crate::mcp::http::serve(server, &addr_for_task, token_opt).await;
            if let Err(e) = res {
                let _ = tx.send(UiEvent::Note(format!("Remote MCP server failed: {e:#}")));
                ctx2.request_repaint();
            }
        });
        self.remote_server = Some(handle);
        self.status = format!("Remote MCP server listening on http://{addr}/mcp");
    }

    fn stop_remote_server(&mut self) {
        if let Some(handle) = self.remote_server.take() {
            handle.abort();
            self.status = "Remote MCP server stopped".into();
        }
    }

    fn generate_remote_token(&mut self) {
        let token = format!("hns-{}", uuid::Uuid::new_v4().simple());
        self.settings_remote_token = token;
        self.status = "Generated a new remote access token (click Save & Start to apply)".into();
    }

    fn fork_agent(&mut self, ctx: &egui::Context) {
        let prompt = self.agent_prompt.trim().to_string();
        if prompt.is_empty() {
            self.status = "Enter an agent prompt first".into();
            return;
        }
        if self.agent_busy {
            self.status = "An agent is already running from this page".into();
            return;
        }
        let manager = self.runtime.agents.clone();
        let tx = self.events_tx.clone();
        let wait = self.agent_wait;
        let ctx2 = ctx.clone();
        self.agent_busy = true;
        self.agent_prompt.clear();
        let preset = self
            .runtime
            .agent_presets
            .get(&self.agent_preset_id)
            .or_else(|| self.runtime.agent_presets.active());
        let mut request = AgentRequest::new(prompt.clone());
        if let Some(preset) = &preset {
            request.name = Some(preset.name.clone());
            request.agent = preset.agent.clone();
            let model = if self.agent_model.trim().is_empty() {
                preset.model.clone()
            } else {
                Some(self.agent_model.trim().to_string())
            };
            request.model = model.filter(|m| !m.trim().is_empty());
            if !preset.system_prompt.trim().is_empty() {
                request.prompt = format!("{}\n\nTask:\n{}", preset.system_prompt.trim(), prompt);
            }
        } else if !self.agent_model.trim().is_empty() {
            request.model = Some(self.agent_model.trim().to_string());
        }
        self.agent_log.push(format!(
            "forking agent{} - {}",
            preset
                .as_ref()
                .map(|p| format!(" [{}]", p.name))
                .unwrap_or_default(),
            truncate(&prompt, 120)
        ));
        self.status = "Forking agent...".into();
        self.handle.spawn(async move {
            let info = match manager.fork(request).await {
                Ok(info) => info,
                Err(e) => {
                    let _ = tx.send(UiEvent::Note(format!("fork failed: {e:#}")));
                    let _ = tx.send(UiEvent::AgentDone(AgentOutcome {
                        id: "none".into(),
                        state: AgentState::Failed,
                        summary: format!("fork failed: {e:#}"),
                        output: String::new(),
                    }));
                    ctx2.request_repaint();
                    return;
                }
            };
            let id = info.id.clone();
            let _ = tx.send(UiEvent::Note(format!("agent {id} started")));
            ctx2.request_repaint();
            if wait {
                let done = manager
                    .wait(&id, Duration::from_secs(manager.config().timeout_secs + 5))
                    .await;
                let state = done
                    .as_ref()
                    .map(|d| d.state.clone())
                    .unwrap_or(AgentState::Failed);
                let raw = manager.output(&id).unwrap_or_default();
                let summary = crate::agent_orchestration::summarize_agent_output(&raw);
                let _ = tx.send(UiEvent::AgentDone(AgentOutcome {
                    id,
                    state,
                    summary: truncate(&summary, 500),
                    output: truncate(&raw, 60_000),
                }));
            } else {
                let _ = tx.send(UiEvent::Note(format!(
                    "agent {id} running in background (see runs below)"
                )));
                let _ = tx.send(UiEvent::AgentDone(AgentOutcome {
                    id,
                    state: AgentState::Running,
                    summary: "started; track it in the runs table".into(),
                    output: String::new(),
                }));
            }
            ctx2.request_repaint();
        });
    }

    fn run_selected_tool(&mut self, ctx: &egui::Context) {
        let Some(tool) = self.selected_tool.clone() else {
            return;
        };
        let parsed: Value = match serde_json::from_str(if self.tool_args.trim().is_empty() {
            "{}"
        } else {
            &self.tool_args
        }) {
            Ok(v @ Value::Object(_)) => v,
            Ok(_) => {
                self.tool_result = "Arguments must be a JSON object".into();
                self.tool_result_error = true;
                return;
            }
            Err(e) => {
                self.tool_result = format!("Invalid JSON arguments: {e}");
                self.tool_result_error = true;
                return;
            }
        };
        let registry = self.runtime.registry.clone();
        let tx = self.events_tx.clone();
        let ctx2 = ctx.clone();
        let tool_for_task = tool.clone();
        self.tool_busy = true;
        self.status = format!("Calling {tool}...");
        self.handle.spawn(async move {
            let outcome = match registry.call(&tool_for_task, parsed).await {
                Ok(r) => ToolOutcome {
                    tool: tool_for_task,
                    ok: true,
                    is_error: r.is_error,
                    text: truncate(&r.joined_text(), 80_000),
                },
                Err(e) => ToolOutcome {
                    tool: tool_for_task,
                    ok: false,
                    is_error: true,
                    text: format!("{e:#}"),
                },
            };
            let _ = tx.send(UiEvent::ToolDone(outcome));
            ctx2.request_repaint();
        });
    }

    fn refresh(&mut self) {
        self.tasks = self.runtime.scheduler.list();
        self.refresh_sessions();
        let names = self.runtime.registry.all_names();
        if names != self.tool_names {
            self.tool_names = names;
        }
        if let Some(plan) = &self.plan {
            if let Some(fresh) = self.runtime.plans.current() {
                if fresh.path == plan.path {
                    self.plan = Some(fresh);
                }
            }
        }
        if self.tab == Tab::Plans
            && self
                .review_summary_loaded
                .map(|at| at.elapsed() > Duration::from_secs(3))
                .unwrap_or(true)
        {
            self.refresh_review_summary();
        }
        self.last_refresh = Instant::now();
    }

    fn toast(&self, ctx: &egui::Context, t: &Theme) {
        let elapsed = self.status_at.elapsed();
        if self.status.trim().is_empty() || elapsed > Duration::from_millis(4200) {
            return;
        }
        if self.status == self.last_status_seen && self.pending_question.is_some() {
            return;
        }
        egui::Area::new(egui::Id::new("dsh-toast"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-22.0, -178.0])
            .interactable(false)
            .show(ctx, |ui| {
                let galley = theme::layout_elided(
                    ui,
                    &self.status,
                    theme::font_regular(12.5),
                    t.btn_primary_fg,
                    520.0,
                );
                let pad = egui::vec2(14.0, 8.0);
                let size = galley.size() + pad * 2.0;
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::same(10), t.btn_primary_bg);
                ui.painter()
                    .galley(rect.min + pad, galley, t.btn_primary_fg);
            });
    }
}

impl eframe::App for IdeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_prefs_visuals(ctx);
        if let Some(prompt) = self.initial_prompt.take() {
            self.chat_input = prompt;
            self.send_chat(ctx);
        }
        if let Some(goal) = self.initial_cowork_goal.take() {
            self.tab = Tab::Cowork;
            self.cowork_app =
                std::env::var("HARNESS_UI_COWORK_APP").unwrap_or_else(|_| "chat".into());
            self.cowork_goal = goal;
            if self.cowork_title.trim().is_empty() {
                self.cowork_title =
                    format!("{} co-work", crate::cowork::app_title(&self.cowork_app));
            }
            self.start_cowork(ctx);
        }
        self.drain_events();
        self.check_hotkey(ctx);
        if std::env::var_os("HARNESS_UI_PREVIEW").is_none()
            && self.last_refresh.elapsed() > Duration::from_millis(500)
        {
            self.refresh();
        }
        if self.status != self.last_status_seen {
            self.last_status_seen = self.status.clone();
            self.status_at = Instant::now();
        }
        // Close popovers on Escape.
        if self.popover != Popover::None && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.popover = Popover::None;
        }
        let dark = self.applied_dark.unwrap_or(false);
        let t = Theme::new(dark);

        if self.sidebar_open {
            sidebar::sidebar(self, ctx, &t);
        }
        let left_margin = if self.sidebar_open { 0.0 } else { 46.0 };
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(t.bg).inner_margin(Margin {
                left: left_margin as i8,
                right: 0,
                top: 0,
                bottom: 0,
            }))
            .show(ctx, |ui| match self.tab {
                Tab::Chat => chat::chat_page(self, ui, ctx, &t),
                Tab::Cowork => workspace_pages::cowork_page(self, ui, ctx, &t),
                Tab::Projects => workspace_pages::projects_page(self, ui, ctx, &t),
                Tab::Work => workspace_pages::work_page(self, ui, ctx, &t),
                Tab::Design => workspace_pages::design_page(self, ui, ctx, &t),
                Tab::Plugins => pages::plugins_page(self, ui, ctx, &t),
                Tab::Tasks => pages::tasks_page(self, ui, ctx, &t),
                Tab::Plans => pages::plans_page(self, ui, ctx, &t),
                Tab::Tools => pages::tools_page(self, ui, ctx, &t),
                Tab::Skills => pages::skills_page(self, ui, ctx, &t),
                Tab::Agent => pages::agent_page(self, ui, ctx, &t),
                Tab::SidebarApp => workspace_pages::sidebar_app_page(self, ui, ctx, &t),
            });

        if !self.sidebar_open {
            egui::Area::new(egui::Id::new("dsh-expand-sidebar"))
                .order(egui::Order::Foreground)
                .fixed_pos(egui::pos2(8.0, 14.0))
                .show(ctx, |ui| {
                    if widgets::icon_button(ui, &t, theme::Icon::Sidebar, 30.0, Some(t.text2))
                        .on_hover_text("Show sidebar")
                        .clicked()
                    {
                        self.sidebar_open = true;
                    }
                });
        }

        settings::settings_modal(self, ctx, &t);
        chat::question_modal(self, ctx, &t);
        chat::approval_modal(self, ctx, &t);
        sidebar::popovers(self, ctx, &t);
        self.toast(ctx, &t);

        let active = self.chat_busy
            || self.pending_question.is_some()
            || !self.pending_approvals.is_empty()
            || self.status_at.elapsed() < Duration::from_millis(4400);
        ctx.request_repaint_after(Duration::from_millis(if active { 200 } else { 1_000 }));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.deny_all_pending_approvals("application closed before approval");
        if let Some(handle) = self.remote_server.take() {
            handle.abort();
        }
        self.save_prefs();
        self.runtime.shutdown();
    }
}

fn entries_from_record(record: &crate::sessions::SessionRecord) -> Vec<ChatEntry> {
    let mut entries = Vec::new();
    let by_id: std::collections::HashMap<&str, _> = record
        .messages
        .iter()
        .rev()
        .map(|m| (m.id.as_str(), m))
        .collect();
    let find_message_text = |id: &str| by_id.get(id).map(|m| m.text());
    if !record.events.is_empty() {
        for ev in &record.events {
            let time = ev
                .timestamp
                .with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string();
            match ev.kind.as_str() {
                "message" => {
                    let role = ev.data.get("role").and_then(Value::as_str).unwrap_or("");
                    let text = match ev.data.get("content").cloned().unwrap_or(Value::Null) {
                        Value::String(s) => s,
                        other => other.to_string(),
                    };
                    match role {
                        "user" => {
                            let mut e = ChatEntry::new(ChatKind::User, text);
                            e.time = time;
                            entries.push(e);
                        }
                        "assistant" if !text.trim().is_empty() => {
                            let mut e = ChatEntry::new(ChatKind::Assistant, text);
                            e.time = time;
                            entries.push(e);
                        }
                        _ => {}
                    }
                }
                "turn_started" => {
                    let id = ev
                        .data
                        .get("message_id")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(text) = find_message_text(id) {
                        let mut e = ChatEntry::new(ChatKind::User, text);
                        e.time = time;
                        entries.push(e);
                    }
                }
                "tool_call" => {
                    let tool = ev
                        .data
                        .get("tool")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let is_error = ev
                        .data
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let mut e = ChatEntry::new(
                        if is_error {
                            ChatKind::ToolError
                        } else {
                            ChatKind::Tool
                        },
                        tool,
                    );
                    e.args = compact_json(ev.data.get("arguments").unwrap_or(&Value::Null), 200);
                    e.detail = ev
                        .data
                        .get("output")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    e.time = time;
                    entries.push(e);
                }
                "turn_completed" => {
                    let id = ev
                        .data
                        .get("assistant_message_id")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if let Some(text) = find_message_text(id) {
                        if !text.trim().is_empty() {
                            let mut e = ChatEntry::new(ChatKind::Assistant, text);
                            e.time = time;
                            e.turn_usage_label = ev
                                .data
                                .get("usage_delta")
                                .cloned()
                                .and_then(|v| serde_json::from_value::<SessionUsage>(v).ok())
                                .map(|u| format_turn_usage_label(&u));
                            entries.push(e);
                        }
                    }
                }
                "turn_cancelled" => {
                    let mut e = ChatEntry::new(ChatKind::Info, "Stopped by user.");
                    e.time = time;
                    entries.push(e);
                }
                "turn_error" => {
                    let err = ev
                        .data
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("turn failed");
                    let mut e = ChatEntry::new(ChatKind::Error, format!("error: {err}"));
                    e.time = time;
                    entries.push(e);
                }
                _ => {}
            }
        }
    }
    if entries.is_empty() {
        for m in &record.messages {
            let text = m.text();
            if text.trim().is_empty() {
                continue;
            }
            let time = m
                .timestamp
                .with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string();
            let kind = if m.role == "user" {
                ChatKind::User
            } else {
                ChatKind::Assistant
            };
            let mut e = ChatEntry::new(kind, text);
            e.time = time;
            entries.push(e);
        }
    }
    entries
}

fn compact_json(value: &Value, max: usize) -> String {
    let s = match value {
        Value::Object(map) if map.is_empty() => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    };
    truncate(&s, max).replace('\n', " ")
}

fn truncate(s: &str, max: usize) -> String {
    crate::tools::truncate_chars(s, max)
}

/// Parse `HH:MM` 24-hour time.
fn parse_hhmm(time: &str) -> Option<(u32, u32)> {
    let (h, m) = time.trim().split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    if h < 24 && m < 60 {
        Some((h, m))
    } else {
        None
    }
}

/// Build a weekly RFC 5545 recurrence (DTSTART on this week's Monday, UTC).
fn weekly_rrule(byday: &str, time: &str) -> String {
    use chrono::Datelike;
    let (h, m) = parse_hhmm(time).unwrap_or((9, 0));
    let today = chrono::Utc::now().date_naive();
    let monday = today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64);
    format!(
        "DTSTART:{}T{:02}{:02}00Z\nRRULE:FREQ=WEEKLY;BYDAY={}",
        monday.format("%Y%m%d"),
        h,
        m,
        byday
    )
}

/// Map our canonical hotkey key names to egui keys.
fn egui_key(name: &str) -> Option<egui::Key> {
    match name {
        "SPACE" => return Some(egui::Key::Space),
        "ENTER" => return Some(egui::Key::Enter),
        "TAB" => return Some(egui::Key::Tab),
        "ESC" => return Some(egui::Key::Escape),
        _ => {}
    }
    if let Some(rest) = name.strip_prefix('F') {
        let fkeys = [
            egui::Key::F1,
            egui::Key::F2,
            egui::Key::F3,
            egui::Key::F4,
            egui::Key::F5,
            egui::Key::F6,
            egui::Key::F7,
            egui::Key::F8,
            egui::Key::F9,
            egui::Key::F10,
            egui::Key::F11,
            egui::Key::F12,
        ];
        if let Ok(n) = rest.parse::<usize>() {
            if (1..=12).contains(&n) {
                return Some(fkeys[n - 1]);
            }
        }
    }
    if name.chars().count() == 1 {
        return egui::Key::from_name(name);
    }
    None
}

/// Build a sample argument object from a JSON schema's properties.
fn example_from_schema(schema: &str) -> String {
    let Ok(schema) = serde_json::from_str::<Value>(schema) else {
        return "{}".into();
    };
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return "{}".into();
    };
    let mut out = serde_json::Map::new();
    for (key, prop) in props {
        let value = match prop.get("type").and_then(Value::as_str) {
            Some("string") => json!(""),
            Some("integer") | Some("number") => json!(0),
            Some("boolean") => json!(false),
            Some("array") => json!([]),
            Some("object") => json!({}),
            _ => {
                if prop.get("type").and_then(Value::as_array).is_some() {
                    json!("")
                } else {
                    json!(null)
                }
            }
        };
        out.insert(key.clone(), value);
    }
    serde_json::to_string_pretty(&Value::Object(out)).unwrap_or_else(|_| "{}".into())
}

// silence unused-import warnings for re-exported helpers used across submodules
#[allow(unused_imports)]
use {Color32 as _UiColor32, Pos2 as _UiPos2};

#[cfg(test)]
mod git_status_tests {
    use super::*;

    #[test]
    fn porcelain_z_parser_preserves_exact_paths_and_consumes_rename_source() {
        let entries = parse_git_status_porcelain_v1_z(
            b" M new.txt\0R  renamed.txt\0old.txt\0?? sp ace.txt\0A  staged.txt\0 D deleted.txt\0",
        )
        .unwrap();
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "new.txt",
                "renamed.txt",
                "sp ace.txt",
                "staged.txt",
                "deleted.txt"
            ]
        );
        assert_eq!(entries[0].index, ' ');
        assert_eq!(entries[0].worktree, 'M');
        assert_eq!(entries[1].index, 'R');
        assert_eq!(entries[1].original_path.as_deref(), Some("old.txt"));
        assert_eq!(entries[2].index, '?');
        assert_eq!(entries[3].index, 'A');
        assert_eq!(entries[4].worktree, 'D');
    }

    #[test]
    fn porcelain_z_parser_handles_unicode_spaces_tabs_newlines_and_collisions() {
        let raw = " M new.txt\0?? ew.txt\0?? spaced name.txt\0?? tab\tname.txt\0?? line\nname.txt\0?? हिन्दी-✓.txt\0";
        let entries = parse_git_status_porcelain_v1_z(raw.as_bytes()).unwrap();
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "new.txt",
                "ew.txt",
                "spaced name.txt",
                "tab\tname.txt",
                "line\nname.txt",
                "हिन्दी-✓.txt"
            ]
        );
        assert!(
            !paths.contains(&"ew.txt") || paths.iter().filter(|p| **p == "ew.txt").count() == 1
        );
        assert!(paths.contains(&"new.txt"));
        // Display escaping is separate from identity.
        assert_eq!(
            escape_git_path_for_display("tab\tname.txt"),
            "tab\\tname.txt"
        );
        assert_eq!(
            escape_git_path_for_display("line\nname.txt"),
            "line\\nname.txt"
        );
        let lines = git_status_summary_lines(&entries);
        assert_eq!(lines[0], " M new.txt");
        assert_eq!(lines[2], "?? spaced name.txt");
        assert_eq!(lines[4], "?? line\\nname.txt");
        assert_eq!(escape_git_path_for_display("हिन्दी-✓.txt"), "हिन्दी-✓.txt");
    }

    #[test]
    fn porcelain_z_parser_rejects_malformed_and_missing_rename_source() {
        assert!(parse_git_status_porcelain_v1_z(b"M new.txt\0").is_err());
        assert!(parse_git_status_porcelain_v1_z(b"R  dest.txt\0").is_err());
        assert!(parse_git_status_porcelain_v1_z(b"R  dest.txt\0\0").is_err());
        assert!(parse_git_status_porcelain_v1_z(b"?? a\0?? b\0").is_ok());
    }

    #[test]
    fn effective_permission_labels_explain_restrictions_and_saved_preference() {
        use crate::permission::PermissionMode;
        assert_eq!(
            permission_display_label(PermissionMode::Plan),
            "Plan (restricted)"
        );
        assert_eq!(
            permission_display_label(PermissionMode::ReadOnly),
            "Read Only"
        );
        assert_eq!(
            permission_display_label(PermissionMode::AcceptEdits),
            "Workspace Write"
        );
        let plan_note = permission_restriction_explanation(PermissionMode::Plan, "Workspace Write");
        assert!(plan_note.contains("Plan mode is active"));
        assert!(plan_note.contains("workspace mutations are blocked"));
        assert!(plan_note.contains("Saved permission preference: Workspace Write"));
        let readonly_note =
            permission_restriction_explanation(PermissionMode::ReadOnly, "Workspace Write");
        assert!(readonly_note.contains("Read Only is enforced"));
        assert!(readonly_note.contains("Saved permission preference: Workspace Write"));
        // Shared mapping remains authoritative: Plan always overrides label.
        let effective = crate::permission::effective_ui_mode("Plan mode", "Workspace Write");
        assert_eq!(effective, PermissionMode::Plan);
        assert_eq!(
            crate::permission::effective_ui_mode("Standard mode", "Read Only"),
            PermissionMode::ReadOnly
        );
    }

    #[test]
    fn usage_labels_use_provider_totals_and_label_missing_usage() {
        let mut session = crate::chat::SessionUsage::default();
        let turn = crate::chat::SessionUsage {
            prompt_tokens: 10,
            completion_tokens: 4,
            total_tokens: 14,
            requests: 1,
            turns: 1,
            ..Default::default()
        };
        session.accumulate(&turn);
        session.accumulate(&turn);
        assert_eq!(format_session_usage_label(&session), "Session 28 tok");
        assert_eq!(
            format_turn_usage_label(&turn),
            "Turn 14 tok · final output 4 tok"
        );
        let missing = crate::chat::SessionUsage {
            requests: 2,
            turns: 1,
            ..Default::default()
        };
        assert!(format_session_usage_label(&missing).contains("unavailable"));
        assert!(format_turn_usage_label(&missing).contains("unavailable"));
        let unicode_turn = crate::chat::SessionUsage {
            prompt_tokens: 20,
            completion_tokens: 6,
            total_tokens: 26,
            requests: 2,
            turns: 1,
            tool_calls: 1,
            ..Default::default()
        };
        assert_eq!(
            format_turn_usage_label(&unicode_turn),
            "Turn 26 tok · total output 6 tok",
            "records without a per-response count never pass a total off as final"
        );
        let two_requests = crate::chat::SessionUsage {
            prompt_tokens: 20,
            completion_tokens: 8,
            total_tokens: 28,
            requests: 2,
            final_completion_tokens: Some(4),
            ..Default::default()
        };
        assert_eq!(
            format_turn_usage_label(&two_requests),
            "Turn 28 tok · total output 8 tok · final output 4 tok"
        );
    }

    #[test]
    fn git_retry_health_messages_are_explicit_and_do_not_claim_success_on_failure() {
        assert!(git_retry_status_message(GitHealth::Clean, 0, None).contains("working tree clean"));
        assert!(git_retry_status_message(GitHealth::Changed, 2, None).contains("2 changed file(s)"));
        let unavailable =
            git_retry_status_message(GitHealth::Unavailable, 0, Some("not a Git repository"));
        assert!(
            unavailable.contains("unavailable") && unavailable.contains("not a Git repository")
        );
        let failed = git_retry_status_message(GitHealth::Failed, 0, Some("permission denied"));
        assert!(failed.contains("failed") && failed.contains("permission denied"));
        assert!(!git_retry_status_message(GitHealth::Failed, 0, None).contains("Refreshed"));
    }

    fn run_git(cwd: &std::path::Path, args: &[&str]) -> std::process::Output {
        std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .expect("git command")
    }

    #[test]
    fn git_status_real_fixture_handles_renames_unicode_controls_and_review_prompt_model() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(run_git(&repo, &["init"]).status.success());
        assert!(
            run_git(&repo, &["config", "user.email", "test@example.com"])
                .status
                .success()
        );
        assert!(run_git(&repo, &["config", "user.name", "Test"])
            .status
            .success());
        std::fs::write(repo.join("tracked.txt"), "base\n").unwrap();
        std::fs::write(
            repo.join("old.txt"),
            "rename me with enough content for git\n",
        )
        .unwrap();
        assert!(run_git(&repo, &["add", "tracked.txt", "old.txt"])
            .status
            .success());
        assert!(run_git(&repo, &["commit", "-m", "seed"]).status.success());
        let clean = collect_git_status(&repo);
        assert_eq!(clean.health, GitHealth::Clean);
        assert!(clean.entries.is_empty());
        assert!(clean.summary.contains("Working tree clean"));

        std::fs::write(repo.join("tracked.txt"), "changed\n").unwrap();
        assert!(run_git(&repo, &["mv", "old.txt", "renamed.txt"])
            .status
            .success());
        for name in [
            "new.txt",
            "sp ace.txt",
            "tab\tname.txt",
            "line\nname.txt",
            "हिन्दी-✓.txt",
        ] {
            std::fs::write(repo.join(name), "untracked\n").unwrap();
        }
        let snapshot = collect_git_status(&repo);
        assert_eq!(snapshot.health, GitHealth::Changed);
        assert!(snapshot.error.is_none());
        let files: Vec<&str> = snapshot.entries.iter().map(|e| e.path.as_str()).collect();
        assert!(files.contains(&"new.txt"), "{files:?}");
        // The old `line.get(3..)` bug could fabricate `ew.txt` from `new.txt`.
        assert!(!files.contains(&"ew.txt"), "phantom path: {files:?}");
        assert!(files.contains(&"tracked.txt"));
        assert!(files.contains(&"renamed.txt"));
        assert!(files.contains(&"sp ace.txt"));
        assert!(files.contains(&"tab\tname.txt"));
        assert!(files.contains(&"line\nname.txt"));
        assert!(files.contains(&"हिन्दी-✓.txt"));
        assert!(
            snapshot.summary.contains("<- old.txt"),
            "{}",
            snapshot.summary
        );
        // Review prompt uses the exact same parsed changed-file model.
        let prompt = build_review_prompt(
            false,
            false,
            "Standard",
            &files.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            &snapshot.summary,
        );
        assert!(prompt.contains("- new.txt"));
        assert!(!prompt.contains("- ew.txt"));
        assert!(prompt.contains("- renamed.txt"));
        assert!(prompt.contains("- sp ace.txt"));
        assert!(prompt.contains("- हिन्दी-✓.txt"));
        assert!(prompt.contains("<- old.txt"));

        let non_repo = dir.path().join("not-a-repo");
        std::fs::create_dir_all(&non_repo).unwrap();
        let unavailable = collect_git_status(&non_repo);
        assert_eq!(unavailable.health, GitHealth::Unavailable);
        assert!(unavailable
            .error
            .as_deref()
            .unwrap()
            .contains("not a Git repository"));
        assert!(unavailable.summary.is_empty());
    }

    #[test]
    fn durable_turn_usage_fixture_reconstructs_labels_and_totals_for_resume() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let store = crate::sessions::SessionStore::open(&dir.path().join("data"), &ws).unwrap();
        let record = store.create_session(&ws, Some("usage-fixture")).unwrap();
        for i in 0..2 {
            let op = format!("turn-{i}");
            let reservation = store
                .begin_turn(&record.id, &op, json!(format!("prompt {i}")))
                .unwrap();
            let delta = SessionUsage {
                prompt_tokens: 10,
                completion_tokens: 4,
                total_tokens: 14,
                requests: 1,
                ..Default::default()
            };
            store
                .finalize_turn(
                    &reservation,
                    crate::sessions::TurnFinalize {
                        assistant_content: json!(format!("reply {i}")),
                        tool_events: Vec::new(),
                        outcome: "completed".into(),
                        stop_reason: "completed".into(),
                        provider_finish_reason: Some("stop".into()),
                        usage_delta: Some(delta),
                        context: None,
                    },
                )
                .unwrap();
        }
        let loaded = store.get(&record.id).unwrap();
        assert_eq!(loaded.usage.total_tokens, 28);
        assert_eq!(format_session_usage_label(&loaded.usage), "Session 28 tok");
        let entries = entries_from_record(&loaded);
        let users = entries.iter().filter(|e| e.kind == ChatKind::User).count();
        let assistants: Vec<&ChatEntry> = entries
            .iter()
            .filter(|e| e.kind == ChatKind::Assistant)
            .collect();
        assert_eq!(users, 2);
        assert_eq!(assistants.len(), 2);
        for entry in assistants {
            assert_eq!(
                entry.turn_usage_label.as_deref(),
                Some("Turn 14 tok · final output 4 tok")
            );
        }
    }

    #[test]
    fn restricted_startup_policy_is_not_widened_by_saved_preferences() {
        // Model the load_prefs/effective_permission decision without needing an
        // actual window: Read Only startup pins over a saved Workspace Write
        // preference; Plan startup is represented by mode Plan itself.
        let saved = "Workspace Write";
        assert_eq!(
            crate::permission::effective_ui_mode("Plan mode", saved),
            crate::permission::PermissionMode::Plan
        );
        let override_mode = crate::permission::PermissionMode::ReadOnly;
        let effective = if override_mode.is_restricted()
            && override_mode != crate::permission::PermissionMode::Plan
        {
            override_mode
        } else {
            crate::permission::effective_ui_mode("Standard mode", saved)
        };
        assert_eq!(effective, crate::permission::PermissionMode::ReadOnly);
        assert_eq!(permission_display_label(effective), "Read Only");
        let note = permission_restriction_explanation(effective, saved);
        assert!(note.contains("Read Only is enforced"));
        assert!(note.contains("Saved permission preference: Workspace Write"));
        assert!(!note.contains("Permits workspace edits"));
        // Plan never presents the saved preference as the effective policy.
        let plan_label =
            permission_display_label(crate::permission::effective_ui_mode("Plan mode", saved));
        assert_eq!(plan_label, "Plan (restricted)");
        assert_ne!(plan_label, "Workspace Write");
    }

    fn ui_test_dsh_scope() -> Option<std::path::PathBuf> {
        let candidate = std::env::var("HARNESS_DSH_ROOT")
            .ok()
            .map(std::path::PathBuf::from)?;
        let scope = if candidate
            .join("dsh-compaction-basic")
            .join("package.json")
            .is_file()
        {
            candidate
        } else if candidate
            .join("@deepseek-ai")
            .join("dsh-compaction-basic")
            .join("package.json")
            .is_file()
        {
            candidate.join("@deepseek-ai")
        } else {
            return None;
        };
        if scope.join("dsh-llm").join("package.json").is_file()
            && scope
                .join("dsh-session-store")
                .join("package.json")
                .is_file()
        {
            Some(scope)
        } else {
            None
        }
    }

    async fn ui_read_http_request(
        stream: &mut tokio::net::TcpStream,
    ) -> Option<(String, String, Value)> {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end;
        loop {
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = head.lines();
        let request_line = lines.next().unwrap_or("").to_string();
        let method = request_line
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string();
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .to_string();
        let mut content_length = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
        }
        while buf.len() < header_end + content_length {
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = &buf[header_end..buf.len().min(header_end + content_length)];
        let value = serde_json::from_slice(body).unwrap_or(Value::Null);
        Some((method, path, value))
    }

    async fn ui_start_fake_model() -> String {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let Some((method, path, body)) = ui_read_http_request(&mut stream).await else {
                        return;
                    };
                    if method == "GET" && path.ends_with("/models") {
                        let body = serde_json::to_string(
                            &json!({"object":"list","data":[{"id":"fake-model"}]}),
                        )
                        .unwrap();
                        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(body.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }
                    let last_user = body
                        .get("messages")
                        .and_then(Value::as_array)
                        .and_then(|msgs| {
                            msgs.iter()
                                .rev()
                                .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                        })
                        .map(|m| m.get("content").cloned().unwrap_or(Value::Null).to_string())
                        .unwrap_or_default();
                    let reply = if last_user.contains("CONTEXT CHECKPOINT COMPACTION") {
                        "Summary UI DSH checkpoint: Priority preserved src/ui_context.rs; constraint never delete user data."
                    } else {
                        "ui reply"
                    };
                    let chunks = [
                        json!({"choices":[{"delta":{"role":"assistant","content":reply},"finish_reason":null}]}),
                        json!({"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}),
                    ];
                    let mut sse = String::new();
                    for chunk in chunks {
                        sse.push_str(&format!("data: {}\n\n", chunk));
                    }
                    sse.push_str("data: [DONE]\n\n");
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(sse.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        format!("http://{addr}/v1")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_local_dsh_compaction_via_ui_path_persists_restores_and_ui_policy_stays_restricted(
    ) {
        let base_url = ui_start_fake_model().await;
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let Some(scope) = ui_test_dsh_scope() else {
            eprintln!("skipping UI DSH compaction test: set HARNESS_DSH_ROOT to installed @deepseek-ai packages");
            return;
        };
        let mut config = crate::config::Config::default();
        config.workspace_root = Some(ws.clone());
        config.data_dir = Some(dir.path().join("data"));
        config.freefall.enabled = false;
        config.freefall.auto_discover = false;
        config.agents.program = "true".into();
        config.agents.use_opencode_flags = false;
        config.harness = crate::tools::harness::HarnessConfig {
            base_url,
            model: "fake-model".into(),
            api_key: Some("local-test-key".into()),
            auto_discover_local: false,
            compaction_backend: Some("deepseek-harness".into()),
            dsh_package_root: Some(scope.to_string_lossy().to_string()),
            context_window_tokens: Some(8192),
            context_input_budget_tokens: Some(5000),
            context_output_reserve_tokens: Some(128),
            ..Default::default()
        };
        let runtime = AppRuntime::build(config, Some(&ws)).await.unwrap();
        let handle = tokio::runtime::Handle::current();
        let mut app = IdeApp::new(runtime, handle);
        app.load_prefs();
        let record = app
            .runtime
            .sessions
            .create_session(&ws, Some("ui-dsh-session"))
            .unwrap();
        app.session_id = record.id.clone();
        {
            let mut guard = app.chat.lock().await;
            guard.system_prompt = "System prompt for UI DSH integration test.".into();
            for i in 0..12u64 {
                let m = json!({
                    "role": if i % 2 == 0 { "user" } else { "assistant" },
                    "content": format!("Priority goal {i}: keep src/ui_context.rs; constraint never delete user data; decision chose UI path; error failure fixed by correction. {}", "detail ".repeat(8))
                });
                guard.context.sync_message(m.clone(), i, "seed");
                guard.messages.push(m);
            }
        }
        let ctx = egui::Context::default();
        app.compact_chat(&ctx);
        let deadline = Instant::now() + Duration::from_secs(30);
        while app.chat_busy && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
            app.drain_events();
        }
        assert!(!app.chat_busy, "UI DSH compaction timed out");
        assert!(
            app.status.contains("via deepseek-harness"),
            "UI status: {}",
            app.status
        );
        let lines = app.context_status_lines();
        assert!(
            lines.iter().any(|l| l.contains("deepseek-harness")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("Last compaction")),
            "{lines:?}"
        );
        let persisted = app.runtime.sessions.get(&record.id).unwrap();
        assert_eq!(
            persisted.context.last_backend,
            Some(crate::context::CompactionBackend::DeepSeekHarness)
        );
        let compaction = persisted
            .context
            .compactions
            .last()
            .expect("compaction record");
        assert_eq!(
            compaction.backend,
            crate::context::CompactionBackend::DeepSeekHarness
        );
        assert!(compaction
            .package_version
            .as_deref()
            .unwrap_or("")
            .starts_with("0.3.0"));
        assert!(persisted.context.projection.iter().any(|m| m["content"]
            .as_str()
            .unwrap_or("")
            .contains("<compacted-summary")));
        // Same restore used by CLI resume/UI open restores the checkpoint projection.
        let mut restored = ChatSession::default();
        restored.restore_context(persisted.context.clone(), &[]);
        assert!(restored.messages.iter().any(|m| m["content"]
            .as_str()
            .unwrap_or("")
            .contains("Summary UI DSH checkpoint")));
        assert!(restored.context.history.len() >= 12);

        // UI-08: effective policy drives composer/settings labels and runtime.
        app.permission = "Workspace Write".into();
        app.mode = "Plan mode".into();
        app.sync_registry_permission();
        assert_eq!(app.effective_permission_label(), "Plan (restricted)");
        assert_eq!(
            app.runtime.registry.permission_mode(),
            crate::permission::PermissionMode::Plan
        );
        let plan_note = app.permission_explanation();
        assert!(plan_note.contains("Plan mode is active"));
        assert!(plan_note.contains("Saved permission preference: Workspace Write"));
        app.mode = "Standard mode".into();
        app.startup_restricted_override = Some(crate::permission::PermissionMode::ReadOnly);
        app.sync_registry_permission();
        assert_eq!(app.effective_permission_label(), "Read Only");
        assert_eq!(
            app.runtime.registry.permission_mode(),
            crate::permission::PermissionMode::ReadOnly
        );
        app.startup_restricted_override = None;

        // UI-08 approval paths: fail-closed cancellation/Escape denies every
        // queued request; Approve Once resolves exactly one request as approved.
        let mut decisions = Vec::new();
        for _ in 0..2 {
            let req = ApprovalRequest::new(
                "write_file",
                crate::permission::Effect::Mutate,
                crate::permission::PermissionMode::Default,
                json!({"path": "plan.txt"}),
                Duration::from_secs(60),
            );
            let (tx, rx) = tokio::sync::oneshot::channel();
            app.pending_approvals.push_back(PendingApproval {
                request: req,
                reply: Some(tx),
            });
            decisions.push(rx);
        }
        app.deny_all_pending_approvals("denied by user (Escape)");
        for rx in decisions {
            let decision = rx.await.unwrap().unwrap();
            assert!(
                !decision.approved,
                "Escape/cancel must deny pending approvals"
            );
        }
        let req = ApprovalRequest::new(
            "write_file",
            crate::permission::Effect::Mutate,
            crate::permission::PermissionMode::Default,
            json!({"path": "once.txt"}),
            Duration::from_secs(60),
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.pending_approvals.push_back(PendingApproval {
            request: req,
            reply: Some(tx),
        });
        app.resolve_next_approval(true, None);
        let decision = rx.await.unwrap().unwrap();
        assert!(decision.approved);
        assert_eq!(decision.scope, crate::approval::ApprovalScope::SingleAction);
        assert!(app.pending_approvals.is_empty());
        app.runtime.shutdown();
    }

    async fn ui_start_recording_model() -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
        use tokio::io::AsyncWriteExt;
        let requests: Arc<std::sync::Mutex<Vec<Value>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = requests.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let recorded = recorded.clone();
                tokio::spawn(async move {
                    let Some((method, path, body)) = ui_read_http_request(&mut stream).await else {
                        return;
                    };
                    if method == "GET" && path.ends_with("/models") {
                        let body = serde_json::to_string(
                            &json!({"object":"list","data":[{"id":"fixture"}]}),
                        )
                        .unwrap();
                        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(body.as_bytes()).await;
                        let _ = stream.shutdown().await;
                        return;
                    }
                    recorded.lock().unwrap().push(body.clone());
                    let msgs = body
                        .get("messages")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let last_role = msgs
                        .last()
                        .and_then(|m| m.get("role"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let last_is_image_parts = msgs
                        .last()
                        .map(|m| m.get("content").map(Value::is_array).unwrap_or(false))
                        .unwrap_or(false);
                    let prompt_text = msgs
                        .iter()
                        .rev()
                        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                        .map(|m| m.get("content").cloned().unwrap_or(Value::Null).to_string())
                        .unwrap_or_default();
                    let chunks = if last_role == "tool"
                        || (last_role == "user" && last_is_image_parts)
                    {
                        vec![
                            json!({"choices":[{"delta":{"role":"assistant","content":"ui reply"},"finish_reason":null}]}),
                            json!({"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}),
                        ]
                    } else if prompt_text.contains("READ_IMAGE_INVALID")
                        || prompt_text.contains("READ_IMAGE_VALID")
                    {
                        let file = if prompt_text.contains("READ_IMAGE_INVALID") {
                            "truncated.png"
                        } else {
                            "valid.png"
                        };
                        let call = json!({"id":"call_img","type":"function","function":{"name":"read_image","arguments":json!({"file_path": file}).to_string()}});
                        vec![
                            json!({"choices":[{"delta":{"role":"assistant","tool_calls":[call]},"finish_reason":null}]}),
                            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}),
                        ]
                    } else {
                        vec![
                            json!({"choices":[{"delta":{"role":"assistant","content":"ui reply"},"finish_reason":null}]}),
                            json!({"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}),
                        ]
                    };
                    let mut sse = String::new();
                    for chunk in chunks {
                        sse.push_str(&format!("data: {}\n\n", chunk));
                    }
                    sse.push_str("data: [DONE]\n\n");
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(sse.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{addr}/v1"), requests)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_chat_delivers_queued_cross_session_message_once_and_acks_on_success() {
        let (base_url, requests) = ui_start_recording_model().await;
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut config = crate::config::Config {
            workspace_root: Some(ws.clone()),
            data_dir: Some(dir.path().join("data")),
            agents: crate::agent_orchestration::AgentConfig {
                program: "true".into(),
                use_opencode_flags: false,
                ..Default::default()
            },
            harness: crate::tools::harness::HarnessConfig {
                base_url,
                model: "fixture".into(),
                api_key: Some("fixture-key".into()),
                auto_discover_local: false,
                ..Default::default()
            },
            ..Default::default()
        };
        config.freefall.enabled = false;
        config.freefall.auto_discover = false;
        let runtime = AppRuntime::build(config, Some(&ws)).await.unwrap();
        let handle = tokio::runtime::Handle::current();
        let mut app = IdeApp::new(runtime, handle);
        app.load_prefs();
        let record = app
            .runtime
            .sessions
            .create_session(&ws, Some("ui-inbox-target"))
            .unwrap();
        app.session_id = record.id.clone();
        // Queue from "another session" through the same durable inbox tool the
        // CLI and MCP clients use.
        let queued = app
            .runtime
            .sessions
            .send_message(&record.id, "QUEUED_UI_CROSS_SESSION_MARKER")
            .unwrap();
        assert_eq!(queued["queued"], true, "{queued}");
        app.chat_input = "UI_NEXT_TURN_AFTER_QUEUE".into();
        app.send_chat(&egui::Context::default());
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.chat_busy && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            app.drain_events();
        }
        assert!(!app.chat_busy, "UI turn timed out");
        let recorded = requests.lock().unwrap().clone();
        assert!(!recorded.is_empty(), "UI did not call the model");
        let body = serde_json::to_string(&recorded[0]).unwrap();
        assert_eq!(
            body.matches("QUEUED_UI_CROSS_SESSION_MARKER").count(),
            1,
            "{body}"
        );
        assert!(body.contains("UI_NEXT_TURN_AFTER_QUEUE"), "{body}");
        let persisted = app.runtime.sessions.get(&record.id).unwrap();
        assert!(
            persisted.inbox.is_empty(),
            "inbox not acknowledged: {:?}",
            persisted.inbox
        );
        assert!(
            persisted
                .events
                .iter()
                .any(|e| e.kind == "session_message_delivered"),
            "{:?}",
            persisted.events.iter().map(|e| &e.kind).collect::<Vec<_>>()
        );
        app.runtime.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_chat_rejects_truncated_image_and_valid_image_recovers() {
        use base64::Engine as _;
        let (base_url, requests) = ui_start_recording_model().await;
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let valid = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGElEQVR42mNkEGQgCTAxMIxqGNUwXDUAAGf+ADE+z+cXAAAAAElFTkSuQmCC")
            .unwrap();
        assert_eq!(valid.len(), 81);
        std::fs::write(ws.join("valid.png"), &valid).unwrap();
        std::fs::write(ws.join("truncated.png"), &valid[..33]).unwrap();
        let valid_b64 = base64::engine::general_purpose::STANDARD.encode(&valid);
        let truncated_b64 = base64::engine::general_purpose::STANDARD.encode(&valid[..33]);
        let mut config = crate::config::Config {
            workspace_root: Some(ws.clone()),
            data_dir: Some(dir.path().join("data")),
            agents: crate::agent_orchestration::AgentConfig {
                program: "true".into(),
                use_opencode_flags: false,
                ..Default::default()
            },
            harness: crate::tools::harness::HarnessConfig {
                base_url,
                model: "vision-test".into(),
                api_key: Some("fixture-key".into()),
                auto_discover_local: false,
                ..Default::default()
            },
            ..Default::default()
        };
        config.freefall.enabled = false;
        config.freefall.auto_discover = false;
        let runtime = AppRuntime::build(config, Some(&ws)).await.unwrap();
        let mut app = IdeApp::new(runtime, tokio::runtime::Handle::current());
        app.load_prefs();
        let record = app
            .runtime
            .sessions
            .create_session(&ws, Some("ui-img-recovery"))
            .unwrap();
        app.session_id = record.id.clone();
        let ctx = egui::Context::default();
        app.chat_input = "READ_IMAGE_INVALID".into();
        app.send_chat(&ctx);
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.chat_busy && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            app.drain_events();
        }
        assert!(!app.chat_busy, "UI invalid image turn timed out");
        let captured = requests.lock().unwrap().clone();
        assert!(captured.len() >= 2, "expected tool call and follow-up");
        let invalid_followup = serde_json::to_string(&captured[1]).unwrap();
        assert!(
            invalid_followup.contains("IMAGE_TRUNCATED"),
            "{invalid_followup}"
        );
        assert!(
            !invalid_followup.contains("image_url"),
            "{invalid_followup}"
        );
        assert!(!invalid_followup.contains(&truncated_b64));

        app.chat_input = "READ_IMAGE_VALID".into();
        app.send_chat(&ctx);
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.chat_busy && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            app.drain_events();
        }
        assert!(!app.chat_busy, "UI valid image turn timed out");
        let captured = requests.lock().unwrap().clone();
        let last = captured.last().unwrap();
        let blob = serde_json::to_string(last).unwrap();
        assert!(blob.contains("image_url"), "{blob}");
        assert!(blob.contains(&valid_b64), "{blob}");
        assert!(blob.contains("16x16"), "{blob}");
        app.runtime.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_approval_modal_expires_fail_closed_without_execution() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut config = crate::config::Config {
            workspace_root: Some(ws.clone()),
            data_dir: Some(dir.path().join("data")),
            agents: crate::agent_orchestration::AgentConfig {
                program: "true".into(),
                use_opencode_flags: false,
                ..Default::default()
            },
            harness: crate::tools::harness::HarnessConfig {
                auto_discover_local: false,
                ..Default::default()
            },
            ..Default::default()
        };
        config.freefall.enabled = false;
        config.freefall.auto_discover = false;
        let runtime = AppRuntime::build(config, Some(&ws)).await.unwrap();
        let handle = tokio::runtime::Handle::current();
        let mut app = IdeApp::new(runtime, handle);
        let req = ApprovalRequest::new(
            "write_file",
            crate::permission::Effect::Mutate,
            crate::permission::PermissionMode::Default,
            json!({"path": "must-not-exist.txt", "content": "nope"}),
            Duration::from_millis(1),
        );
        let (tx, rx) = tokio::sync::oneshot::channel();
        app.pending_approvals.push_back(PendingApproval {
            request: req,
            reply: Some(tx),
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        chat::approval_modal(&mut app, &egui::Context::default(), &Theme::new(true));
        let decision = rx.await.unwrap().unwrap();
        assert!(!decision.approved, "expired desktop approval must deny");
        assert!(
            decision.reason.as_deref().unwrap_or("").contains("expired"),
            "{:?}",
            decision.reason
        );
        assert!(app.pending_approvals.is_empty());
        assert!(!ws.join("must-not-exist.txt").exists());
        app.runtime.shutdown();
    }
}

#[cfg(test)]
mod draft_tests {
    use super::*;

    #[test]
    fn streaming_bursts_wake_once_and_preserve_tool_boundaries() {
        let mut batch = TextBatch::default();
        assert!(batch.append("hello"));
        let event = batch.clone();
        assert!(!batch.append(" 🌍"));
        assert_eq!(event.take(), "hello 🌍");
        assert!(batch.append("before"));
        let queued = batch.clone();
        batch = TextBatch::default();
        assert!(batch.append("after"));
        assert_eq!(queued.take(), "before");
        assert_eq!(batch.take(), "after");
    }

    async fn app(dir: &std::path::Path, workspace: &str) -> IdeApp {
        let ws = dir.join(workspace);
        std::fs::create_dir_all(&ws).unwrap();
        let mut config = crate::config::Config::default();
        config.data_dir = Some(dir.join("data"));
        config.workspace_root = Some(ws.clone());
        config.freefall.enabled = false;
        config.freefall.auto_discover = false;
        config.agents.program = "true".into();
        config.agents.use_opencode_flags = false;
        config.harness.auto_discover_local = false;
        let runtime = AppRuntime::build(config, Some(&ws)).await.unwrap();
        IdeApp::new(runtime, tokio::runtime::Handle::current())
    }

    fn session(app: &IdeApp, title: &str) -> String {
        let root = app.runtime.workspace_root.clone();
        app.runtime
            .sessions
            .create_session(&root, Some(title))
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn drafts_stay_with_their_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        let (a, b) = (session(&app, "A"), session(&app, "B"));
        app.open_session(&a);
        app.chat_input = "UNSENT_ONLY_A".into();
        let epoch = app.composer_epoch;

        assert!(app.new_session());
        assert_eq!(app.chat_input, "", "a new conversation starts empty");
        assert_ne!(app.composer_epoch, epoch, "undo history is not shared");
        app.chat_input = "typed before a session existed".into();

        app.open_session(&b);
        assert_eq!(app.chat_input, "");
        app.chat_input = "UNSENT_ONLY_B".into();

        app.open_session(&a);
        assert_eq!(app.chat_input, "UNSENT_ONLY_A");
        app.chat_input.push_str(" edited");
        app.open_session(&a);
        assert_eq!(app.chat_input, "UNSENT_ONLY_A edited", "reopening keeps it");

        app.open_session(&b);
        assert_eq!(app.chat_input, "UNSENT_ONLY_B");
        app.chat_input.clear();
        app.open_session(&a);
        app.open_session(&b);
        assert_eq!(app.chat_input, "", "a cleared draft does not come back");
    }

    #[tokio::test]
    async fn busy_or_failed_switches_leave_the_draft_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        let (a, b) = (session(&app, "A"), session(&app, "B"));
        app.open_session(&a);
        app.chat_input = "draft A".into();
        app.chat_busy = true;
        assert!(!app.new_session());
        app.open_session(&b);
        assert_eq!(
            (app.session_id.as_str(), app.chat_input.as_str()),
            (a.as_str(), "draft A")
        );
        app.chat_busy = false;
        app.open_session("missing");
        assert_eq!(app.chat_input, "draft A");
        // Conversation state still locked by a worker: nothing may be mixed.
        let chat = app.chat.clone();
        let guard = chat.lock().await;
        assert!(!app.new_session());
        app.open_session(&b);
        drop(guard);
        assert_eq!(
            (app.session_id.as_str(), app.chat_input.as_str()),
            (a.as_str(), "draft A")
        );
    }

    #[tokio::test]
    async fn drafts_of_deleted_sessions_are_released() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        let (a, b) = (session(&app, "A"), session(&app, "B"));
        app.open_session(&a);
        app.chat_input = "draft A".into();
        app.open_session(&b);
        assert_eq!(app.drafts.len(), 1);
        app.runtime.sessions.delete_session(&a).unwrap();
        app.new_session();
        assert!(app.drafts.is_empty());
    }

    #[tokio::test]
    async fn unsent_new_conversations_are_restored_separately() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        let a = session(&app, "A");
        app.chat_input = "FIRST idea".into();
        let first = app.draft_id.clone();
        assert!(app.new_session());
        assert_eq!(app.chat_input, "");
        app.chat_input = "SECOND idea".into();
        let second = app.draft_id.clone();
        assert_ne!(first, second);
        app.open_session(&a);
        assert_eq!(app.chat_input, "", "drafts do not leak into a session");
        let listed: Vec<String> = app.new_session_drafts().into_iter().map(|d| d.1).collect();
        assert_eq!(listed, ["Draft: SECOND idea", "Draft: FIRST idea"]);

        app.open_new_draft(&first);
        assert_eq!(
            (app.chat_input.as_str(), app.draft_id.as_str()),
            ("FIRST idea", first.as_str())
        );
        assert!(app.session_id.is_empty(), "restoring creates no session");
        app.open_new_draft(&second);
        assert_eq!(app.chat_input, "SECOND idea");
        assert_eq!(app.new_session_drafts().len(), 1);
        app.chat_input.clear();
        app.open_session(&a);
        assert_eq!(
            app.new_session_drafts().len(),
            1,
            "an emptied draft is gone"
        );
        assert_eq!(app.runtime.sessions.get(&a).unwrap().messages.len(), 0);
    }

    #[tokio::test]
    async fn restored_new_conversation_keeps_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        let project = app
            .runtime
            .projects
            .create("Apollo", "", "PROJECT_RULES")
            .unwrap();
        app.new_project_chat(&project.id);
        app.chat_input = "about apollo".into();
        let id = app.draft_id.clone();
        assert!(app.new_session());
        assert_eq!(app.chat_project_id, None);
        app.open_new_draft(&id);
        assert_eq!(app.chat_project_id.as_deref(), Some(project.id.as_str()));
        assert_eq!(app.chat_input, "about apollo");
        let prompt = app.chat.lock().await.system_prompt.clone();
        assert!(prompt.contains("PROJECT_RULES"), "{prompt}");
    }

    #[tokio::test]
    async fn a_sent_draft_does_not_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        app.chat_input = "SEND_ME".into();
        app.send_chat(&egui::Context::default());
        assert!(!app.session_id.is_empty());
        app.chat_busy = false;
        while app.chat.try_lock().is_err() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(app.new_session());
        assert!(app.drafts.is_empty());
    }

    #[tokio::test]
    async fn configured_permission_survives_restarts() {
        use crate::permission::PermissionMode;
        let dir = tempfile::tempdir().unwrap();
        let launch = |explicit: bool| {
            let dir = dir.path().to_path_buf();
            async move {
                let mut app = app(&dir, "ws").await;
                app.runtime.config.permission_explicit = explicit;
                app.load_prefs();
                app
            }
        };
        // First run without any setting: the label matches what is enforced and
        // saving it does not widen the next run.
        let first = launch(false).await;
        assert_eq!(first.effective_permission(), PermissionMode::Default);
        first.save_prefs();
        let mut second = launch(false).await;
        assert_eq!(second.effective_permission(), PermissionMode::Default);
        // A choice made in the app is remembered...
        second.permission = "Workspace Write".into();
        second.save_prefs();
        let third = launch(false).await;
        assert_eq!(
            third.runtime.registry.permission_mode(),
            PermissionMode::AcceptEdits
        );
        // ...but never overrides an explicit "ask every time".
        let pinned = launch(true).await;
        assert_eq!(pinned.effective_permission(), PermissionMode::Default);
        assert_eq!(
            pinned.runtime.registry.permission_mode(),
            PermissionMode::Default
        );
    }

    #[tokio::test]
    async fn drafts_are_scoped_by_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (app(dir.path(), "one").await, app(dir.path(), "two").await);
        assert_ne!(one.draft_key("same"), two.draft_key("same"));
    }

    #[tokio::test]
    async fn prompt_returns_to_the_composer_when_the_turn_cannot_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        let a = session(&app, "A");
        app.open_session(&a);
        app.runtime.sessions.delete_session(&a).unwrap();
        app.chat_input = "keep me".into();
        app.send_chat(&egui::Context::default());
        assert!(!app.chat_busy);
        assert_eq!(app.chat_input, "keep me");
    }

    #[tokio::test]
    async fn model_preset_bucket_switches_opencode_and_local_providers() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut config = crate::config::Config {
            data_dir: Some(dir.path().join("data")),
            workspace_root: Some(ws.clone()),
            config_path: Some(dir.path().join("config.json")),
            ..Default::default()
        };
        config.freefall.enabled = false;
        config.freefall.auto_discover = false;
        config.agents.program = "true".into();
        config.agents.use_opencode_flags = false;
        config.harness = crate::tools::harness::HarnessConfig {
            base_url: crate::model_presets::OLLAMA_BASE_URL.into(),
            model: "gemma4:e4b".into(),
            opencode_api_key: Some("oc-test-key".into()),
            auto_discover_local: false,
            ..Default::default()
        };
        let runtime = AppRuntime::build(config, Some(&ws)).await.unwrap();
        let mut app = IdeApp::new(runtime, tokio::runtime::Handle::current());

        app.set_chat_model("deepseek-v4.1-flash-fast".into());
        let cfg = app.runtime.harness.config();
        assert_eq!(cfg.model, "deepseek-v4.1-flash-fast");
        assert_eq!(cfg.base_url, crate::model_presets::OPENCODE_GO_BASE_URL);
        assert_eq!(cfg.api_key.as_deref(), Some("oc-test-key"));
        assert_eq!(cfg.context_window_tokens, Some(1_000_000));
        assert_eq!(cfg.vision_capable, Some(true));
        assert_eq!(app.chat_provider, "OpenCode Go");
        assert_eq!(
            app.models,
            crate::model_presets::models_for_provider(
                crate::model_presets::PresetProvider::OpenCodeGo
            )
        );
        assert!(app.models.contains(&"gpt-6-luna".to_string()));
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("config.json")).unwrap())
                .unwrap();
        assert_eq!(saved["harness"]["model"], "deepseek-v4.1-flash-fast");

        app.set_chat_model("gemma4:e4b".into());
        let cfg = app.runtime.harness.config();
        assert_eq!(cfg.model, "gemma4:e4b");
        assert_eq!(cfg.base_url, crate::model_presets::OLLAMA_BASE_URL);
        assert_eq!(cfg.api_key, None);
        assert_eq!(cfg.context_window_tokens, Some(4096));
        app.runtime.shutdown();
    }

    fn write_ui_skill(ws: &std::path::Path, name: &str, description: &str, body: &str) {
        let dir = ws.join(".harness/skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n"),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn slash_commands_work_from_the_desktop_chat_composer() {
        use crate::permission::PermissionMode;
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        write_ui_skill(
            &app.runtime.workspace_root,
            "demo-skill",
            "A demo skill",
            "Follow the demo steps.",
        );
        let ctx = egui::Context::default();

        // /help is handled locally instead of being sent to the model.
        app.chat_input = "/help".into();
        app.send_chat(&ctx);
        assert_eq!(app.chat_input, "");
        assert!(!app.chat_busy);
        assert!(
            app.session_id.is_empty(),
            "local commands create no model turn"
        );
        let help = &app.chat_entries.last().unwrap().text;
        assert!(app.chat_entries.last().unwrap().kind == ChatKind::Info);
        assert!(help.contains("/skills"), "{help}");
        assert!(help.contains("/model"), "{help}");
        assert!(help.contains("demo-skill"), "{help}");
        assert!(
            help.contains("/delegate") == app.runtime.plugins.commands().contains_key("delegate")
        );

        // Unknown slash commands show an error/suggestion and never hit the model.
        app.chat_input = "/modell".into();
        app.send_chat(&ctx);
        assert!(!app.chat_busy);
        let last = app.chat_entries.last().unwrap();
        assert_eq!(last.kind, ChatKind::Error);
        assert!(last.text.contains("Unknown command"), "{}", last.text);
        assert!(last.text.contains("/model"), "{}", last.text);

        // Local state commands update the shared policy and preferences.
        app.chat_input = "/permissions readOnly".into();
        app.send_chat(&ctx);
        assert_eq!(app.effective_permission(), PermissionMode::ReadOnly);
        assert!(app.chat_entries.last().unwrap().text.contains("Read Only"));

        app.chat_input = "/plan-mode on".into();
        app.send_chat(&ctx);
        assert_eq!(app.mode, "Plan mode");
        assert_eq!(app.effective_permission(), PermissionMode::Plan);

        app.chat_input = "/plan-mode off".into();
        app.send_chat(&ctx);
        assert_eq!(app.mode, "Standard mode");

        app.chat_input = "/theme dark".into();
        app.send_chat(&ctx);
        assert_eq!(app.theme_mode, ThemeMode::Dark);

        app.chat_input = "/model test-model".into();
        app.send_chat(&ctx);
        assert!(!app.chat_busy);
        assert_eq!(app.chat_model, "test-model");

        app.chat_input = "/skills".into();
        app.send_chat(&ctx);
        assert!(app
            .chat_entries
            .last()
            .unwrap()
            .text
            .contains("/demo-skill"));

        // /clear resets the conversation and must not park `/clear` as a draft.
        app.chat_input = "/clear".into();
        app.send_chat(&ctx);
        assert_eq!(app.chat_input, "");
        assert!(app.chat_entries.is_empty());
        assert!(app.drafts.is_empty());
        app.runtime.shutdown();
    }

    #[tokio::test]
    async fn slash_sessions_resume_and_stop_work_without_stale_ui_cache() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        let record = app
            .runtime
            .sessions
            .create_session(&app.runtime.workspace_root, Some("Resume target"))
            .unwrap();
        let ctx = egui::Context::default();

        // /sessions reads the session store directly, so it works even before
        // the async sidebar refresh has populated sessions_list.
        app.sessions_list.clear();
        app.chat_input = "/sessions".into();
        app.send_chat(&ctx);
        let text = &app.chat_entries.last().unwrap().text;
        assert!(text.contains(&record.id), "{text}");
        assert!(text.contains("Resume target"), "{text}");

        app.chat_input = format!("/resume {}", record.id);
        app.send_chat(&ctx);
        assert_eq!(app.session_id, record.id);

        // /stop is dispatched even while a turn is marked busy.
        app.chat_busy = true;
        app.chat_cancel.store(false, Ordering::SeqCst);
        app.chat_input = "/stop".into();
        app.send_chat(&ctx);
        assert!(app.chat_cancel.load(Ordering::SeqCst));
        assert_eq!(app.chat_input, "");
        app.chat_busy = false;
        app.runtime.shutdown();
    }

    #[tokio::test]
    async fn slash_compact_runs_with_instructions_and_reports_in_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        let record = app
            .runtime
            .sessions
            .create_session(&app.runtime.workspace_root, Some("compact-test"))
            .unwrap();
        app.session_id = record.id.clone();
        {
            let mut guard = app.chat.lock().await;
            guard.system_prompt = "System prompt for compact test.".into();
            for i in 0..8u64 {
                let m = json!({
                    "role": if i % 2 == 0 { "user" } else { "assistant" },
                    "content": format!("Decision {i}: keep the API stable and preserve user data. {}", "detail ".repeat(30))
                });
                guard.context.sync_message(m.clone(), i, "seed");
                guard.messages.push(m);
            }
        }
        app.chat_entries
            .push(ChatEntry::new(ChatKind::User, "seed conversation"));
        let ctx = egui::Context::default();
        app.chat_input = "/compact focus on decisions and constraints".into();
        app.send_chat(&ctx);
        assert!(app.chat_busy, "compaction should start asynchronously");
        assert_eq!(app.chat_input, "");
        let deadline = Instant::now() + Duration::from_secs(15);
        while app.chat_busy && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
            app.drain_events();
        }
        assert!(!app.chat_busy, "compaction timed out");
        let last = app.chat_entries.last().expect("compaction result entry");
        assert_eq!(last.kind, ChatKind::Info);
        assert!(last.text.contains("Compacted context:"), "{}", last.text);
        assert!(
            app.chat_entries
                .iter()
                .all(|e| e.text != "Compacting context..."),
            "progress entry should be replaced by the result"
        );
        let guard = app.chat.lock().await;
        let compaction = guard.context.compactions.last().expect("compaction record");
        assert!(
            compaction
                .summary
                .contains("focus on decisions and constraints"),
            "instructions should be reflected in the summary: {}",
            compaction.summary
        );
        drop(guard);
        app.runtime.shutdown();
    }

    #[tokio::test]
    async fn slash_command_enter_executes_in_rendered_composer() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        app.sidebar_open = false;
        let ctx = egui::Context::default();
        theme::setup_fonts(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 700.0));
        let t = Theme::new(false);
        let frame = |ctx: &egui::Context, app: &mut IdeApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                focused: true,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    chat::chat_page(app, ui, ctx, &t);
                });
            });
        };
        let pos = Pos2::new(200.0, 350.0);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(pos)]);
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(&ctx, &mut app, vec![egui::Event::Text("/help".into())]);
        assert_eq!(app.chat_input, "/help");
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(
            app.chat_input, "",
            "Enter should execute /help and clear composer"
        );
        assert!(!app.chat_busy);
        let last = app.chat_entries.last().expect("help output entry");
        assert_eq!(last.kind, ChatKind::Info);
        assert!(last.text.contains("/skills"), "{}", last.text);
        // Render the resulting conversation view and make sure the command
        // output is actually painted (not just stored in chat_entries).
        let input = egui::RawInput {
            screen_rect: Some(screen),
            focused: true,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                chat::chat_page(&mut app, ui, ctx, &t);
            });
        });
        fn collect_text(shape: &egui::epaint::Shape, out: &mut String) {
            match shape {
                egui::epaint::Shape::Text(text) => {
                    out.push_str(&text.galley.text());
                    out.push('\n');
                }
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect_text(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut painted = String::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut painted);
        }
        assert!(
            painted.contains("Slash commands") || painted.contains("/skills"),
            "command output was not painted: {painted}"
        );
        app.runtime.shutdown();
    }

    #[tokio::test]
    async fn slash_palette_enter_runs_selected_command_for_partial_input() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        app.sidebar_open = false;
        let ctx = egui::Context::default();
        theme::setup_fonts(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 700.0));
        let t = Theme::new(false);
        let frame = |ctx: &egui::Context, app: &mut IdeApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                focused: true,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    chat::chat_page(app, ui, ctx, &t);
                });
            });
        };
        let pos = Pos2::new(200.0, 350.0);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(pos)]);
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        // Partial command: the palette highlights /help; Enter must run it
        // instead of inserting a newline or sending `/he` to the model.
        frame(&ctx, &mut app, vec![egui::Event::Text("/he".into())]);
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(app.chat_input, "");
        assert!(!app.chat_busy);
        let last = app.chat_entries.last().expect("help output entry");
        assert_eq!(last.kind, ChatKind::Info);
        assert!(last.text.contains("/skills"), "{}", last.text);
        app.runtime.shutdown();
    }

    #[tokio::test]
    async fn slash_palette_click_executes_command_in_rendered_composer() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        app.sidebar_open = false;
        let ctx = egui::Context::default();
        theme::setup_fonts(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 700.0));
        let t = Theme::new(false);
        let frame = |ctx: &egui::Context, app: &mut IdeApp, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                focused: true,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    chat::chat_page(app, ui, ctx, &t);
                });
            });
        };
        let input_pos = Pos2::new(200.0, 350.0);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(input_pos)]);
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos: input_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos: input_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(&ctx, &mut app, vec![egui::Event::Text("/help".into())]);
        // Render one frame with the palette visible, then click its first row.
        frame(&ctx, &mut app, vec![]);
        let click = Pos2::new(200.0, 284.0);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(click)]);
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos: click,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos: click,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(app.chat_input, "", "clicking /help should execute it");
        assert!(!app.chat_busy);
        let last = app.chat_entries.last().expect("help output entry");
        assert_eq!(last.kind, ChatKind::Info);
        assert!(last.text.contains("/skills"), "{}", last.text);
        app.runtime.shutdown();
    }

    #[tokio::test]
    async fn slash_palette_lists_commands_skills_and_plugin_commands() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), "ws").await;
        write_ui_skill(
            &app.runtime.workspace_root,
            "demo-skill",
            "A demo skill",
            "Follow the demo steps.",
        );
        let plugins = app.runtime.plugins.clone();
        let registry = app.runtime.registry.clone();
        let skills = app.runtime.skills.clone();
        plugins
            .install_catalog_entry("subagent-pack", true)
            .unwrap();
        plugins.apply(&registry, &skills);

        let all = super::slash_commands::palette(&app, "/");
        assert!(all.iter().any(|e| e.label == "/help"));
        assert!(all.iter().any(|e| e.label == "/skill"));
        assert!(all.iter().any(|e| e.label == "/demo-skill"));
        assert!(all.iter().any(|e| e.label == "/delegate"));
        assert!(all.iter().any(|e| e.category == "Plugin"));

        let filtered = super::slash_commands::palette(&app, "/dem");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].token, "demo-skill");
        assert_eq!(filtered[0].insert, "/demo-skill ");

        let submenu = super::slash_commands::palette(&app, "/skill ");
        let demo = submenu
            .iter()
            .find(|e| e.token == "demo-skill")
            .expect("skill name palette");
        assert_eq!(demo.insert, "/skill demo-skill ");
        assert_eq!(demo.execute.as_deref(), Some("/skill demo-skill"));
        assert!(super::slash_commands::palette(&app, "/skill demo-skill ").is_empty());

        let plugin_submenu = super::slash_commands::palette(&app, "/deleg");
        let deleg = plugin_submenu
            .iter()
            .find(|e| e.label == "/delegate")
            .expect("plugin command palette");
        assert_eq!(deleg.fill_only, true);
        app.runtime.shutdown();
    }

    #[tokio::test]
    async fn slash_skill_and_plugin_commands_expand_before_sending_to_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "ws").await;
        write_ui_skill(
            &app.runtime.workspace_root,
            "demo-skill",
            "A demo skill",
            "Follow the demo steps.",
        );
        let plugins = app.runtime.plugins.clone();
        let registry = app.runtime.registry.clone();
        let skills = app.runtime.skills.clone();
        plugins
            .install_catalog_entry("subagent-pack", true)
            .unwrap();
        plugins.apply(&registry, &skills);
        let ctx = egui::Context::default();

        let skill_out = super::slash_commands::handle_slash(&mut app, &ctx, "/demo-skill do it");
        let (display, prompt) = match skill_out {
            super::slash_commands::SlashOutcome::Send { display, prompt } => (display, prompt),
            other => panic!("expected skill send, got {other:?}"),
        };
        assert_eq!(display, "/demo-skill do it");
        let prepared = app.chat.lock().await.prepare_user_input(&prompt);
        assert!(
            prepared.contains("<skill_content name=\"demo-skill\">"),
            "{prepared}"
        );
        assert!(prepared.contains("Follow the demo steps."), "{prepared}");
        assert!(prepared.contains("/demo-skill do it"), "{prepared}");

        let slash_skill =
            super::slash_commands::handle_slash(&mut app, &ctx, "/skill demo-skill please");
        let prompt = match slash_skill {
            super::slash_commands::SlashOutcome::Send { display, prompt } => {
                assert_eq!(display, "/skill demo-skill please");
                prompt
            }
            other => panic!("expected /skill send, got {other:?}"),
        };
        assert_eq!(prompt, "/demo-skill please");
        let prepared = app.chat.lock().await.prepare_user_input(&prompt);
        assert!(
            prepared.contains("<skill_content name=\"demo-skill\">"),
            "{prepared}"
        );

        let plugin_out = super::slash_commands::handle_slash(&mut app, &ctx, "/delegate fix it");
        let prompt = match plugin_out {
            super::slash_commands::SlashOutcome::Send { display, prompt } => {
                assert_eq!(display, "/delegate fix it");
                prompt
            }
            other => panic!("expected plugin command send, got {other:?}"),
        };
        let prepared = app.chat.lock().await.prepare_user_input(&prompt);
        assert!(prepared.contains("Use the agent_fork tool"), "{prepared}");
        assert!(prepared.contains("fix it"), "{prepared}");
        app.runtime.shutdown();
    }
}
