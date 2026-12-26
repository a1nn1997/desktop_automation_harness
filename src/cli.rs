//! Command-line interface for the `harness` app (also used by the `mcp-ide` alias binary).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};

use crate::commands::Hotkey;
use crate::config::Config;
use crate::install::{self, InstallOptions};
use crate::tools::freefall::session_socket_path;
use crate::AppRuntime;

#[derive(Parser, Debug)]
#[command(
    name = "harness",
    version,
    about = "Ann Harness — vendor-neutral local AI agent harness, model gateway and MCP server",
    long_about = "Ann Harness is a local AI agent harness with a universal OpenAI-compatible model gateway and MCP server. \
                  Run `harness` with no command to open the interactive shell, `harness install` to add it to your \
                  Linux application launcher, or `harness serve-stdio` to expose its tools to MCP clients."
)]
struct Cli {
    /// Path to a JSON config file
    #[arg(long, global = true, env = "HARNESS_CONFIG")]
    config: Option<PathBuf>,
    /// Workspace root directory (defaults to config or current directory)
    #[arg(long, global = true, env = "HARNESS_WORKSPACE")]
    workspace: Option<PathBuf>,

    /// Print a single response and exit
    #[arg(short = 'p', long = "prompt", value_name = "PROMPT")]
    prompt: Option<String>,
    /// Model to use for this invocation
    #[arg(short = 'm', long = "model", global = true, value_name = "MODEL")]
    model: Option<String>,
    /// Use a named model preset (Ollama, hosted provider presets or a custom endpoint) for this run
    #[arg(
        long,
        visible_alias = "model-preset",
        global = true,
        value_name = "NAME"
    )]
    local_model: Option<String>,
    /// Continue the most recent session in this workspace
    #[arg(short = 'c', long = "continue", global = true)]
    continue_session: bool,
    /// Resume a session ID (or prefix); creates it if missing
    #[arg(short = 's', long = "session", global = true, value_name = "ID")]
    session: Option<String>,
    /// Resume a session by ID
    #[arg(short = 'r', long = "resume", global = true, value_name = "ID")]
    resume: Option<String>,
    /// Use a specific session ID, creating it if missing
    #[arg(long = "session-id", global = true, value_name = "ID")]
    session_id: Option<String>,
    /// Non-interactive output format: default (text), json or stream-json
    #[arg(
        long = "format",
        visible_alias = "output-format",
        global = true,
        default_value = "default",
        value_name = "FORMAT"
    )]
    format: String,
    /// Auto-approve workspace edits
    #[arg(
        long = "auto",
        visible_alias = "dangerously-skip-permissions",
        global = true
    )]
    auto: bool,
    /// Permission mode: default, acceptEdits, plan, readOnly or bypassPermissions
    #[arg(long = "permission-mode", global = true, value_name = "MODE")]
    permission_mode: Option<String>,
    /// Agent mode for this run: build (default) or plan
    #[arg(long = "agent", global = true, value_name = "AGENT")]
    agent: Option<String>,
    /// Fork the resumed session into a new session before running
    #[arg(long, global = true, visible_alias = "fork-session")]
    fork: bool,
    /// Attach a context file to the prompt (repeatable, `-f file`)
    #[arg(short = 'f', long = "file", global = true, value_name = "FILE")]
    files: Vec<PathBuf>,
    /// Title for a newly created session
    #[arg(long, global = true, value_name = "TITLE")]
    title: Option<String>,
    /// Show model thinking/reasoning output in the CLI
    #[arg(long, global = true)]
    thinking: bool,
    /// Add a directory to the workspace file-access roots (repeatable)
    #[arg(long = "add-dir", global = true, value_name = "DIR")]
    add_dirs: Vec<PathBuf>,
    /// Limit the number of agent steps per turn
    #[arg(long = "max-turns", global = true, value_name = "N")]
    max_turns: Option<usize>,
    /// Replace the base system prompt for this invocation
    #[arg(long = "system-prompt", global = true, value_name = "TEXT")]
    system_prompt: Option<String>,
    /// Append text to the base system prompt for this invocation
    #[arg(long = "append-system-prompt", global = true, value_name = "TEXT")]
    append_system_prompt: Option<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

/// Arguments accepted by the standalone `harness-ui` desktop binary.
#[derive(Parser, Debug)]
#[command(
    name = "harness-ui",
    version,
    about = "Ann Harness desktop app — local agent workspace, chat and co-work"
)]
struct UiCli {
    /// Path to a JSON config file
    #[arg(long, env = "HARNESS_CONFIG")]
    config: Option<PathBuf>,
    /// Workspace root directory (defaults to config or current directory)
    #[arg(long, env = "HARNESS_WORKSPACE")]
    workspace: Option<PathBuf>,
    /// Restricted startup permission mode: default, acceptEdits, plan, readOnly or bypassPermissions
    #[arg(long = "permission-mode", value_name = "MODE")]
    permission_mode: Option<String>,
    /// Startup agent mode: build or plan
    #[arg(long = "agent", value_name = "AGENT")]
    agent: Option<String>,
    /// Auto-approve workspace edits (acceptEdits)
    #[arg(long = "auto")]
    auto: bool,
}

