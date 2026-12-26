//! # Ann Harness
//!
//! A vendor-neutral local AI agent harness, universal OpenAI-compatible model
//! gateway and MCP server that combines:
//! - a JSON-RPC 2.0 / MCP server (stdio + streamable HTTP) and client
//! - workspace-sandboxed filesystem and shell tools
//! - web fetch and web search tools
//! - universal model gateway (chat + tool-calling agent loop)
//! - optional desktop-control connectors, including Freefall MCP
//! - agent orchestration through configurable forked subagents (default `harness run`)
//! - built-in recoverable context compaction
//! - persistent scheduled tasks and structured plans
//! - an optional egui desktop UI (`--features ui`)

pub mod agent_orchestration;
pub mod agent_presets;
pub mod approval;
pub mod chat;
pub mod checkpoints;
pub mod cli;
pub mod commands;
pub mod config;
pub mod connectors;
pub mod context;
pub mod cowork;
pub mod custom_tools;
pub mod design;
pub mod hooks;
pub mod image_validation;
pub mod install;
pub mod mcp;
pub mod metrics;
pub mod model_presets;
pub mod permission;
pub mod plugins;
pub mod projects;
pub mod repl;
pub mod resources;
pub mod rrule;
pub mod scheduled_tasks;
pub mod sessions;
pub mod sidebar_apps;
pub mod skills;
pub mod task_state;
pub mod tools;
#[cfg(feature = "ui")]
pub mod ui_layer;
pub mod work;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::{Context, Result};
use tokio::task::JoinHandle;

use crate::agent_orchestration::AgentManager;
use crate::commands::{Hotkey, PlanCommand};
use crate::config::Config;
use crate::mcp::server::{McpServer, ServerInfo};
use crate::plugins::PluginManager;
use crate::resources::McpResourceHub;
use crate::scheduled_tasks::Scheduler;
use crate::sessions::SessionStore;
use crate::skills::SkillRegistry;
use crate::task_state::{GoalStore, TaskState, TeamTaskBoard};
use crate::tools::freefall::{FreefallShared, FreefallStatus};
use crate::tools::fs::Workspace;
use crate::tools::harness::ModelGateway;
use crate::tools::ToolRegistry;

/// Fully wired application state shared by the CLI, MCP transports and UI.
pub struct AppRuntime {
    pub config: Config,
    pub workspace_root: PathBuf,
    pub data_dir: PathBuf,
    pub registry: Arc<ToolRegistry>,
    pub hooks: Arc<crate::hooks::HookManager>,
    pub workspace: Arc<Workspace>,
    pub harness: Arc<ModelGateway>,
    pub agents: Arc<AgentManager>,
    pub scheduler: Arc<Scheduler>,
    pub skills: Arc<SkillRegistry>,
    pub plugins: Arc<PluginManager>,
    pub sessions: Arc<SessionStore>,
    pub task_state: Arc<TaskState>,
    pub agent_presets: Arc<crate::agent_presets::AgentPresetStore>,
    pub custom_tools: Arc<crate::custom_tools::CustomToolStore>,
    pub connectors: Arc<crate::connectors::ConnectorManager>,
    pub projects: Arc<crate::projects::ProjectStore>,
    pub work_items: Arc<crate::work::WorkStore>,
    pub designs: Arc<crate::design::DesignStore>,
    pub sidebar_apps: Arc<crate::sidebar_apps::SidebarAppStore>,
    pub cowork: Arc<crate::cowork::CoworkStore>,
    pub goals: Arc<GoalStore>,
    pub team_tasks: Arc<TeamTaskBoard>,
    pub resources: Arc<McpResourceHub>,
    freefall_shared: Arc<StdMutex<FreefallShared>>,
    pub plans: Arc<PlanCommand>,
    pub server: McpServer,
    pub hotkey: Hotkey,
    scheduler_task: StdMutex<Option<JoinHandle<()>>>,
    freefall_task: StdMutex<Option<JoinHandle<()>>>,
}