#[derive(Subcommand, Debug)]
enum SessionCommand {
    /// List persisted sessions, newest first
    List {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
        /// Maximum number of sessions to list
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
    },
    /// Delete a persisted session by ID
    Delete { id: String },
    /// Export a session as JSON
    Export {
        id: String,
        /// Write to a file instead of stdout
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Import a session from a JSON export
    Import { file: PathBuf },
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Interactive CLI shell (default when no command is given)
    #[command(alias = "shell")]
    Repl,
    /// Run a single prompt non-interactively
    Run {
        /// Message text; all positional words are joined with spaces
        #[arg(value_name = "MESSAGE")]
        message: Vec<String>,
        /// Prompt text (alternative to the positional message)
        #[arg(short = 'p', long = "prompt", value_name = "PROMPT")]
        prompt: Option<String>,
    },
    /// List models available from the active provider
    Models {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Show usage statistics across persisted sessions
    Stats {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Manage persisted sessions
    #[command(subcommand)]
    Session(SessionCommand),
    /// Install the `harness` binary, `.desktop` launcher and icon for the current user (~/.local)
    Install {
        /// Always launch the interactive CLI in a terminal (even if the GUI is built in)
        #[arg(long)]
        terminal: bool,
        /// Destination directory for the `harness` executable (default ~/.local/bin)
        #[arg(long)]
        bin_dir: Option<PathBuf>,
        /// Destination directory for harness.desktop (default ~/.local/share/applications)
        #[arg(long)]
        desktop_dir: Option<PathBuf>,
        /// Destination directory for the icon (default ~/.local/share/icons/hicolor/scalable/apps)
        #[arg(long)]
        icon_dir: Option<PathBuf>,
    },
    /// Remove the installed binary, desktop launcher and icon
    Uninstall {
        #[arg(long)]
        bin_dir: Option<PathBuf>,
        #[arg(long)]
        desktop_dir: Option<PathBuf>,
        #[arg(long)]
        icon_dir: Option<PathBuf>,
    },
    /// Serve MCP over stdio for any MCP client
    ServeStdio,
    /// Serve MCP over streamable HTTP (POST /mcp, GET /health)
    ServeHttp {
        /// Listen address, e.g. 127.0.0.1:8788 (defaults to config http_addr)
        #[arg(long)]
        addr: Option<String>,
    },
    /// List registered tools
    Tools {
        #[arg(long)]
        json: bool,
    },
    /// Call one tool directly with JSON arguments
    Call {
        tool: String,
        /// JSON object with tool arguments
        #[arg(long, default_value = "{}")]
        args: String,
        /// Read arguments from a file ("-" for stdin)
        #[arg(long, conflicts_with = "args")]
        args_file: Option<PathBuf>,
        /// Print the raw JSON result instead of joined text
        #[arg(long)]
        raw: bool,
    },
    /// Execute the open_code_plan command (create/open a structured code plan)
    OpenCodePlan {
        /// Topic / goal of the plan
        topic: Vec<String>,
        /// Context to seed the plan with
        #[arg(long)]
        context: Option<String>,
        /// Also print the plan markdown
        #[arg(long)]
        print: bool,
        /// Print JSON result
        #[arg(long)]
        json: bool,
    },
    /// Show configured hotkeys
    Hotkeys {
        #[arg(long)]
        json: bool,
    },
    /// Check environment, binaries, keys and integrations
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Print the effective configuration (secrets redacted)
    Config,
    /// Launch the desktop app (requires building with --features ui)
    Ui,
}

pub(crate) fn init_tracing(default_filter: &str) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default_filter));
    // Logs always go to stderr: stdout is reserved for MCP stdio / command output.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}

pub(crate) fn which(program: &str) -> Option<PathBuf> {
    let p = Path::new(program);
    if p.components().count() > 1 || p.is_absolute() {
        return if is_executable(p) {
            Some(p.to_path_buf())
        } else {
            None
        };
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(program);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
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

/// Structured status report used by `harness doctor` and the REPL `/doctor` command.
pub(crate) fn doctor_value(runtime: &AppRuntime) -> Value {
    let cfg = &runtime.config;
    let agent_bin = which(&cfg.agents.program);
    let freefall_bin = which(&cfg.freefall.command);
    let socket = session_socket_path(cfg.freefall.port);
    let freefall = runtime.freefall_status();
    let search_provider = match cfg.web.provider.as_deref() {
        Some(p) => p.to_string(),
        None if std::env::var("BRAVE_API_KEY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false) =>
        {
            "brave".into()
        }
        None if std::env::var("TAVILY_API_KEY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false) =>
        {
            "tavily".into()
        }
        None => "duckduckgo".into(),
    };
    json!({
        "name": "harness",
        "version": env!("CARGO_PKG_VERSION"),
        "workspace_root": runtime.workspace_root,
        "data_dir": runtime.data_dir,
        "tools": runtime.registry.len(),
        "shell_enabled": cfg.shell_enabled,
        "gateway": {
            "api_key_set": runtime.harness.api_key().is_some(),
            "base_url": runtime.harness.config().base_url,
            "model": runtime.harness.config().model,
            "provider": runtime.harness.provider_label(),
            "local": runtime.harness.is_local(),
        },
        "agents": {
            "program": cfg.agents.program,
            "resolved": agent_bin,
            "mode": if cfg.agents.use_opencode_flags { "opencode" } else { "plain" },
        },
        "freefall": {
            "status": freefall,
            "binary": freefall_bin,
            "session_socket": socket,
            "session_socket_present": socket.exists(),
        },
        "web_search_provider": search_provider,
        "hotkeys": { "open_code_plan": runtime.hotkey.display() },
        "ui_feature": cfg!(feature = "ui"),
        "scheduler": {
            "store": runtime.scheduler.store_path(),
            "tasks": runtime.scheduler.list().len(),
        },
        "skills": {
            "count": runtime.skills.summaries().len(),
            "names": runtime.skills.summaries().into_iter().map(|s| s.name).collect::<Vec<_>>(),
        },
        "plugins": {
            "count": runtime.plugins.list().len(),
            "active": runtime.plugins.list().iter().filter(|p| p["active"].as_bool().unwrap_or(false)).count(),
        },
        "sessions": {
            "dir": runtime.sessions.sessions_dir(),
            "current": runtime.sessions.current_session(),
        },
    })
}

fn print_doctor(runtime: &AppRuntime, report: &Value) {
    let cfg = &runtime.config;
    let check = |ok: bool| if ok { "ok" } else { "missing" };
    println!(
        "harness {} doctor",
        report["version"].as_str().unwrap_or("?")
    );
    println!(
        "  workspace         {} ({} tools)",
        report["workspace_root"].as_str().unwrap_or("?"),
        runtime.registry.len()
    );
    println!(
        "  model             {} ({})",
        report["gateway"]["model"].as_str().unwrap_or("?"),
        report["gateway"]["provider"].as_str().unwrap_or("?")
    );
    println!(
        "  gateway api key   {}   endpoint: {}",
        check(report["gateway"]["api_key_set"].as_bool().unwrap_or(false)),
        report["gateway"]["base_url"].as_str().unwrap_or("?")
    );
    println!(
        "  agent program     {} ({})",
        cfg.agents.program,
        report["agents"]["resolved"].as_str().unwrap_or("not found")
    );
    let freefall = runtime.freefall_status();
    println!(
        "  freefall          {} (binary: {}, session socket: {})",
        if freefall.connected {
            format!(
                "connected, {} tools via {}",
                freefall.tool_count, freefall.transport
            )
        } else {
            "not connected".to_string()
        },
        check(report["freefall"]["binary"].is_string()),
        if report["freefall"]["session_socket_present"]
            .as_bool()
            .unwrap_or(false)
        {
            "present"
        } else {
            "absent"
        }
    );
    if let Some(err) = &freefall.error {
        println!("                    last error: {err}");
    }
    println!(
        "  web search        {}",
        report["web_search_provider"].as_str().unwrap_or("?")
    );
    println!("  open_code_plan    hotkey {}", runtime.hotkey.display());
    println!(
        "  shell tool        {}",
        if cfg.shell_enabled {
            "enabled"
        } else {
            "disabled"
        }
    );
    println!(
        "  desktop UI        {}",
        if cfg!(feature = "ui") {
            "built in"
        } else {
            "not built (cargo build --features ui)"
        }
    );
    println!(
        "  scheduler         {} task(s) in {}",
        runtime.scheduler.list().len(),
        runtime.scheduler.store_path().display()
    );
    println!(
        "  skills            {} discovered ({})",
        runtime.skills.summaries().len(),
        runtime
            .skills
            .summaries()
            .into_iter()
            .map(|s| s.name)
            .collect::<Vec<_>>()
            .join(", ")
    );
    let plugins = runtime.plugins.list();
    println!(
        "  plugins           {} discovered, {} active",
        plugins.len(),
        plugins
            .iter()
            .filter(|p| p["active"].as_bool().unwrap_or(false))
            .count()
    );
}

/// Maximum piped stdin accepted in one-shot prompt/run modes (4 MiB).
const MAX_PIPED_STDIN_BYTES: usize = 4 * 1024 * 1024;

/// With an explicit prompt, how long an open pipe may stay silent before the
/// prompt runs without piped input. `HARNESS_STDIN_TIMEOUT_MS` overrides it.
const STDIN_FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a pipe that already delivered data may stall before giving up.
const STDIN_STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Read non-terminal stdin as bounded UTF-8 text for one-shot prompt/run modes.
/// Never called for MCP framing, REPL commands or `call --args-file -`.
///
/// Without an explicit prompt stdin is the prompt, so this waits for it. With
/// one, piped input is optional: launchers often leave an unused pipe open.
fn read_piped_stdin(has_prompt: bool) -> Result<Option<String>> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        return Ok(None);
    }
    let limits = has_prompt.then(|| {
        let first = std::env::var("HARNESS_STDIN_TIMEOUT_MS")
            .ok()
            .and_then(|ms| ms.trim().parse().ok())
            .map_or(STDIN_FIRST_BYTE_TIMEOUT, Duration::from_millis);
        (first, STDIN_STALL_TIMEOUT.max(first))
    });
    let Some(buf) = read_bounded(std::io::stdin(), MAX_PIPED_STDIN_BYTES, limits)? else {
        eprintln!(
            "note: no piped input arrived, continuing with the prompt only \
             (redirect stdin from /dev/null to skip the wait, or raise HARNESS_STDIN_TIMEOUT_MS)"
        );
        return Ok(None);
    };
    let text = String::from_utf8(buf).context("piped stdin is not valid UTF-8 text")?;
    Ok(Some(text))
}

/// Read `input` to its end, up to `max` bytes. `limits` bounds the wait for the
/// first bytes and for each later chunk. Returns `None` when nothing arrived in
/// time; input that stops part-way is an error, never silently cut.
fn read_bounded(
    mut input: impl std::io::Read + Send + 'static,
    max: usize,
    limits: Option<(Duration, Duration)>,
) -> Result<Option<Vec<u8>>> {
    use std::sync::mpsc::RecvTimeoutError;
    // A blocking read cannot be interrupted, so it runs on its own thread. The
    // bounded channel keeps an endless producer from filling memory.
    let (tx, rx) = std::sync::mpsc::sync_channel::<std::io::Result<Vec<u8>>>(4);
    std::thread::spawn(move || {
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let sent = match input.read(&mut chunk) {
                Ok(0) => return,
                Ok(n) => tx.send(Ok(chunk[..n].to_vec())),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            if sent.is_err() {
                return;
            }
        }
    });
    let mut buf = Vec::new();
    loop {
        let received = match limits {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some((first, stall)) => rx.recv_timeout(if buf.is_empty() { first } else { stall }),
        };
        match received {
            Ok(chunk) => buf.extend(chunk.context("reading piped stdin")?),
            Err(RecvTimeoutError::Disconnected) => return Ok(Some(buf)),
            Err(RecvTimeoutError::Timeout) if buf.is_empty() => return Ok(None),
            Err(RecvTimeoutError::Timeout) => bail!(
                "piped stdin stopped after {} bytes without closing; nothing was sent",
                buf.len()
            ),
        }
        if buf.len() > max {
            bail!("piped stdin exceeds the maximum size of {max} bytes");
        }
    }
}

/// Combine an explicit prompt with piped stdin exactly once, preserving both
/// contents in distinct roles. Empty stdin behaves as no piped input.
fn compose_prompt_with_stdin(prompt: Option<&str>, piped: Option<&str>) -> Result<String> {
    let explicit = prompt.filter(|p| !p.trim().is_empty());
    let piped = piped.filter(|s| !s.is_empty());
    match (explicit, piped) {
        (Some(p), Some(s)) => Ok(format!("{p}\n\n<stdin>\n{s}\n</stdin>")),
        (Some(p), None) => Ok(p.to_string()),
        (None, Some(s)) => Ok(s.to_string()),
        (None, None) => bail!("a prompt or piped stdin is required"),
    }
}

fn exit_if_nonzero(code: i32) {
    if code != 0 {
        use std::io::Write as _;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        std::process::exit(code);
    }
}

async fn run(cli: Cli) -> Result<()> {
    let mut config = Config::load(cli.config.as_deref())?;
    if let Some(name) = &cli.local_model {
        let preset = crate::model_presets::resolve_model_preset(name)?;
        crate::model_presets::apply_model_preset(&mut config.harness, preset)?;
    }
    // Validate all explicit policy/format/agent inputs once, before any
    // provider or tool is invoked or any subcommand reads files/stdin.
    let effective_mode = crate::permission::resolve_effective_permission(
        config.permission_mode.as_deref(),
        cli.permission_mode.as_deref(),
        cli.auto,
        cli.agent.as_deref(),
    )?;
    config.permission_explicit = config.permission_mode.is_some()
        || cli.permission_mode.is_some()
        || cli.auto
        || cli.agent.is_some();
    // Keep the resolved mode runtime-only unless the user actually chose it;
    // saving the config must not turn an implicit default into an explicit choice.
    config.permission_mode = config
        .permission_explicit
        .then(|| effective_mode.as_str().to_string());
    crate::repl::resolve_format(&cli.format)?;
    if let Some(0) = cli.max_turns {
        anyhow::bail!("--max-turns must be at least 1");
    }
    let repl_options = crate::repl::ReplOptions {
        model: cli.model.clone(),
        session: cli.session.clone().or_else(|| cli.session_id.clone()),
        continue_session: cli.continue_session,
        resume: cli.resume.clone(),
        fork: cli.fork,
        agent: cli.agent.clone(),
        auto: false,
        permission_mode: Some(effective_mode.as_str().to_string()),
        add_dirs: cli.add_dirs.clone(),
        title: cli.title.clone(),
        thinking: cli.thinking,
        files: cli.files.clone(),
        max_turns: cli.max_turns,
        system_prompt: cli.system_prompt.clone(),
        append_system_prompt: cli.append_system_prompt.clone(),
    };
    let command = cli.command.unwrap_or(Commands::Repl);

    // Claude Code / OpenCode top-level prompt form: `harness -p "message"`.
    if let Some(prompt) = cli.prompt.clone() {
        if matches!(command, Commands::Repl) {
            init_tracing("warn");
            let piped = read_piped_stdin(!prompt.trim().is_empty())?;
            let text = compose_prompt_with_stdin(Some(&prompt), piped.as_deref())?;
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            let code = crate::repl::run_prompt(runtime, &text, repl_options, &cli.format).await?;
            exit_if_nonzero(code);
            return Ok(());
        }
    }

    match command {
        Commands::Repl => {
            init_tracing("warn");
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            runtime.start_scheduler();
            crate::repl::run_with_options(runtime, repl_options).await
        }
        Commands::Run { message, prompt } => {
            init_tracing("warn");
            let mut explicit = message.join(" ");
            if let Some(p) = prompt {
                if explicit.trim().is_empty() {
                    explicit = p;
                } else if !p.trim().is_empty() {
                    explicit = format!("{p} {explicit}");
                }
            }
            let has_explicit = !explicit.trim().is_empty();
            let piped = read_piped_stdin(has_explicit)?;
            if !has_explicit && piped.as_deref().map(|s| s.is_empty()).unwrap_or(true) {
                anyhow::bail!("`harness run` requires a message (positional or -p/--prompt)");
            }
            let text = compose_prompt_with_stdin(
                if has_explicit {
                    Some(explicit.as_str())
                } else {
                    None
                },
                piped.as_deref(),
            )?;
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            let code = crate::repl::run_prompt(runtime, &text, repl_options, &cli.format).await?;
            exit_if_nonzero(code);
            Ok(())
        }
        Commands::Models { json } => {
            init_tracing("warn");
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            let harness = runtime.harness.clone();
            if let Some(model) = &cli.model {
                let candidate = model
                    .rsplit_once('/')
                    .map(|(_, m)| m)
                    .filter(|m| !m.is_empty())
                    .unwrap_or(model);
                harness.set_model(candidate);
            }
            let listed = harness.list_models().await;
            let output = match &listed {
                Ok(models) => {
                    if json {
                        json!({
                            "provider": harness.provider_label(),
                            "model": harness.config().model,
                            "base_url": harness.config().base_url,
                            "models": models,
                        })
                    } else {
                        if models.is_empty() {
                            println!(
                                "No models reported by {} ({}).",
                                harness.provider_label(),
                                harness.config().base_url
                            );
                        } else {
                            let current = harness.config().model;
                            for m in models {
                                if m == &current {
                                    println!("* {m}");
                                } else {
                                    println!("  {m}");
                                }
                            }
                        }
                        Value::Null
                    }
                }
                Err(e) => {
                    if json {
                        json!({"provider": harness.provider_label(), "error": format!("{e:#}")})
                    } else {
                        println!("available models unavailable: {e:#}");
                        Value::Null
                    }
                }
            };
            runtime.shutdown();
            if json && !output.is_null() {
                println!("{}", serde_json::to_string_pretty(&output)?);
            }
            if listed.is_err() {
                std::process::exit(1);
            }
            Ok(())
        }
        Commands::Stats { json } => {
            init_tracing("warn");
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            let rows = runtime.sessions.list_sessions(None, false, 10_000, 0);
            let session_count = rows.len();
            let message_count: u64 = rows
                .iter()
                .map(|r| r["message_count"].as_u64().unwrap_or(0))
                .sum();
            let event_count: u64 = rows
                .iter()
                .map(|r| r["event_count"].as_u64().unwrap_or(0))
                .sum();
            let workspaces = runtime.sessions.list_workspaces(10_000, 0);
            let report = json!({
                "sessions": session_count,
                "messages": message_count,
                "events": event_count,
                "workspaces": workspaces.len(),
                "tools": runtime.registry.len(),
                "skills": runtime.skills.summaries().len(),
                "plugins": runtime.plugins.list().len(),
                "plans": runtime.plans.list().len(),
                "scheduled_tasks": runtime.scheduler.list().len(),
                "agent_runs": runtime.agents.list().len(),
                "data_dir": runtime.data_dir,
            });
            runtime.shutdown();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("Ann Harness usage statistics");
                println!("  sessions        : {}", report["sessions"]);
                println!("  messages        : {}", report["messages"]);
                println!("  events          : {}", report["events"]);
                println!("  workspaces      : {}", report["workspaces"]);
                println!("  tools           : {}", report["tools"]);
                println!(
                    "  skills/plugins  : {} / {}",
                    report["skills"], report["plugins"]
                );
                println!("  plans           : {}", report["plans"]);
                println!("  scheduled tasks : {}", report["scheduled_tasks"]);
                println!("  agent runs      : {}", report["agent_runs"]);
                println!("  data dir        : {}", runtime.data_dir.display());
            }
            Ok(())
        }
        Commands::Session(action) => {
            init_tracing("warn");
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            let result: Result<()> = match action {
                SessionCommand::List { json, limit } => {
                    let rows = runtime.sessions.list_sessions(None, false, limit, 0);
                    if json {
                        println!("{}", serde_json::to_string_pretty(&rows)?);
                    } else if rows.is_empty() {
                        println!("No persisted sessions yet.");
                    } else {
                        for row in &rows {
                            println!(
                                "{}  {}  ({} messages)  {}",
                                row["id"].as_str().unwrap_or("?"),
                                row["updated_at"].as_str().unwrap_or(""),
                                row["message_count"].as_u64().unwrap_or(0),
                                crate::tools::truncate_chars(
                                    row["title"].as_str().unwrap_or("(untitled)"),
                                    70
                                )
                            );
                        }
                    }
                    Ok(())
                }
                SessionCommand::Delete { id } => {
                    let record = runtime.sessions.delete_session(&id)?;
                    println!("Deleted session {}", record.id);
                    Ok(())
                }
                SessionCommand::Export { id, output } => {
                    let record = runtime.sessions.get(&id)?;
                    let text = serde_json::to_string_pretty(&record)?;
                    match output {
                        Some(path) => {
                            std::fs::write(&path, &text)
                                .with_context(|| format!("writing {}", path.display()))?;
                            println!("Exported session {} to {}", record.id, path.display());
                        }
                        None => println!("{text}"),
                    }
                    Ok(())
                }
                SessionCommand::Import { file } => {
                    let text = std::fs::read_to_string(&file)
                        .with_context(|| format!("reading {}", file.display()))?;
                    let mut value: Value = serde_json::from_str(&text)
                        .with_context(|| format!("parsing session JSON from {}", file.display()))?;
                    // Accept both a raw SessionRecord and an `/export --json` wrapper.
                    if value.get("id").is_none() {
                        if let Some(record) = value.get("record").cloned() {
                            if record.is_object() {
                                value = record;
                            }
                        }
                    }
                    let record: crate::sessions::SessionRecord = serde_json::from_value(value)
                        .with_context(|| format!("invalid session record in {}", file.display()))?;
                    let imported = runtime.sessions.import_session(record)?;
                    println!(
                        "Imported session {} ({} messages).",
                        imported.id,
                        imported.messages.len()
                    );
                    Ok(())
                }
            };
            runtime.shutdown();
            result
        }
        Commands::Install {
            terminal,
            bin_dir,
            desktop_dir,
            icon_dir,
        } => {
            let opts = InstallOptions {
                terminal,
                bin_dir,
                desktop_dir,
                icon_dir,
            };
            let report = install::install(&opts)?;
            println!("Installed Ann Harness for the current user:");
            println!(
                "  binary       {} ({})",
                report.binary.display(),
                if report.binary_copied {
                    "copied"
                } else {
                    "already in place"
                }
            );
            if let Some(ui_bin) = &report.ui_binary {
                println!(
                    "  desktop app  {} ({})",
                    ui_bin.display(),
                    if report.ui_binary_copied {
                        "copied"
                    } else {
                        "already in place"
                    }
                );
            }
            println!(
                "  launcher     {}  (launch mode: {})",
                report.desktop_file.display(),
                report.launch_mode
            );
            println!("  exec         {}", report.desktop_exec);
            println!("  icon         {}", report.icon.display());
            let bin_dir = report.binary.parent().unwrap_or(Path::new(""));
            let on_path = std::env::var_os("PATH")
                .map(|p| std::env::split_paths(&p).any(|d| d == bin_dir))
                .unwrap_or(false);
            if on_path {
                if report.launch_mode == "ui" {
                    println!("\nRun `harness-ui` (or `harness ui`) for the desktop window, `harness` for the CLI, or start \"Ann Harness\" from your application launcher.");
                } else {
                    println!("\nRun `harness` in a terminal, or start \"Ann Harness\" from your application launcher.");
                }
            } else {
                println!(
                    "\nNote: {} is not on your PATH. Add it to run `harness` in a terminal:\n  export PATH=\"{}:$PATH\"\nOr start \"Ann Harness\" from your application launcher.",
                    bin_dir.display(),
                    bin_dir.display()
                );
            }
            if report.launch_mode == "terminal" {
                println!("The launcher opens the interactive CLI in a terminal (omit --terminal in a UI build for a GUI window).");
            }
            Ok(())
        }
        Commands::Uninstall {
            bin_dir,
            desktop_dir,
            icon_dir,
        } => {
            let opts = InstallOptions {
                terminal: false,
                bin_dir,
                desktop_dir,
                icon_dir,
            };
            let report = install::uninstall(&opts)?;
            println!("Uninstalled Ann Harness:");
            for p in &report.removed {
                println!("  removed {}", p.display());
            }
            for p in &report.missing {
                println!("  not present {}", p.display());
            }
            Ok(())
        }
        Commands::ServeStdio => {
            init_tracing("warn");
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            runtime.start_scheduler();
            tracing::info!(
                workspace = %runtime.workspace_root.display(),
                tools = runtime.registry.len(),
                "harness stdio MCP server starting"
            );
            let res = crate::mcp::serve_stdio(runtime.server.clone()).await;
            runtime.shutdown();
            res
        }
        Commands::ServeHttp { addr } => {
            init_tracing("info");
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            runtime.start_scheduler();
            let addr = addr.unwrap_or_else(|| runtime.config.http_addr.clone());
            let res = crate::mcp::http::serve(
                runtime.server.clone(),
                &addr,
                runtime.config.http_token.clone(),
            )
            .await;
            runtime.shutdown();
            res
        }
        Commands::Tools { json } => {
            init_tracing("warn");
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            runtime.shutdown();
            let descriptors = runtime.registry.descriptors();
            if json {
                println!("{}", serde_json::to_string_pretty(&descriptors)?);
            } else {
                println!(
                    "{} tools registered (workspace: {})",
                    descriptors.len(),
                    runtime.workspace_root.display()
                );
                for d in &descriptors {
                    let first = d.description.lines().next().unwrap_or("");
                    println!("  {:<22} {}", d.name, first);
                }
            }
            Ok(())
        }
        Commands::Call {
            tool,
            args,
            args_file,
            raw,
        } => {
            init_tracing("warn");
            let args_text = match args_file {
                Some(path) if path == Path::new("-") => {
                    use std::io::Read;
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s)?;
                    s
                }
                Some(path) => std::fs::read_to_string(&path)
                    .with_context(|| format!("reading {}", path.display()))?,
                None => args,
            };
            let parsed: Value =
                serde_json::from_str(&args_text).context("--args must be valid JSON")?;
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            let result = runtime.registry.call(&tool, parsed).await?;
            runtime.shutdown();
            if raw {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("{}", result.joined_text());
            }
            if result.is_error {
                std::process::exit(2);
            }
            Ok(())
        }
        Commands::OpenCodePlan {
            topic,
            context,
            print,
            json,
        } => {
            init_tracing("warn");
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            let joined = topic.join(" ");
            let topic_opt = if joined.trim().is_empty() {
                None
            } else {
                Some(joined.as_str())
            };
            let plan = runtime
                .plans
                .open_code_plan(topic_opt, context.as_deref())?;
            runtime.shutdown();
            if json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else {
                println!("Opened code plan: {}", plan.title);
                println!(
                    "  file:   {}",
                    runtime.workspace_root.join(&plan.path).display()
                );
                println!("  hotkey: {}", runtime.hotkey.display());
                if print {
                    println!("\n{}", plan.content);
                }
            }
            Ok(())
        }
        Commands::Hotkeys { json } => {
            let hk = Hotkey::parse(&config.hotkeys.open_code_plan)?;
            if json {
                println!("{}", json!({"open_code_plan": hk.display()}));
            } else {
                println!(
                    "{:<18} {}",
                    hk.display(),
                    "open_code_plan  (create/open a structured code plan)"
                );
            }
            Ok(())
        }
        Commands::Doctor { json } => {
            init_tracing("warn");
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            let report = doctor_value(&runtime);
            runtime.shutdown();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_doctor(&runtime, &report);
            }
            Ok(())
        }
        Commands::Config => {
            let runtime = AppRuntime::build(config, cli.workspace.as_deref()).await?;
            runtime.shutdown();
            println!(
                "{}",
                serde_json::to_string_pretty(&runtime.config.redacted_json())?
            );
            Ok(())
        }
        Commands::Ui => launch_ui(config, cli.workspace.as_deref()).await,
    }
}