impl AppRuntime {
    /// Build the registry, integrations and MCP server from configuration.
    pub async fn build(config: Config, workspace_override: Option<&Path>) -> Result<Self> {
        let mut config = config;
        let workspace_root = config.resolve_workspace(workspace_override)?;
        let data_dir = config.resolve_data_dir();
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating data dir {}", data_dir.display()))?;
        for notice in &config.project_config_report {
            eprintln!("note: {notice}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&data_dir, std::fs::Permissions::from_mode(0o700));
            if let Ok(entries) = std::fs::read_dir(&data_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        let _ =
                            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                    } else if path.is_dir() {
                        let _ =
                            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
                    }
                }
            }
        }

        let workspace = Arc::new(Workspace::new(&workspace_root)?);
        let registry = Arc::new(ToolRegistry::with_state(data_dir.join("tools.json")));
        let initial_mode = match config.permission_mode.as_deref() {
            Some(raw) => crate::permission::PermissionMode::parse(raw)?,
            None => crate::permission::PermissionMode::Default,
        };
        registry.set_permission_mode(initial_mode);
        registry.set_audit_path(data_dir.join("audit.jsonl"));
        let hooks = crate::hooks::HookManager::open(&workspace_root, &data_dir)?;
        registry.set_hook_manager(hooks.clone());

        // Core workspace tools.
        tools::fs::register(&registry, workspace.clone());
        tools::web_tools::register(&registry, config.web.clone())?;
        if config.shell_enabled {
            tools::shell::register(&registry, workspace.clone());
        }

        // Universal model gateway (chat + agent loop). Resolve the provider up front so
        // banners/doctor show the active model; a missing provider is not fatal.
        let harness = tools::harness::register(&registry, config.harness.clone())?;
        if let Err(err) = harness.ensure_ready().await {
            tracing::debug!(error = %err, "LLM provider not resolved yet");
        }
        config.harness = harness.config();

        // Extended filesystem and execution tools.
        tools::fs_extended::register(&registry, workspace.clone(), data_dir.clone());
        tools::exec_tools::register(&registry, workspace.clone());

        // Session task state, goals, team task board and persistent sessions.
        let task_state = TaskState::new(workspace.clone(), data_dir.clone());
        task_state.set_plan_mode(initial_mode == crate::permission::PermissionMode::Plan);
        task_state::register_tools(&registry, task_state.clone());
        let goals = GoalStore::open(data_dir.join("goals.json"))?;
        task_state::register_goal_tools(&registry, goals.clone());
        let team_tasks = TeamTaskBoard::open(data_dir.join("team_tasks.json"))?;
        task_state::register_team_tools(&registry, team_tasks.clone());
        let sessions = SessionStore::open(&data_dir, &workspace_root)?;
        sessions::register_tools(&registry, sessions.clone());

        // Projects, Work items, Design Studio and Co-work runs.
        let projects = crate::projects::ProjectStore::open(&data_dir)?;
        crate::projects::register_tools(&registry, projects.clone());
        let work_items = crate::work::WorkStore::open(&data_dir)?;
        crate::work::register_tools(&registry, work_items.clone());
        let designs = crate::design::DesignStore::open(&workspace_root, &data_dir)?;
        crate::design::register_tools(&registry, designs.clone());
        let sidebar_apps = crate::sidebar_apps::SidebarAppStore::open(&workspace_root, &data_dir)?;
        crate::sidebar_apps::register_tools(&registry, sidebar_apps.clone());
        let cowork = crate::cowork::CoworkStore::open(&data_dir)?;
        crate::cowork::register_tools(&registry, cowork.clone());

        // Skills and local plugins (plugin tools/skills are applied before
        // registering the skill loader so runtime skills are visible).
        let skills = SkillRegistry::with_state(
            &workspace_root,
            config.skills.clone(),
            data_dir.join("skills.json"),
        );
        let plugins = PluginManager::load(&workspace_root, &data_dir, &config.plugins)?;
        plugins.apply(&registry, &skills);
        skills::register_tools(&registry, skills.clone());
        plugins::register_tools(&registry, skills.clone(), plugins.clone());
        // One-shot `deepseek_agent` sessions get the same catalog/plugin prompts.
        harness.set_integrations(skills.clone(), plugins.clone());

        // Subagent orchestration and named agent presets.
        let agents = AgentManager::new(config.agents.clone(), &workspace_root);
        agent_orchestration::register_tools(&registry, agents.clone());
        let agent_presets = crate::agent_presets::AgentPresetStore::open(&data_dir)?;
        crate::agent_presets::register_tools(&registry, agent_presets.clone());

        // Misc orchestration tools: run_code, workflow, ralph, worktrees, lsp, documents,
        // subagent control aliases.
        tools::misc::register(
            &registry,
            workspace.clone(),
            data_dir.clone(),
            harness.clone(),
            agents.clone(),
            skills.clone(),
        );

        // Downstream MCP resources (Freefall and any other proxied server).
        let resources = McpResourceHub::new();
        resources::register_tools(&registry, resources.clone());

        // Freefall desktop control over its MCP server (stdio or HTTP).
        // Connect in the background so an unresponsive server never blocks
        // startup (tools, config, sessions and stats open immediately).
        let freefall_shared = tools::freefall::new_shared(&config.freefall);
        tools::freefall::register_status_tool(&registry, freefall_shared.clone());
        let freefall_task = if config.freefall.enabled {
            let registry_bg = registry.clone();
            let resources_bg = resources.clone();
            let cfg_bg = config.freefall.clone();
            let shared_bg = freefall_shared.clone();
            Some(tokio::spawn(async move {
                let registry_weak = Arc::downgrade(&registry_bg);
                let resources_weak = Arc::downgrade(&resources_bg);
                let mut backoff = std::time::Duration::from_millis(500);
                loop {
                    let Some(registry_now) = registry_weak.upgrade() else {
                        break;
                    };
                    let resources_now = resources_weak.upgrade();
                    let (status, _) = tools::freefall::register_with_hub_shared(
                        &registry_now,
                        cfg_bg.clone(),
                        resources_now,
                        Some(shared_bg.clone()),
                    )
                    .await;
                    drop(registry_now);
                    if status.connected {
                        backoff = std::time::Duration::from_millis(500);
                        loop {
                            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                            let Some(registry_now) = registry_weak.upgrade() else {
                                return;
                            };
                            let client = {
                                let guard = shared_bg.lock().unwrap_or_else(|e| e.into_inner());
                                guard.client.clone()
                            };
                            if let Some(client) = client {
                                let _ = client.probe_alive().await;
                            }
                            let dead = {
                                let guard = shared_bg.lock().unwrap_or_else(|e| e.into_inner());
                                !guard.status.connected
                                    || guard.client.as_ref().map(|c| c.is_closed()).unwrap_or(true)
                            };
                            if !dead {
                                continue;
                            }
                            // Remove dead proxied tools and mark disconnected.
                            let tools = {
                                let mut guard = shared_bg.lock().unwrap_or_else(|e| e.into_inner());
                                for name in guard.tools.drain(..) {
                                    registry_now.unregister(&name);
                                }
                                guard.status.connected = false;
                                guard.status.tool_count = 0;
                                guard.status.error =
                                    Some("Freefall server exited; reconnecting...".into());
                                guard.client = None;
                                Vec::<String>::new()
                            };
                            let _ = tools;
                            drop(registry_now);
                            break;
                        }
                    } else {
                        backoff = (backoff * 2).min(std::time::Duration::from_secs(30));
                        tokio::time::sleep(backoff).await;
                        continue;
                    }
                    tokio::time::sleep(backoff).await;
                }
            }))
        } else {
            None
        };