#[cfg(feature = "ui")]
async fn launch_ui(config: Config, workspace: Option<&Path>) -> Result<()> {
    init_tracing("info");
    let runtime = AppRuntime::build(config, workspace).await?;
    runtime.start_scheduler();
    let handle = tokio::runtime::Handle::current();
    // The egui/winit event loop must be created on the main thread, so run the
    // UI directly here (never inside spawn_blocking) while the multi-threaded
    // Tokio runtime's worker threads keep servicing UI-spawned tasks.
    crate::ui_layer::run(runtime, handle)
}

#[cfg(not(feature = "ui"))]
async fn launch_ui(_config: Config, _workspace: Option<&Path>) -> Result<()> {
    anyhow::bail!(
        "this binary was built without the desktop UI. Rebuild with the default features (`cargo build`, \
         needs X11/Wayland/OpenGL dev packages on Linux), or use the interactive CLI: `harness`."
    )
}

fn legacy_path_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn apply_legacy_cli_env(cli: &mut Cli) {
    if cli.config.is_none() {
        cli.config = legacy_path_env("MCP_IDE_CONFIG");
    }
    if cli.workspace.is_none() {
        cli.workspace = legacy_path_env("MCP_IDE_WORKSPACE");
    }
}

fn apply_legacy_ui_env(cli: &mut UiCli) {
    if cli.config.is_none() {
        cli.config = legacy_path_env("MCP_IDE_CONFIG");
    }
    if cli.workspace.is_none() {
        cli.workspace = legacy_path_env("MCP_IDE_WORKSPACE");
    }
}

/// Synchronous entry point for the `harness-ui` desktop binary, which opens
/// the GUI window directly (no subcommand needed).
pub fn ui_main_entry() {
    let mut cli = match UiCli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            err.print().ok();
            std::process::exit(if err.use_stderr() { 2 } else { 0 });
        }
    };
    apply_legacy_ui_env(&mut cli);
    let mut config = match Config::load(cli.config.as_deref()) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("error: {err:#}");
            std::process::exit(1);
        }
    };
    config.permission_explicit = config.permission_mode.is_some()
        || cli.permission_mode.is_some()
        || cli.auto
        || cli.agent.is_some();
    match crate::permission::resolve_effective_permission(
        config.permission_mode.as_deref(),
        cli.permission_mode.as_deref(),
        cli.auto,
        cli.agent.as_deref(),
    ) {
        Ok(mode) => {
            config.permission_mode = config
                .permission_explicit
                .then(|| mode.as_str().to_string())
        }
        Err(err) => {
            eprintln!("error: {err:#}");
            std::process::exit(2);
        }
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to start async runtime: {err}");
            std::process::exit(1);
        }
    };
    if let Err(err) = rt.block_on(launch_ui(config, cli.workspace.as_deref())) {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

/// Synchronous entry point shared by the `harness` and `mcp-ide` binaries.
pub fn main_entry() {
    let mut cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // clap prints help/version to stdout and errors to stderr with proper exit codes.
            err.print().ok();
            std::process::exit(if err.use_stderr() { 2 } else { 0 });
        }
    };
    apply_legacy_cli_env(&mut cli);
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to start async runtime: {err}");
            std::process::exit(1);
        }
    };
    if let Err(err) = rt.block_on(run(cli)) {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod stdin_tests {
    use super::*;
    use std::io::Read;

    /// Yields `data`, then stays open without ever reaching the end.
    struct OpenPipe(Vec<u8>);

    impl Read for OpenPipe {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() {
                std::thread::sleep(Duration::from_secs(3600));
            }
            let n = self.0.len().min(out.len());
            out[..n].copy_from_slice(&self.0[..n]);
            self.0.drain(..n);
            Ok(n)
        }
    }

    #[test]
    fn open_pipes_never_block_forever_and_partial_input_is_refused() {
        let wait = Duration::from_millis(50);
        let silent = read_bounded(OpenPipe(Vec::new()), 100, Some((wait, wait)));
        assert!(silent.unwrap().is_none());
        let stalled = read_bounded(OpenPipe(b"half".to_vec()), 100, Some((wait, wait)));
        assert!(stalled.unwrap_err().to_string().contains("after 4 bytes"));
        let endless = read_bounded(std::io::repeat(b'a'), 100, Some((wait, wait)));
        assert!(endless.unwrap_err().to_string().contains("maximum size"));
    }

    #[test]
    fn closed_input_is_read_completely() {
        let data = "x✓".repeat(60_000).into_bytes();
        for limits in [None, Some((Duration::from_secs(5), Duration::from_secs(5)))] {
            let input = std::io::Cursor::new(data.clone());
            let got = read_bounded(input, data.len(), limits).unwrap();
            assert_eq!(got.as_deref(), Some(data.as_slice()));
        }
        let empty = read_bounded(std::io::empty(), 10, None).unwrap();
        assert_eq!(empty, Some(Vec::new()));
    }
}