        // User-defined custom tools (plug-and-play shell tools).
        let custom_tools = crate::custom_tools::CustomToolStore::open(&workspace_root, &data_dir)?;
        crate::custom_tools::register_tools(&registry, custom_tools.clone());
        custom_tools.apply(&registry)?;

        // User-managed MCP connectors (Connectors tab / `mcp_connector` tool).
        let connectors = crate::connectors::ConnectorManager::open(&workspace_root, &data_dir)?;
        connectors.connect_all(&registry, &resources).await;
        crate::connectors::register_tools(&registry, connectors.clone(), resources.clone());

        // IDE commands: open_code_plan + plan tools.
        let plans = Arc::new(PlanCommand::new(workspace.clone()));
        let hotkey = Hotkey::parse(&config.hotkeys.open_code_plan)?;
        tools::plan::register(&registry, plans.clone(), hotkey.display());

        // Persistent scheduled tasks.
        let scheduler = Scheduler::open(
            data_dir.join("schedules.json"),
            registry.clone(),
            agents.clone(),
        )?;
        scheduler.set_sessions(sessions.clone(), workspace_root.clone());
        scheduled_tasks::register_tools(&registry, &scheduler);

        let server =
            McpServer::new(registry.clone(), ServerInfo::default()).with_gateway(harness.clone());

        Ok(Self {
            config,
            workspace_root,
            data_dir,
            registry,
            hooks,
            workspace,
            harness,
            agents,
            scheduler,
            skills,
            plugins,
            sessions,
            task_state,
            agent_presets,
            custom_tools,
            connectors,
            projects,
            work_items,
            designs,
            sidebar_apps,
            cowork,
            goals,
            team_tasks,
            resources,
            freefall_shared,
            plans,
            server,
            hotkey,
            scheduler_task: StdMutex::new(None),
            freefall_task: StdMutex::new(freefall_task),
        })
    }

    /// Start the scheduler loop (idempotent).
    pub fn start_scheduler(&self) {
        let mut slot = self
            .scheduler_task
            .lock()
            .expect("scheduler task lock poisoned");
        if slot.is_none() {
            *slot = self.scheduler.start();
        }
    }

    /// Snapshot of the live Freefall connection status. If the child process
    /// exited, dead proxied tools are unregistered immediately.
    pub fn freefall_status(&self) -> FreefallStatus {
        let mut guard = self
            .freefall_shared
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let status = guard.live_status();
        if guard.status.connected && !status.connected {
            for name in guard.tools.drain(..) {
                self.registry.unregister(&name);
            }
            guard.client = None;
            guard.status.connected = false;
            guard.status.tool_count = 0;
            guard.status.error = status.error.clone();
            guard.status.session_socket_present = status.session_socket_present;
        }
        status
    }

    /// Replace the cached Freefall status (used after a background reconnect).
    pub fn set_freefall_status(&self, status: FreefallStatus) {
        let mut guard = self
            .freefall_shared
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.status = status;
    }

    /// Retry connecting to Freefall and register any newly available tools.
    pub async fn reconnect_freefall(&self) -> FreefallStatus {
        let (status, _) = tools::freefall::register_with_hub_shared(
            &self.registry,
            self.config.freefall.clone(),
            Some(self.resources.clone()),
            Some(self.freefall_shared.clone()),
        )
        .await;
        status
    }

    /// Stop background loops and forked agents, including their child processes.
    pub fn shutdown(&self) {
        self.agents.kill_all();
        if let Some(handle) = self
            .scheduler_task
            .lock()
            .expect("scheduler task lock poisoned")
            .take()
        {
            handle.abort();
        }
        if let Some(handle) = self
            .freefall_task
            .lock()
            .expect("freefall task lock poisoned")
            .take()
        {
            handle.abort();
        }
    }

    /// Build a minimal runtime with Freefall disabled (handy for tests and tools-only commands).
    pub async fn build_offline(config: Config, workspace: &Path) -> Result<Self> {
        let mut config = config;
        config.freefall.enabled = false;
        Self::build(config, Some(workspace)).await
    }
}
