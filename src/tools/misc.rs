//! DeepSeek Harness-compatible orchestration, runtime and document tools:
//! `run_code`, `workflow`, `ralph`, `cordis_inspect`, `lsp`,
//! `load_workspace_dependencies`, `document_convert` / `document_recalculate` /
//! `document_render`, `enter_worktree` / `exit_worktree` and the subagent
//! control aliases (`subagent`, `list_agents`, `wait_agent`, `send_message`,
//! `interrupt_agent`, `list_subagent_models`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::agent_orchestration::{AgentManager, AgentRequest, AgentRunInfo, AgentState};
use crate::mcp::protocol::{CallToolResult, Content};
use crate::skills::SkillRegistry;
use crate::tools::fs::Workspace;
use crate::tools::harness::DeepSeekHarness;
use crate::tools::{object_schema, opt_str, opt_u64, req_str, truncate_chars, ToolRegistry};

const MAX_BRIDGE_OUTPUT: usize = 200_000;

fn which(program: &str) -> Option<PathBuf> {
    crate::cli::which(program)
}

// ---------------------------------------------------------------------------
// Node program bridge (run_code / workflow)
// ---------------------------------------------------------------------------

struct BridgeOutcome {
    stdout: String,
    stderr: String,
    result: Option<Value>,
    exit_code: Option<i32>,
    success: bool,
}

fn bridge_prelude(tool_names: &[String], workflow: bool, meta: &Value) -> String {
    let names_json = serde_json::to_string(tool_names).unwrap_or_else(|_| "[]".into());
    let meta_json = serde_json::to_string(meta).unwrap_or_else(|_| "{}".into());
    let workflow_prelude = if workflow {
        r#"
const __phaseLog = [];
globalThis.args = __META__;
globalThis.meta = __META__;
globalThis.phase = (name) => { __phaseLog.push(String(name)); console.log(`[phase] ${name}`); return name; };
globalThis.log = (...parts) => { console.log(...parts); };
globalThis.parallel = async (items, fn) => Promise.all(Array.from(items).map((item, i) => fn(item, i)));
globalThis.pipeline = async (items, ...fns) => {
  let current = Array.from(items);
  for (const fn of fns) {
    current = await Promise.all(current.map((item, i) => fn(item, i)));
  }
  return current;
};
globalThis.agent = async (promptOrOptions, maybeOptions) => {
  let options;
  if (typeof promptOrOptions === 'string') {
    options = Object.assign({ prompt: promptOrOptions }, maybeOptions || {});
  } else {
    options = Object.assign({}, promptOrOptions || {}, maybeOptions || {});
  }
  if (!options.prompt || typeof options.prompt !== 'string') {
    throw new Error('agent() requires a non-empty prompt string');
  }
  const result = await __rpc('agent', options);
  return result;
};
globalThis.spawn_agent = globalThis.agent;
"#
        .replace("__META__", &meta_json)
    } else {
        String::new()
    };
    format!(
        r#"
import fs from 'node:fs';
import readline from 'node:readline';
const __rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
const __pending = new Map();
let __nextId = 1;
__rl.on('line', (line) => {{
  let msg;
  try {{ msg = JSON.parse(line); }} catch {{ return; }}
  if (msg && msg.type === 'rpc_result') {{
    const pending = __pending.get(msg.id);
    if (!pending) return;
    __pending.delete(msg.id);
    if (msg.error) pending.reject(new Error(msg.error)); else pending.resolve(msg.result);
  }}
}});
function __rpc(method, params) {{
  return new Promise((resolve, reject) => {{
    const id = __nextId++;
    __pending.set(id, {{ resolve, reject }});
    fs.writeSync(1, '__HARNESS_RPC__' + JSON.stringify({{ type: 'rpc', id, method, params }}) + '\n');
  }});
}}
const __availableTools = {names};
globalThis.availableTools = __availableTools;
async function __callTool(name, args) {{
  const result = await __rpc('tool', {{ name: String(name), args: args === undefined ? {{}} : args }});
  if (result && typeof result === 'object' && Object.prototype.hasOwnProperty.call(result, 'text')) {{
    if (result.is_error) {{
      const err = new Error(result.text || ('tool ' + name + ' failed'));
      err.toolResult = result;
      throw err;
    }}
    return result.text;
  }}
  return result;
}}
const __tools = new Proxy({{}}, {{
  get(target, prop) {{
    if (prop === 'then') return undefined;
    if (prop === 'call') return (name, args) => __callTool(name, args);
    if (prop === 'raw') return (name, args) => __rpc('tool', {{ name: String(name), args: args === undefined ? {{}} : args }});
    if (prop === 'names') return () => __availableTools.slice();
    return (args) => __callTool(String(prop), args);
  }}
}});
globalThis.tools = __tools;
globalThis.callTool = (name, args) => __callTool(name, args);
globalThis.inspect = (value) => {{
  let rendered;
  if (typeof value === 'string') rendered = value;
  else {{ try {{ rendered = JSON.stringify(value, null, 2); }} catch {{ rendered = String(value); }} }}
  console.log(rendered);
  return value;
}};
{workflow_prelude}
"#,
        names = names_json,
    )
}

fn wrap_program(prelude: &str, user_code: &str) -> String {
    format!(
        "{prelude}\n;(async () => {{\n{user_code}\n}})().then((value) => {{\n  try {{\n    if (value !== undefined) fs.writeSync(1, '__HARNESS_RESULT__' + JSON.stringify(value) + '\\n');\n  }} catch (err) {{ fs.writeSync(2, 'failed to serialize result: ' + String(err) + '\\n'); }}\n  try {{ __rl.close(); }} catch {{}}\n  process.exit(0);\n}}).catch((err) => {{\n  fs.writeSync(2, (err && err.stack) ? err.stack : String(err));\n  fs.writeSync(2, '\\n');\n  try {{ __rl.close(); }} catch {{}}\n  process.exit(1);\n}});\n"
    )
}

async fn run_script_with_bridge(
    script: String,
    data_dir: &Path,
    workspace_root: &Path,
    registry: Arc<ToolRegistry>,
    timeout: Duration,
) -> Result<BridgeOutcome> {
    let node = which("node").ok_or_else(|| {
        anyhow!("Node.js (`node`) is required for this tool but was not found on PATH")
    })?;
    let dir = data_dir.join("run-code");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let script_path = dir.join(format!(
        "program-{}.mts",
        &uuid::Uuid::new_v4().to_string()[..12]
    ));
    std::fs::write(&script_path, &script)
        .with_context(|| format!("writing {}", script_path.display()))?;

    let mut cmd = Command::new(&node);
    cmd.arg("--experimental-strip-types")
        .arg("--no-warnings")
        .arg(&script_path)
        .current_dir(workspace_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning {}", node.display()))?;
    let stdin = Arc::new(tokio::sync::Mutex::new(
        child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("node stdin unavailable"))?,
    ));
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("node stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("node stderr unavailable"))?;

    let out_buf = Arc::new(Mutex::new(String::new()));
    let err_buf = Arc::new(Mutex::new(String::new()));
    let result_slot: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));

    let out_handle = {
        let stdin = stdin.clone();
        let registry = registry.clone();
        let out_buf = out_buf.clone();
        let result_slot = result_slot.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let raw = line.trim_end_matches(['\n', '\r']);
                if let Some(rest) = raw.strip_prefix("__HARNESS_RPC__") {
                    let msg: Value = match serde_json::from_str(rest) {
                        Ok(v) => v,
                        Err(_) => continue,
                    };
                    let id = msg.get("id").cloned().unwrap_or(Value::Null);
                    let method = msg
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let params = msg.get("params").cloned().unwrap_or(json!({}));
                    let stdin = stdin.clone();
                    let registry = registry.clone();
                    tokio::spawn(async move {
                        let outcome: Result<Value> = async {
                            match method.as_str() {
                                "tool" => {
                                    let name = params
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .ok_or_else(|| anyhow!("tool bridge requires a string name"))?;
                                    if matches!(name, "run_code" | "workflow" | "ralph") {
                                        bail!("tool `{name}` cannot be called from inside a run_code/workflow script");
                                    }
                                    let args = params.get("args").cloned().unwrap_or_else(|| json!({}));
                                    let res = registry.call(name, args).await?;
                                    Ok(json!({
                                        "text": res.joined_text(),
                                        "is_error": res.is_error,
                                        "content": res.content,
                                    }))
                                }
                                "agent" => {
                                    let mut fork_args = params.clone();
                                    if let Some(obj) = fork_args.as_object_mut() {
                                        obj.insert("wait".into(), json!(true));
                                        obj.entry("timeout_secs").or_insert(json!(600));
                                    }
                                    let res = registry.call("agent_fork", fork_args).await?;
                                    if res.is_error {
                                        bail!("{}", res.joined_text());
                                    }
                                    let parsed: Value = serde_json::from_str(&res.joined_text()).unwrap_or_else(|_| json!({ "output": res.joined_text() }));
                                    Ok(parsed)
                                }
                                other => bail!("unknown workflow bridge method `{other}`"),
                            }
                        }
                        .await;
                        let response = match outcome {
                            Ok(value) => json!({ "type": "rpc_result", "id": id, "result": value }),
                            Err(err) => {
                                json!({ "type": "rpc_result", "id": id, "error": format!("{err:#}") })
                            }
                        };
                        let mut line = serde_json::to_string(&response).unwrap_or_default();
                        line.push('\n');
                        let mut guard = stdin.lock().await;
                        let _ = guard.write_all(line.as_bytes()).await;
                        let _ = guard.flush().await;
                    });
                    continue;
                }
                if let Some(rest) = raw.strip_prefix("__HARNESS_RESULT__") {
                    if let Ok(v) = serde_json::from_str::<Value>(rest) {
                        *result_slot.lock().expect("result slot poisoned") = Some(v);
                    }
                    continue;
                }
                let mut buf = out_buf.lock().expect("stdout buffer poisoned");
                if buf.len() < MAX_BRIDGE_OUTPUT {
                    buf.push_str(raw);
                    buf.push('\n');
                }
            }
        })
    };
    let err_handle = {
        let err_buf = err_buf.clone();
        tokio::spawn(async move {
            let mut reader = stderr;
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut buf = err_buf.lock().expect("stderr buffer poisoned");
                        if buf.len() < MAX_BRIDGE_OUTPUT {
                            buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
                        }
                    }
                }
            }
        })
    };

    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(res) => res.context("waiting for node process")?,
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = child.id() {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            let _ = child.kill().await;
            let _ = std::fs::remove_file(&script_path);
            bail!(
                "script timed out after {}s and was killed",
                timeout.as_secs()
            );
        }
    };
    let _ = tokio::time::timeout(Duration::from_millis(500), out_handle).await;
    let _ = tokio::time::timeout(Duration::from_millis(500), err_handle).await;
    let _ = std::fs::remove_file(&script_path);

    let stdout = out_buf.lock().map(|s| s.clone()).unwrap_or_default();
    let stderr = err_buf.lock().map(|s| s.clone()).unwrap_or_default();
    let result = result_slot.lock().expect("result slot poisoned").clone();
    Ok(BridgeOutcome {
        stdout,
        stderr,
        result,
        exit_code: status.code(),
        success: status.success(),
    })
}

// ---------------------------------------------------------------------------
// Subagent controller
// ---------------------------------------------------------------------------

pub struct SubagentController {
    manager: Arc<AgentManager>,
    names: Mutex<HashMap<String, String>>,
}

impl SubagentController {
    pub fn new(manager: Arc<AgentManager>) -> Arc<Self> {
        Arc::new(Self {
            manager,
            names: Mutex::new(HashMap::new()),
        })
    }

    fn register_name(&self, name: &str, id: &str) {
        self.names
            .lock()
            .expect("subagent names poisoned")
            .insert(name.to_string(), id.to_string());
    }

    fn name_for(&self, id: &str) -> Option<String> {
        self.names
            .lock()
            .expect("subagent names poisoned")
            .iter()
            .find(|(_, v)| v.as_str() == id)
            .map(|(k, _)| k.clone())
    }

    fn resolve(&self, agent: &str) -> Result<(String, String, AgentRunInfo)> {
        let id = {
            let names = self.names.lock().expect("subagent names poisoned");
            match names.get(agent) {
                Some(id) => id.clone(),
                None => agent.to_string(),
            }
        };
        match self.manager.status(&id) {
            Ok(info) => {
                let name = self.name_for(&info.id).unwrap_or_else(|| agent.to_string());
                Ok((name, info.id.clone(), info))
            }
            Err(_) => {
                // Also allow matching by the run's optional name.
                for info in self.manager.list() {
                    if info.name.as_deref() == Some(agent) {
                        let (name, id) = (agent.to_string(), info.id.clone());
                        self.register_name(&name, &id);
                        return Ok((name, id, info));
                    }
                }
                bail!("unknown agent `{agent}`; call list_agents first")
            }
        }
    }

    fn sanitize_name(&self, candidate: &str) -> String {
        let mut out = String::new();
        for ch in candidate.chars() {
            let c = ch.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() || c == '-' {
                out.push(c);
            } else if c.is_whitespace() || c == '_' || c == '/' {
                if !out.ends_with('-') && !out.is_empty() {
                    out.push('-');
                }
            }
            if out.len() >= 32 {
                break;
            }
        }
        let mut trimmed = out.trim_matches('-').to_string();
        if trimmed.is_empty()
            || !trimmed
                .chars()
                .next()
                .map(|c| c.is_ascii_alphabetic())
                .unwrap_or(false)
        {
            trimmed = format!("agent-{}", &uuid::Uuid::new_v4().to_string()[..6]);
        }
        // Ensure uniqueness among aliases.
        let names = self.names.lock().expect("subagent names poisoned");
        if names.contains_key(&trimmed) {
            let base: String = trimmed.chars().take(24).collect();
            return format!("{base}-{}", &uuid::Uuid::new_v4().to_string()[..4]);
        }
        trimmed
    }
}

// ---------------------------------------------------------------------------
// Worktree manager
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ActiveWorktree {
    name: String,
    branch: String,
    worktree_path: PathBuf,
    source_root: PathBuf,
}

pub struct WorktreeManager {
    workspace: Arc<Workspace>,
    data_dir: PathBuf,
    active: Mutex<Option<ActiveWorktree>>,
}

impl WorktreeManager {
    pub fn new(workspace: Arc<Workspace>, data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            workspace,
            data_dir,
            active: Mutex::new(None),
        })
    }

    fn git(cwd: &Path, args: &[&str]) -> Result<String> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .output()
            .context("running git (is git installed?)")?;
        if !out.status.success() {
            bail!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn validate_name(name: &str) -> Result<()> {
        let re = Regex::new(r"^[a-z0-9]+(?:-[a-z0-9]+)*$").expect("valid worktree name regex");
        if name.is_empty() || name.len() > 64 || !re.is_match(name) {
            bail!("worktree `name` must be a few lowercase words joined by hyphens (got `{name}`)");
        }
        Ok(())
    }

    pub fn enter(&self, name: Option<&str>, from: Option<&str>) -> Result<Value> {
        if self
            .active
            .lock()
            .expect("worktree state poisoned")
            .is_some()
        {
            bail!("already inside a session worktree; call exit_worktree first");
        }
        let current_root = self.workspace.root();
        let inside =
            Self::git(&current_root, &["rev-parse", "--is-inside-work-tree"]).unwrap_or_default();
        if inside.trim() != "true" {
            bail!("enter_worktree requires the session workspace to be inside a Git checkout");
        }
        let toplevel = PathBuf::from(Self::git(&current_root, &["rev-parse", "--show-toplevel"])?);
        let source_root = std::fs::canonicalize(&toplevel).unwrap_or(toplevel);
        let name = match name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => {
                Self::validate_name(n)?;
                n.to_string()
            }
            None => format!("worktree-{}", &uuid::Uuid::new_v4().to_string()[..6]),
        };
        if name == "head" || name == "main" || name == "master" {
            bail!("`{name}` is not a valid worktree branch name");
        }

        // Find an existing worktree with this branch name or directory name.
        let porcelain =
            Self::git(&source_root, &["worktree", "list", "--porcelain"]).unwrap_or_default();
        let mut existing_path: Option<PathBuf> = None;
        let mut cur_path: Option<PathBuf> = None;
        for line in porcelain.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                cur_path = Some(PathBuf::from(p));
            } else if let Some(b) = line.strip_prefix("branch ") {
                if b == format!("refs/heads/{name}") {
                    existing_path = cur_path.clone();
                }
            } else if line.trim().is_empty() {
                cur_path = None;
            }
        }
        let worktree_path: PathBuf;
        let branch: String;
        let mut created = false;
        if let Some(path) = existing_path {
            if !path.is_dir() {
                bail!(
                    "existing worktree `{name}` at {} is missing",
                    path.display()
                );
            }
            if from.is_some() {
                bail!("worktree `{name}` already exists; omit `from` to enter it as it is");
            }
            worktree_path = std::fs::canonicalize(&path).unwrap_or(path);
            branch = name.clone();
        } else {
            if from.is_some() {
                // Validate the starting point exists locally.
                let start = from.unwrap();
                let verified = Self::git(
                    &source_root,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("{start}^{{commit}}"),
                    ],
                );
                if verified.is_err() {
                    bail!("`from` revision `{start}` is not a local commit, branch, or tag");
                }
            }
            let worktrees_root = self.data_dir.join("worktrees");
            std::fs::create_dir_all(&worktrees_root)
                .with_context(|| format!("creating {}", worktrees_root.display()))?;
            // Avoid colliding with another repository's worktree of the same name.
            let repo_tag: String = {
                use std::collections::hash_map::DefaultHasher;
                use std::hash::{Hash, Hasher};
                let mut h = DefaultHasher::new();
                source_root.to_string_lossy().hash(&mut h);
                format!("{:08x}", (h.finish() & 0xffff_ffff) as u32)
            };
            let dir = worktrees_root.join(format!("{repo_tag}/{name}"));
            if dir.exists() {
                bail!("worktree directory {} already exists", dir.display());
            }
            if let Some(parent) = dir.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let dir_str = dir.to_string_lossy().to_string();
            let branch_exists = Self::git(
                &source_root,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{name}"),
                ],
            )
            .is_ok();
            let args: Vec<String> = if branch_exists {
                if from.is_some() {
                    bail!(
                        "branch `{name}` already exists; omit `from` to check it out as a worktree"
                    );
                }
                vec![
                    "worktree".into(),
                    "add".into(),
                    dir_str.clone(),
                    name.clone(),
                ]
            } else {
                let start = from.unwrap_or("HEAD");
                vec![
                    "worktree".into(),
                    "add".into(),
                    "-b".into(),
                    name.clone(),
                    dir_str.clone(),
                    start.to_string(),
                ]
            };
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            Self::git(&source_root, &refs)?;
            worktree_path = std::fs::canonicalize(&dir).unwrap_or(dir);
            branch = name.clone();
            created = true;
        }

        self.workspace.set_root(&worktree_path)?;
        *self.active.lock().expect("worktree state poisoned") = Some(ActiveWorktree {
            name: name.clone(),
            branch: branch.clone(),
            worktree_path: worktree_path.clone(),
            source_root: source_root.clone(),
        });
        Ok(json!({
            "entered": name,
            "worktree": worktree_path,
            "branch": branch,
            "from": from,
            "created": created,
            "source_checkout": source_root,
            "workspace": self.workspace.root(),
        }))
    }

    pub fn exit(&self) -> Result<Value> {
        let Some(active) = self.active.lock().expect("worktree state poisoned").take() else {
            bail!("not inside a session worktree");
        };
        self.workspace.set_root(&active.source_root)?;
        Ok(json!({
            "exited": active.name,
            "branch": active.branch,
            "worktree": active.worktree_path,
            "workspace": self.workspace.root(),
            "source_checkout": active.source_root,
            "note": "The worktree and its branch remain on disk.",
        }))
    }
}

// ---------------------------------------------------------------------------
// Document helpers
// ---------------------------------------------------------------------------

fn artifact_dir(data_dir: &Path) -> Result<PathBuf> {
    let dir = data_dir.join("artifacts");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

async fn run_command_output(
    program: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<std::process::Output> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd
        .spawn()
        .with_context(|| format!("spawning {}", program.display()))?;
    let pid = child.id();
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(res) => res.context("waiting for command"),
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = pid {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            bail!(
                "command {} timed out after {}s",
                program.display(),
                timeout.as_secs()
            );
        }
    }
}

async fn soffice_convert(
    input: &Path,
    format: &str,
    out_dir: &Path,
    timeout: Duration,
) -> Result<PathBuf> {
    let soffice = which("soffice")
        .or_else(|| which("libreoffice"))
        .ok_or_else(|| {
            anyhow!("LibreOffice (`soffice`) is not installed; document conversion is unavailable")
        })?;
    std::fs::create_dir_all(out_dir)?;
    let args = vec![
        "--headless".to_string(),
        "--norestore".to_string(),
        "--nolockcheck".to_string(),
        // Isolated user profile so concurrent invocations do not fight over the lock.
        format!(
            "-env:UserInstallation=file://{}",
            out_dir.join("profile").display()
        ),
        "--convert-to".to_string(),
        format.to_string(),
        "--outdir".to_string(),
        out_dir.to_string_lossy().to_string(),
        input.to_string_lossy().to_string(),
    ];
    let output = run_command_output(&soffice, &args, timeout).await?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        bail!(
            "LibreOffice conversion failed: {}",
            truncate_chars(stderr.trim(), 1000)
        );
    }
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "document".into());
    let candidate = out_dir.join(format!("{stem}.{format}"));
    if candidate.is_file() {
        return Ok(candidate);
    }
    // Some formats map to a different extension (e.g. txt from csv).
    if let Ok(rd) = std::fs::read_dir(out_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file()
                && p.file_stem()
                    .map(|s| s.to_string_lossy() == stem)
                    .unwrap_or(false)
            {
                return Ok(p);
            }
        }
    }
    bail!(
        "LibreOffice reported success but produced no .{format} file (stderr: {})",
        truncate_chars(stderr.trim(), 400)
    )
}

async fn render_pdf_poppler(
    pdf: &Path,
    out_dir: &Path,
    pages: Option<&[u64]>,
    dpi: u32,
) -> Result<Vec<(u32, PathBuf)>> {
    let pdftoppm = which("pdftoppm").ok_or_else(|| {
        anyhow!("`pdftoppm` (poppler-utils) is not installed; document rendering is unavailable")
    })?;
    std::fs::create_dir_all(out_dir)?;
    let mut rendered: Vec<(u32, PathBuf)> = Vec::new();
    match pages {
        Some(list) if !list.is_empty() => {
            for &page in list.iter().take(40) {
                if page == 0 {
                    bail!("pages are 1-based and must be positive");
                }
                let prefix = out_dir.join(format!("page-{page}"));
                let args = vec![
                    "-png".to_string(),
                    "-r".to_string(),
                    dpi.to_string(),
                    "-f".to_string(),
                    page.to_string(),
                    "-l".to_string(),
                    page.to_string(),
                    pdf.to_string_lossy().to_string(),
                    prefix.to_string_lossy().to_string(),
                ];
                let output = run_command_output(&pdftoppm, &args, Duration::from_secs(120)).await?;
                if !output.status.success() {
                    bail!(
                        "pdftoppm failed: {}",
                        truncate_chars(String::from_utf8_lossy(&output.stderr).trim(), 600)
                    );
                }
                let produced = find_prefixed_png(out_dir, &format!("page-{page}"));
                if produced.is_empty() {
                    bail!("page {page} was not rendered (it may be out of range)");
                }
                for p in produced {
                    rendered.push((page as u32, p));
                }
            }
        }
        _ => {
            let prefix = out_dir.join("page");
            let args = vec![
                "-png".to_string(),
                "-r".to_string(),
                dpi.to_string(),
                pdf.to_string_lossy().to_string(),
                prefix.to_string_lossy().to_string(),
            ];
            let output = run_command_output(&pdftoppm, &args, Duration::from_secs(180)).await?;
            if !output.status.success() {
                bail!(
                    "pdftoppm failed: {}",
                    truncate_chars(String::from_utf8_lossy(&output.stderr).trim(), 600)
                );
            }
            let mut files: Vec<PathBuf> = std::fs::read_dir(out_dir)?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().and_then(|e| e.to_str()) == Some("png")
                        && p.file_name()
                            .map(|n| n.to_string_lossy().starts_with("page-"))
                            .unwrap_or(false)
                })
                .collect();
            files.sort();
            for (i, p) in files.into_iter().enumerate() {
                rendered.push(((i + 1) as u32, p));
            }
        }
    }
    Ok(rendered)
}

fn find_prefixed_png(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    p.extension().and_then(|e| e.to_str()) == Some("png")
                        && (name == format!("{prefix}.png")
                            || name.starts_with(&format!("{prefix}-")))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

async fn image_content(path: &Path) -> Option<Content> {
    // Preserve the document-render attachment limit (12 MiB) while sharing the
    // strict integrity/dimension/frame/memory validation pipeline.
    let limits =
        crate::image_validation::ImageLimits::default().with_max_file_bytes(12 * 1024 * 1024);
    let validated = crate::image_validation::validate_image_file_async(
        path,
        limits,
        crate::image_validation::current_cancel_flag(),
    )
    .await
    .ok()?;
    Some(Content::image_base64(
        base64::engine::general_purpose::STANDARD.encode(&validated.bytes),
        validated.info.mime_type,
    ))
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

pub fn register(
    registry: &Arc<ToolRegistry>,
    workspace: Arc<Workspace>,
    data_dir: PathBuf,
    harness: Arc<DeepSeekHarness>,
    agents: Arc<AgentManager>,
    skills: Arc<SkillRegistry>,
) {
    let controller = SubagentController::new(agents.clone());
    let worktrees = WorktreeManager::new(workspace.clone(), data_dir.clone());

    // ------------------------------------------------------------------ run_code
    {
        let reg = Arc::downgrade(registry);
        let ws = workspace.clone();
        let data_dir = data_dir.clone();
        registry.register_fn(
            "run_code",
            "Run a TypeScript or JavaScript program with top-level await and access to the harness tools. Call tools through `await tools.<tool_name>({...})` (returns the tool's text result and throws on tool error), `await tools.call(name, args)`, or `await tools.raw(name, args)`; `inspect(value)` prints formatted output; use `await import(...)` for modules. `require` and `module` are unavailable. The program runs in the session workspace and its stdout/stderr plus final return value are returned.",
            object_schema(
                json!({
                    "code": {"type": "string", "description": "TypeScript/JavaScript program body. Runs inside an async function with top-level await; a returned value is serialized as `result`."},
                    "description": {"type": "string", "description": "Short description of what this program does."},
                    "timeout_ms": {"type": "number", "description": "Optional timeout in milliseconds (default 120000, max 600000)."}
                }),
                &["code", "description"],
            ),
            move |args| {
                let reg = reg.clone();
                let ws = ws.clone();
                let data_dir = data_dir.clone();
                async move {
                    let reg = reg.upgrade().context("tool registry has shut down")?;
                    let code = req_str(&args, "code")?;
                    let _description = req_str(&args, "description")?;
                    let timeout_ms = opt_u64(&args, "timeout_ms")?.unwrap_or(120_000).clamp(1000, 600_000);
                    let tool_names = reg.names();
                    let prelude = bridge_prelude(&tool_names, false, &json!({}));
                    let script = wrap_program(&prelude, code);
                    let outcome = run_script_with_bridge(
                        script,
                        &data_dir,
                        &ws.root(),
                        reg.clone(),
                        Duration::from_millis(timeout_ms),
                    )
                    .await?;
                    let payload = json!({
                        "success": outcome.success,
                        "exit_code": outcome.exit_code,
                        "result": outcome.result,
                        "output": truncate_chars(outcome.stdout.trim_end(), 60_000),
                        "stderr": truncate_chars(outcome.stderr.trim_end(), 60_000),
                    });
                    let mut res = CallToolResult::json(&payload);
                    if !outcome.success {
                        res.is_error = true;
                    }
                    Ok(res)
                }
            },
        );
    }

    // ------------------------------------------------------------------ workflow
    {
        let reg = Arc::downgrade(registry);
        let ws = workspace.clone();
        let data_dir = data_dir.clone();
        registry.register_fn(
            "workflow",
            "Run a JavaScript workflow script that orchestrates subagents at scale. The script runs inside an async function with top-level await and receives `args`/`meta` (the supplied metadata object), `phase(name)`, `log(...)`, `parallel(items, fn)`, `pipeline(items, ...fns)`, `async agent(promptOrOptions)` (delegates to a forked subagent and resolves to its result including `output` and `summary`), and `availableTools`; the returned value is returned as `result`.",
            object_schema(
                json!({
                    "script": {"type": "string", "description": "JavaScript workflow body (async function body, top-level await allowed)."},
                    "meta": {"type": "object", "description": "Optional JSON metadata exposed to the script as `args`/`meta`."}
                }),
                &["script"],
            ),
            move |args| {
                let reg = reg.clone();
                let ws = ws.clone();
                let data_dir = data_dir.clone();
                async move {
                    let reg = reg.upgrade().context("tool registry has shut down")?;
                    let script_body = req_str(&args, "script")?;
                    let meta = args.get("meta").cloned().unwrap_or_else(|| json!({}));
                    let tool_names = reg.names();
                    let prelude = bridge_prelude(&tool_names, true, &meta);
                    let script = wrap_program(&prelude, script_body);
                    let outcome = run_script_with_bridge(
                        script,
                        &data_dir,
                        &ws.root(),
                        reg.clone(),
                        Duration::from_secs(600),
                    )
                    .await?;
                    let payload = json!({
                        "success": outcome.success,
                        "exit_code": outcome.exit_code,
                        "result": outcome.result,
                        "output": truncate_chars(outcome.stdout.trim_end(), 60_000),
                        "stderr": truncate_chars(outcome.stderr.trim_end(), 60_000),
                    });
                    let mut res = CallToolResult::json(&payload);
                    if !outcome.success {
                        res.is_error = true;
                    }
                    Ok(res)
                }
            },
        );
    }

    // ------------------------------------------------------------------ ralph
    {
        let reg = Arc::downgrade(registry);
        registry.register_fn(
            "ralph",
            "Run a foreground fresh-agent Ralph loop toward one immutable objective. Use only when the direct human explicitly asks for Ralph or fresh-agent iteration. Each round opens a new child with no parent conversation or prior child session; the shared workspace is long-term memory, and only a bounded structured report crosses rounds. The call returns when a worker reports completion with <promise>COMPLETE</promise> or a concrete blocker, or at the round limit.",
            object_schema(
                json!({
                    "objective": {"type": "string", "description": "The immutable completion objective for every fresh Ralph round."},
                    "maxRounds": {"type": "number", "description": "Optional positive round cap (default 3, max 10)."}
                }),
                &["objective"],
            ),
            move |args| {
                let reg = reg.clone();
                async move {
                    let reg = reg.upgrade().context("tool registry has shut down")?;
                    let objective = req_str(&args, "objective")?.trim().to_string();
                    if objective.is_empty() {
                        bail!("`objective` must not be empty");
                    }
                    let max_rounds = opt_u64(&args, "maxRounds")?.unwrap_or(3).clamp(1, 10);
                    let mut rounds = Vec::new();
                    let mut completed = false;
                    let mut blocker: Option<String> = None;
                    for round in 1..=max_rounds {
                        let prompt = format!(
                            "You are a fresh Ralph worker (round {round} of {max_rounds}). You have no prior conversation; the shared workspace is the long-term memory.\n\nImmutable objective:\n{objective}\n\nWork autonomously in the workspace: inspect current state, make concrete progress, verify your changes, and leave clear notes/artifacts for the next round.\n\nEnd your reply with a concise structured report:\n- What you did\n- What remains\n- If and only if the entire objective is fully achieved and verified, include the exact tag <promise>COMPLETE</promise>\n- If you are blocked by a concrete external condition, state `BLOCKED: <reason>`."
                        );
                        let res = reg
                            .call(
                                "agent_fork",
                                json!({
                                    "prompt": prompt,
                                    "name": format!("ralph-round-{round}"),
                                    "wait": true,
                                    "timeout_secs": 900
                                }),
                            )
                            .await?;
                        let text = res.joined_text();
                        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "output": text }));
                        let output = parsed.get("output").and_then(Value::as_str).unwrap_or("").to_string();
                        let summary = parsed.get("summary").and_then(Value::as_str).unwrap_or("").to_string();
                        let state = parsed
                            .get("run")
                            .and_then(|r| r.get("state"))
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_string();
                        let round_complete = output.contains("<promise>COMPLETE</promise>");
                        let blocked_line = output
                            .lines()
                            .find(|l| l.trim_start().starts_with("BLOCKED:"))
                            .map(|l| l.trim().to_string());
                        rounds.push(json!({
                            "round": round,
                            "state": state,
                            "complete": round_complete,
                            "summary": truncate_chars(&summary, 2000),
                            "output": truncate_chars(&output, 8000),
                        }));
                        if round_complete {
                            completed = true;
                            break;
                        }
                        if let Some(b) = blocked_line {
                            blocker = Some(b);
                            break;
                        }
                        if res.is_error || state != "completed" {
                            blocker = Some(format!("round {round} ended with state {state}"));
                            break;
                        }
                    }
                    Ok(CallToolResult::json(&json!({
                        "objective": objective,
                        "rounds_run": rounds.len(),
                        "max_rounds": max_rounds,
                        "completed": completed,
                        "blocked": blocker,
                        "rounds": rounds,
                    })))
                }
            },
        );
    }

    // ------------------------------------------------------------------ cordis_inspect
    {
        let reg = Arc::downgrade(registry);
        registry.register_fn(
            "cordis_inspect",
            "Inspect harness runtime APIs before writing or configuring plugins. Omit query to discover providers, methods, and input schemas; then query an exact entry from that directory. Read-only: cannot invoke tools or modify the runtime. The host provider `harness.tools` exposes registered tool descriptors; `harness.skills` exposes skill discovery metadata.",
            object_schema(
                json!({
                    "query": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "platform": {"type": "string", "enum": ["host", "client"], "description": "Provider platform."},
                            "provider": {"type": "string", "description": "Provider ID from the directory."},
                            "method": {"type": "string", "description": "Method name from the directory."},
                            "input": {"description": "Arguments matching the method's input schema (inspection only)."}
                        },
                        "required": ["platform", "provider", "method"]
                    }
                }),
                &[],
            ),
            move |args| {
                let reg = reg.clone();
                let skills = skills.clone();
                async move {
                    let reg = reg.upgrade().context("tool registry has shut down")?;
                    if let Some(query) = args.get("query").filter(|q| !q.is_null()) {
                        let platform = query.get("platform").and_then(Value::as_str).unwrap_or("");
                        let provider = query.get("provider").and_then(Value::as_str).unwrap_or("");
                        let method = query.get("method").and_then(Value::as_str).unwrap_or("");
                        if platform != "host" {
                            bail!("client runtime inspection requires a connected browser page; no client providers are available in this CLI session");
                        }
                        match provider {
                            "harness.tools" => {
                                if let Some(tool) = reg.get(method) {
                                    return Ok(CallToolResult::json(&json!({
                                        "platform": "host",
                                        "provider": "harness.tools",
                                        "method": method,
                                        "description": tool.description(),
                                        "inputSchema": tool.input_schema(),
                                        "input": query.get("input").cloned().unwrap_or(Value::Null),
                                        "readOnly": true,
                                        "note": "Directory entry inspection only; call the tool directly by name to execute it.",
                                    })));
                                }
                                bail!("unknown method `{method}` on provider `harness.tools`; call cordis_inspect without query to list methods");
                            }
                            "harness.skills" => {
                                let entries = skills.summaries();
                                if method == "list" {
                                    return Ok(CallToolResult::json(&json!({ "skills": entries })));
                                }
                                let found = entries.into_iter().find(|s| s.name == method);
                                match found {
                                    Some(s) => return Ok(CallToolResult::json(&json!({ "skill": s }))),
                                    None => bail!("unknown skill `{method}`; use provider `harness.skills` method `list`"),
                                }
                            }
                            other => bail!("unknown provider `{other}`; available host providers: harness.tools, harness.skills"),
                        }
                    }
                    let tools: Vec<Value> = reg
                        .descriptors()
                        .into_iter()
                        .map(|t| {
                            json!({
                                "name": t.name,
                                "description": truncate_chars(&t.description, 300),
                                "inputSchema": t.input_schema,
                            })
                        })
                        .collect();
                    let skill_names: Vec<String> = skills.summaries().into_iter().map(|s| s.name).collect();
                    Ok(CallToolResult::json(&json!({
                        "providers": [
                            {
                                "platform": "host",
                                "provider": "harness.tools",
                                "description": "Registered harness MCP tools (read-only directory).",
                                "methods": tools,
                            },
                            {
                                "platform": "host",
                                "provider": "harness.skills",
                                "description": "Discovered skills; method `list` returns metadata and each skill name is a method.",
                                "methods": skill_names,
                            }
                        ],
                        "note": "Use query {platform, provider, method} to inspect one method and its input schema.",
                    })))
                }
            },
        );
    }

    // ------------------------------------------------------------------ lsp
    {
        let ws = workspace.clone();
        registry.register_fn(
            "lsp",
            "Query code navigation for source files. operation is one of goToDefinition, findReferences, goToImplementation, hover. line and character are one-based coordinates. This build uses a built-in offline text index over the workspace (exact symbol definitions and references); when no language server is configured it still answers from the index.",
            object_schema(
                json!({
                    "operation": {"type": "string", "enum": ["goToDefinition", "findReferences", "goToImplementation", "hover"], "description": "goToDefinition, findReferences, goToImplementation, or hover"},
                    "file_path": {"type": "string", "description": "The source file to query, relative to the workspace or absolute."},
                    "line": {"type": "number", "description": "One-based line of the cursor."},
                    "character": {"type": "number", "description": "One-based column of the cursor."}
                }),
                &["operation", "file_path", "line", "character"],
            ),
            move |args| {
                let ws = ws.clone();
                async move {
                    let operation = req_str(&args, "operation")?;
                    if !matches!(operation, "goToDefinition" | "findReferences" | "goToImplementation" | "hover") {
                        bail!("unknown lsp operation `{operation}`");
                    }
                    let file_path = req_str(&args, "file_path")?;
                    let line_no = opt_u64(&args, "line")?.ok_or_else(|| anyhow!("missing required integer argument `line`"))? as usize;
                    let character = opt_u64(&args, "character")?.ok_or_else(|| anyhow!("missing required integer argument `character`"))? as usize;
                    let path = ws.resolve(file_path)?;
                    let content = std::fs::read_to_string(&path).with_context(|| format!("reading {}", ws.relative(&path)))?;
                    let lines: Vec<&str> = content.lines().collect();
                    if line_no == 0 || line_no > lines.len() {
                        bail!("line {line_no} is out of range (file has {} lines)", lines.len());
                    }
                    let line_text = lines[line_no - 1];
                    let ident_re = Regex::new(r"[A-Za-z_$][A-Za-z0-9_$]*").unwrap();
                    let target_col = character.saturating_sub(1) as usize;
                    let token = ident_re
                        .find_iter(line_text)
                        .find(|m| target_col >= m.start() && target_col <= m.end())
                        .or_else(|| {
                            ident_re
                                .find_iter(line_text)
                                .min_by_key(|m| if m.end() <= target_col { target_col - m.end() } else { m.start() - target_col })
                        })
                        .map(|m| m.as_str().to_string())
                        .ok_or_else(|| anyhow!("no identifier found near line {line_no}, character {character}"))?;

                    let skip_dirs: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".next", "vendor", "venv", "__pycache__"];
                    let source_exts: &[&str] = &[
                        "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "c", "h", "cc", "cpp", "hpp",
                        "cs", "rb", "php", "swift", "scala", "sh", "lua", "ex", "exs", "vue", "svelte",
                    ];
                    let location = |p: &Path, line_idx: usize, text: &str, col_byte: usize| -> Value {
                        let prefix = &text[..col_byte.min(text.len())];
                        let col = prefix.chars().count() + 1;
                        json!({
                            "file_path": ws.relative(p),
                            "line": line_idx + 1,
                            "character": col,
                            "text": text.trim(),
                        })
                    };
                    let token_re = Regex::new(&format!(r"\b{}\b", regex::escape(&token))).unwrap();
                    let def_re = Regex::new(&format!(
                        r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?(?:export\s+)?(?:default\s+)?(?:fn|function|def|class|struct|enum|interface|type|trait|const|let|var|module|impl|namespace|func|record)\s+{}\b|\b{}\s*(?::=|=\s*(?:async\s*)?(?:function|\())",
                        regex::escape(&token),
                        regex::escape(&token)
                    )).unwrap();
                    let impl_re = Regex::new(&format!(
                        r"\b(?:impl|extends|implements|class|struct|trait)\b[^\n]*\b{}\b|\b{}\b[^\n]*\{{",
                        regex::escape(&token),
                        regex::escape(&token)
                    )).unwrap();

                    match operation {
                        "hover" => {
                            let docs: Vec<String> = lines
                                .iter()
                                .rev()
                                .skip(lines.len().saturating_sub(line_no.saturating_sub(1)).min(3))
                                .take_while(|l| l.trim_start().starts_with("///") || l.trim_start().starts_with("//") || l.trim_start().starts_with('#'))
                                .map(|l| l.trim().to_string())
                                .collect();
                            Ok(CallToolResult::json(&json!({
                                "operation": "hover",
                                "provider": "builtin-text-index",
                                "symbol": token,
                                "file_path": ws.relative(&path),
                                "line": line_no,
                                "character": character,
                                "contents": line_text.trim(),
                                "doc_comments": docs,
                            })))
                        }
                        "goToDefinition" | "goToImplementation" => {
                            let matcher = if operation == "goToImplementation" { &impl_re } else { &def_re };
                            let mut locations = Vec::new();
                            // Current file first.
                            let mut stack = vec![ws.root()];
                            let mut scanned = 0usize;
                            let mut ordered: Vec<PathBuf> = vec![path.clone()];
                            while let Some(dir) = stack.pop() {
                                scanned += 1;
                                if scanned > 5000 {
                                    break;
                                }
                                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                                for entry in rd.flatten() {
                                    let p = entry.path();
                                    let name = entry.file_name().to_string_lossy().to_string();
                                    if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                                        if !skip_dirs.contains(&name.as_str()) {
                                            stack.push(p);
                                        }
                                    } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                                        if source_exts.contains(&ext) && p != path {
                                            ordered.push(p);
                                        }
                                    }
                                }
                            }
                            'outer: for file in ordered {
                                let Ok(text) = std::fs::read_to_string(&file) else { continue };
                                // Avoid scanning huge minified files.
                                if text.len() > 2 * 1024 * 1024 {
                                    continue;
                                }
                                for (idx, line) in text.lines().enumerate() {
                                    if let Some(m) = matcher.find(line) {
                                        let col_byte = token_re
                                            .find(&line[m.start()..])
                                            .map(|t| m.start() + t.start())
                                            .unwrap_or(0);
                                        locations.push(location(&file, idx, line, col_byte));
                                        if locations.len() >= 50 {
                                            break 'outer;
                                        }
                                    }
                                }
                            }
                            if locations.is_empty() {
                                // Fall back to the cursor location itself if the line declares the symbol.
                                if token_re.is_match(line_text) {
                                    let m = token_re.find(line_text).unwrap();
                                    locations.push(location(&path, line_no - 1, line_text, m.start()));
                                }
                            }
                            Ok(CallToolResult::json(&json!({
                                "operation": operation,
                                "provider": "builtin-text-index",
                                "symbol": token,
                                "locations": locations,
                                "count": locations.len(),
                            })))
                        }
                        "findReferences" => {
                            let mut locations = Vec::new();
                            let mut stack = vec![ws.root()];
                            let mut scanned = 0usize;
                            'outer: while let Some(dir) = stack.pop() {
                                scanned += 1;
                                if scanned > 5000 {
                                    break;
                                }
                                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                                let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                                entries.sort();
                                for p in entries {
                                    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                                    if p.is_dir() {
                                        if !skip_dirs.contains(&name.as_str()) {
                                            stack.push(p);
                                        }
                                    } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                                        if source_exts.contains(&ext) {
                                            let Ok(text) = std::fs::read_to_string(&p) else { continue };
                                            if text.len() > 2 * 1024 * 1024 {
                                                continue;
                                            }
                                            for (idx, line) in text.lines().enumerate() {
                                                for m in token_re.find_iter(line) {
                                                    locations.push(location(&p, idx, line, m.start()));
                                                    if locations.len() >= 100 {
                                                        break 'outer;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            Ok(CallToolResult::json(&json!({
                                "operation": "findReferences",
                                "provider": "builtin-text-index",
                                "symbol": token,
                                "locations": locations,
                                "count": locations.len(),
                                "truncated": locations.len() >= 100,
                            })))
                        }
                        _ => unreachable!(),
                    }
                }
            },
        );
    }

    // ------------------------------------------------------------------ load_workspace_dependencies
    {
        let ws = workspace.clone();
        registry.register_fn(
            "load_workspace_dependencies",
            "Get absolute paths to available Python, Node.js, pnpm and other workspace tools, plus versions of common Python document/data libraries and detected workspace manifests. Useful for Office documents, spreadsheets and JS tooling.",
            object_schema(json!({}), &[]),
            move |_args| {
                let ws = ws.clone();
                async move {
                    let python = which("python3").or_else(|| which("python"));
                    let node = which("node");
                    let pnpm = which("pnpm");
                    let npm = which("npm");
                    let git = which("git");
                    let mut python_info = Value::Null;
                    if let Some(py) = &python {
                        let script = r#"
import sys, json
mods = {"numpy":"numpy","pandas":"pandas","python-docx":"docx","python-pptx":"pptx","openpyxl":"openpyxl","Pillow":"PIL","lxml":"lxml","XlsxWriter":"xlsxwriter"}
out = {"executable": sys.executable, "version": sys.version.split()[0], "packages": {}}
for label, mod in mods.items():
    try:
        m = __import__(mod)
        out["packages"][label] = getattr(m, "__version__", "installed")
    except Exception:
        out["packages"][label] = None
print(json.dumps(out))
"#;
                        let mut cmd = Command::new(py);
                        cmd.arg("-c").arg(script).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
                        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(15), cmd.output()).await {
                            if out.status.success() {
                                python_info = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
                            }
                        }
                    }
                    let version_of = |bin: &Option<PathBuf>| -> Option<String> {
                        let bin = bin.as_ref()?;
                        let out = std::process::Command::new(bin).arg("--version").output().ok()?;
                        let text = if out.stdout.is_empty() { out.stderr } else { out.stdout };
                        Some(String::from_utf8_lossy(&text).trim().lines().next().unwrap_or("").to_string())
                    };
                    let root = ws.root();
                    let manifests: Vec<String> = ["package.json", "pnpm-lock.yaml", "Cargo.toml", "pyproject.toml", "requirements.txt", "Gemfile", "go.mod"]
                        .iter()
                        .filter(|f| root.join(f).is_file())
                        .map(|f| f.to_string())
                        .collect();
                    Ok(CallToolResult::json(&json!({
                        "workspace": root,
                        "python": python,
                        "python_info": python_info,
                        "node": node.as_ref().map(|p| json!({"path": p, "version": version_of(&node)})),
                        "pnpm": pnpm.as_ref().map(|p| json!({"path": p, "version": version_of(&pnpm)})),
                        "npm": npm.as_ref().map(|p| json!({"path": p, "version": version_of(&npm)})),
                        "git": git.as_ref().map(|p| json!({"path": p, "version": version_of(&git)})),
                        "soffice": which("soffice").or_else(|| which("libreoffice")),
                        "pdftoppm": which("pdftoppm"),
                        "manifests": manifests,
                    })))
                }
            },
        );
    }

    // ------------------------------------------------------------------ document_convert
    {
        let ws = workspace.clone();
        let data_dir = data_dir.clone();
        registry.register_fn(
            "document_convert",
            "Convert a document to another format using LibreOffice. Supports doc/docx/odt, xls/xlsx/ods, ppt/pptx/odp inputs and pdf/docx/odt/txt/xlsx/ods/csv/pptx/odp outputs. Returns a generated file path to copy to its destination with the shell; the input is not modified. CSV export with `sheet` selects an exact worksheet via openpyxl.",
            object_schema(
                json!({
                    "input": {"type": "string", "description": "Path to the source document, relative to the workspace or absolute inside it."},
                    "format": {"type": "string", "enum": ["pdf", "docx", "odt", "txt", "xlsx", "ods", "csv", "pptx", "odp"], "description": "Target format."},
                    "sheet": {"type": "string", "description": "Exact worksheet name for CSV only."}
                }),
                &["input", "format"],
            ),
            move |args| {
                let ws = ws.clone();
                let data_dir = data_dir.clone();
                async move {
                    let input_arg = req_str(&args, "input")?;
                    let format = req_str(&args, "format")?;
                    let input = ws.resolve(input_arg)?;
                    if !input.is_file() {
                        bail!("input document {} does not exist", ws.relative(&input));
                    }
                    let sheet = opt_str(&args, "sheet").map(str::trim).filter(|s| !s.is_empty());
                    let job_dir = artifact_dir(&data_dir)?.join(format!("convert-{}", &uuid::Uuid::new_v4().to_string()[..8]));
                    std::fs::create_dir_all(&job_dir)?;
                    let out_path = if let Some(sheet_name) = sheet {
                        if format != "csv" {
                            bail!("`sheet` is only valid with format=csv");
                        }
                        let py = which("python3").or_else(|| which("python"))
                            .ok_or_else(|| anyhow!("python3 is required for sheet-selected CSV export"))?;
                        let out = job_dir.join(format!(
                            "{}.csv",
                            input.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "sheet".into())
                        ));
                        let script = r#"
import sys, csv
try:
    import openpyxl
except Exception as e:
    sys.stderr.write("openpyxl is not installed: " + str(e) + "\n"); sys.exit(2)
path, sheet, out = sys.argv[1], sys.argv[2], sys.argv[3]
wb = openpyxl.load_workbook(path, data_only=True, read_only=True)
if sheet not in wb.sheetnames:
    sys.stderr.write("worksheet '" + sheet + "' not found; available: " + ", ".join(wb.sheetnames) + "\n"); sys.exit(3)
ws = wb[sheet]
with open(out, "w", newline="", encoding="utf-8") as f:
    w = csv.writer(f)
    for row in ws.iter_rows(values_only=True):
        w.writerow(["" if v is None else v for v in row])
"#;
                        let output = run_command_output(
                            &py,
                            &[script.to_string(), input.to_string_lossy().to_string(), sheet_name.to_string(), out.to_string_lossy().to_string()],
                            Duration::from_secs(120),
                        )
                        .await?;
                        if !output.status.success() {
                            bail!("sheet CSV export failed: {}", truncate_chars(String::from_utf8_lossy(&output.stderr).trim(), 500));
                        }
                        out
                    } else {
                        soffice_convert(&input, format, &job_dir, Duration::from_secs(180)).await?
                    };
                    let size = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
                    Ok(CallToolResult::json(&json!({
                        "output_path": out_path,
                        "path": out_path,
                        "format": format,
                        "input": input,
                        "size": size,
                        "note": "Copy the returned file to its destination with the shell.",
                    })))
                }
            },
        );
    }

    // ------------------------------------------------------------------ document_recalculate
    {
        let ws = workspace.clone();
        let data_dir = data_dir.clone();
        registry.register_fn(
            "document_recalculate",
            "Recalculate spreadsheet formulas with LibreOffice and return a generated workbook (xlsx or ods) to copy to its destination. The input is not modified.",
            object_schema(
                json!({
                    "input": {"type": "string", "description": "Path to an xls, xlsx or ods workbook."},
                    "format": {"type": "string", "enum": ["xlsx", "ods"], "description": "Output workbook format."}
                }),
                &["input", "format"],
            ),
            move |args| {
                let ws = ws.clone();
                let data_dir = data_dir.clone();
                async move {
                    let input = ws.resolve(req_str(&args, "input")?)?;
                    let format = req_str(&args, "format")?;
                    if !matches!(format, "xlsx" | "ods") {
                        bail!("`format` must be xlsx or ods");
                    }
                    if !input.is_file() {
                        bail!("input workbook {} does not exist", ws.relative(&input));
                    }
                    let job_dir = artifact_dir(&data_dir)?.join(format!("recalc-{}", &uuid::Uuid::new_v4().to_string()[..8]));
                    let out = soffice_convert(&input, format, &job_dir, Duration::from_secs(180)).await?;
                    let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                    Ok(CallToolResult::json(&json!({
                        "output_path": out,
                        "path": out,
                        "format": format,
                        "input": input,
                        "size": size,
                        "note": "Workbook converted and recalculated by LibreOffice; copy it to its destination.",
                    })))
                }
            },
        );
    }

    // ------------------------------------------------------------------ document_render
    {
        let ws = workspace.clone();
        let data_dir = data_dir.clone();
        registry.register_fn(
            "document_render",
            "Render document pages, slides, or worksheet areas as PNG images you can view. Accepts office documents and PDFs; uses poppler for PDFs and LibreOffice to convert office files first. Returns image file paths and attaches the rendered images.",
            object_schema(
                json!({
                    "input": {"type": "string", "description": "Path to doc, docx, odt, xls, xlsx, ods, ppt, pptx, odp, or pdf."},
                    "pages": {"type": "array", "items": {"type": "integer"}, "description": "Distinct one-based pages or slides; omit for all."},
                    "sheet": {"type": "string", "description": "Exact worksheet name (rendered via LibreOffice PDF export of the workbook)."},
                    "range": {"type": "string", "description": "A1 range such as A1:H40; requires sheet (accepted for compatibility)."},
                    "dpi": {"type": "integer", "description": "Resolution from 24 to 600; default 144."},
                    "renderer": {"type": "string", "enum": ["libreoffice", "poppler"], "description": "Rendering backend; poppler renders pdf only."}
                }),
                &["input"],
            ),
            move |args| {
                let ws = ws.clone();
                let data_dir = data_dir.clone();
                async move {
                    let input = ws.resolve(req_str(&args, "input")?)?;
                    if !input.is_file() {
                        bail!("input document {} does not exist", ws.relative(&input));
                    }
                    let dpi = opt_u64(&args, "dpi")?.unwrap_or(144).clamp(24, 600) as u32;
                    let pages: Option<Vec<u64>> = args.get("pages").and_then(Value::as_array).map(|arr| {
                        arr.iter().filter_map(Value::as_u64).collect()
                    });
                    let renderer = opt_str(&args, "renderer").unwrap_or("");
                    let ext = input.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
                    let job_dir = artifact_dir(&data_dir)?.join(format!("render-{}", &uuid::Uuid::new_v4().to_string()[..8]));
                    std::fs::create_dir_all(&job_dir)?;
                    let pdf_path = if ext == "pdf" {
                        if renderer == "libreoffice" {
                            bail!("renderer=libreoffice does not accept PDF input; use poppler or omit renderer");
                        }
                        input.clone()
                    } else {
                        if renderer == "poppler" {
                            bail!("renderer=poppler renders PDF only; omit renderer or use libreoffice for office documents");
                        }
                        soffice_convert(&input, "pdf", &job_dir.join("pdf"), Duration::from_secs(180)).await?
                    };
                    let png_dir = job_dir.join("png");
                    let rendered = render_pdf_poppler(&pdf_path, &png_dir, pages.as_deref(), dpi).await?;
                    if rendered.is_empty() {
                        bail!("no pages were rendered");
                    }
                    let mut images = Vec::new();
                    let mut content = vec![Content::text(String::new())];
                    let mut attached = 0usize;
                    for (page, path) in &rendered {
                        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                        images.push(json!({
                            "page": page,
                            "path": path,
                            "size": size,
                            "mime_type": "image/png",
                        }));
                        if attached < 8 {
                            if let Some(img) = image_content(path).await {
                                content.push(img);
                                attached += 1;
                            }
                        }
                    }
                    // Replace the placeholder text block with the JSON payload now
                    // that we know every image path.
                    content[0] = Content::text(
                        serde_json::to_string_pretty(&json!({
                            "input": input,
                            "dpi": dpi,
                            "pages": rendered.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
                            "images": images,
                            "count": rendered.len(),
                            "attached_images": attached,
                        }))
                        .unwrap_or_else(|_| "{}".into()),
                    );
                    Ok(CallToolResult { content, is_error: false })
                }
            },
        );
    }

    // ------------------------------------------------------------------ worktrees
    {
        let wt = worktrees.clone();
        registry.register_fn(
            "enter_worktree",
            "Change this session's working directory to a Git worktree of the checkout it is in. An existing worktree named name is entered as it is. Otherwise a new branch and worktree are created from a local commit, branch, or tag, and uncommitted files stay in the source checkout. exit_worktree returns to the source checkout.",
            object_schema(
                json!({
                    "name": {"type": "string", "description": "Worktree to enter, also the branch name and checkout directory of a new one: a few lowercase words joined by hyphens that describe the task, such as fix-login-retry. Omit to create a worktree with a generated name."},
                    "from": {"type": "string", "description": "Local commit, branch, or tag a new worktree starts from. Defaults to HEAD; no fetch is performed. Fails when the worktree already exists."}
                }),
                &[],
            ),
            move |args| {
                let wt = wt.clone();
                async move {
                    let name = opt_str(&args, "name");
                    let from = opt_str(&args, "from");
                    let value = wt.enter(name, from)?;
                    Ok(CallToolResult::json(&value))
                }
            },
        );
    }
    {
        let wt = worktrees.clone();
        registry.register_fn(
            "exit_worktree",
            "Change this session's working directory from the worktree it is in back to the checkout it entered that worktree from, and report the worktree left. The worktree and its branch remain.",
            object_schema(json!({}), &[]),
            move |_args| {
                let wt = wt.clone();
                async move {
                    let value = wt.exit()?;
                    Ok(CallToolResult::json(&value))
                }
            },
        );
    }

    // ------------------------------------------------------------------ subagent aliases
    {
        let ctl = controller.clone();
        registry.register_fn(
            "subagent",
            "Delegate a self-contained task to a fresh subagent that does not share this conversation's context. Returns the child's name promptly; the subagent runs in the background. Use wait_agent to wait for completions, send_message to continue or steer it, interrupt_agent to stop it, and list_agents to inspect the tree. Include everything the child needs in `prompt`.",
            object_schema(
                json!({
                    "description": {"type": "string", "description": "A short (3-5 word) description of the delegated task, for display. Use the language of the user's current request."},
                    "name": {"type": "string", "description": "Optional short name for the subagent, unique among the subagents you create: lower-case letters, digits, and hyphens, starting with a letter, at most 32 characters."},
                    "prompt": {"type": "string", "description": "The complete, self-contained task for the subagent. It does not share this conversation's context, so include everything it needs."},
                    "model": {"type": "string", "description": "Optional model reference (provider/model) for the child."}
                }),
                &["description", "prompt"],
            ),
            move |args| {
                let ctl = ctl.clone();
                async move {
                    let description = req_str(&args, "description")?;
                    let prompt = req_str(&args, "prompt")?.to_string();
                    if prompt.trim().is_empty() {
                        bail!("`prompt` must not be empty");
                    }
                    let requested = opt_str(&args, "name").map(str::to_string);
                    let alias = match requested {
                        Some(n) => {
                            let sanitized = n.trim().to_ascii_lowercase();
                            if sanitized.is_empty()
                                || sanitized.len() > 32
                                || !Regex::new(r"^[a-z][a-z0-9-]*$").unwrap().is_match(&sanitized)
                            {
                                bail!("subagent name must be lower-case letters, digits and hyphens, starting with a letter, at most 32 characters");
                            }
                            if sanitized == "lead" {
                                bail!("`lead` is reserved for the root agent");
                            }
                            if ctl.names.lock().expect("subagent names poisoned").contains_key(&sanitized) {
                                bail!("a subagent named `{sanitized}` already exists");
                            }
                            sanitized
                        }
                        None => ctl.sanitize_name(description),
                    };
                    let req = AgentRequest {
                        prompt,
                        name: Some(alias.clone()),
                        title: Some(description.to_string()),
                        model: opt_str(&args, "model").map(str::to_string),
                        agent: None,
                        directory: None,
                        worktree: None,
                    };
                    let info = ctl.manager.fork(req).await?;
                    ctl.register_name(&alias, &info.id);
                    Ok(CallToolResult::json(&json!({
                        "agent": alias,
                        "name": alias,
                        "id": info.id,
                        "description": description,
                        "status": "running",
                        "state": info.state,
                        "started_at": info.started_at,
                    })))
                }
            },
        );
    }
    {
        let ctl = controller.clone();
        registry.register_fn(
            "list_agents",
            "List your entire subagent tree: the root agent and all reachable continuable descendants, including yourself. Rows carry names, descriptions, ids, and status. running means it is working; inactive means no turn is executing. Use send_message to continue the conversation.",
            object_schema(json!({}), &[]),
            move |_args| {
                let ctl = ctl.clone();
                async move {
                    let mut agents = vec![json!({
                        "name": "lead",
                        "path": "lead",
                        "id": "lead",
                        "description": "Root agent",
                        "status": "running",
                        "is_root": true,
                    })];
                    for info in ctl.manager.list() {
                        let name = ctl.name_for(&info.id).unwrap_or_else(|| info.id.clone());
                        let status = match info.state {
                            AgentState::Running => "running",
                            _ => "inactive",
                        };
                        agents.push(json!({
                            "name": name,
                            "path": name,
                            "id": info.id,
                            "description": info.name,
                            "status": status,
                            "state": info.state,
                            "model": info.model,
                            "started_at": info.started_at,
                            "finished_at": info.finished_at,
                            "exit_code": info.exit_code,
                        }));
                    }
                    let running = ctl.manager.list().iter().filter(|i| i.state == AgentState::Running).count();
                    let limit = ctl.manager.config().max_concurrent;
                    Ok(CallToolResult::json(&json!({
                        "agents": agents,
                        "self": "lead",
                        "capacity": {"running": running, "limit": limit, "available": limit.saturating_sub(running)},
                    })))
                }
            },
        );
    }
    {
        let ctl = controller.clone();
        registry.register_fn(
            "interrupt_agent",
            "Ask a subagent to stop its current work. This call returns without waiting for it to stop. You can continue a local subagent's conversation later with send_message.",
            object_schema(
                json!({"agent": {"type": "string", "description": "The name of an agent created under you: your direct child or a deeper descendant."}}),
                &["agent"],
            ),
            move |args| {
                let ctl = ctl.clone();
                async move {
                    let agent = req_str(&args, "agent")?;
                    let (name, id, info) = ctl.resolve(agent)?;
                    if info.state.is_terminal() {
                        return Ok(CallToolResult::json(&json!({
                            "agent": name,
                            "id": id,
                            "interrupted": false,
                            "state": info.state,
                            "note": "The subagent had already finished; nothing to interrupt.",
                        })));
                    }
                    let info = ctl.manager.cancel(&id)?;
                    Ok(CallToolResult::json(&json!({
                        "agent": name,
                        "id": id,
                        "interrupted": true,
                        "state": info.state,
                        "note": "Interrupt requested; the subagent may take a moment to stop.",
                    })))
                }
            },
        );
    }
    {
        let ctl = controller.clone();
        registry.register_fn(
            "send_message",
            "Send a message to an agent. A working agent receives it at its next step; an idle agent starts a new turn with it. Returns delivery confirmation.",
            object_schema(
                json!({
                    "agent": {"type": "string", "description": "The name of another agent in your subagent tree, as shown by list_agents."},
                    "message": {"type": "string", "description": "The message to deliver to the agent."}
                }),
                &["agent", "message"],
            ),
            move |args| {
                let ctl = ctl.clone();
                async move {
                    let agent = req_str(&args, "agent")?;
                    let message = req_str(&args, "message")?;
                    if message.trim().is_empty() {
                        bail!("`message` must not be empty");
                    }
                    let (name, id, info) = ctl.resolve(agent)?;
                    if info.state == AgentState::Running {
                        return Ok(CallToolResult::json(&json!({
                            "agent": name,
                            "id": id,
                            "delivered": false,
                            "queued": true,
                            "note": "The subagent is running with a non-interactive process; the message is queued conceptually but cannot be injected mid-turn. Wait for it to finish or interrupt it, then send the follow-up to start a new turn.",
                        })));
                    }
                    let previous = ctl.manager.output(&id).unwrap_or_default();
                    let followup = format!(
                        "Continue your work as subagent `{name}`.\n\nOriginal task:\n{}\n\nYour previous output:\n{}\n\nFollow-up message from the lead agent:\n{}",
                        info.prompt,
                        truncate_chars(&previous, 20_000),
                        message.trim()
                    );
                    let req = AgentRequest {
                        prompt: followup,
                        name: Some(name.clone()),
                        title: info.name.clone(),
                        model: info.model.clone(),
                        agent: info.agent.clone(),
                        directory: None,
                        worktree: None,
                    };
                    let new_info = ctl.manager.fork(req).await?;
                    ctl.names.lock().expect("subagent names poisoned").insert(name.clone(), new_info.id.clone());
                    Ok(CallToolResult::json(&json!({
                        "agent": name,
                        "id": new_info.id,
                        "previous_id": id,
                        "delivered": true,
                        "resumed": true,
                        "state": new_info.state,
                        "note": "Started a new turn continuing the previous output.",
                    })))
                }
            },
        );
    }
    {
        let ctl = controller.clone();
        registry.register_fn(
            "wait_agent",
            "Wait for input at your next step, including agent messages and completion notifications. Returns immediately if any tracked subagent is already finished or none are running. `timedOut: false` means new input/completion is pending.",
            object_schema(
                json!({"timeout_ms": {"type": "integer", "description": "Wait duration in milliseconds, from 100 to 3600000. Defaults to 30000."}}),
                &[],
            ),
            move |args| {
                let ctl = ctl.clone();
                async move {
                    let timeout_ms = opt_u64(&args, "timeout_ms")?.unwrap_or(30_000).clamp(100, 3_600_000);
                    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
                    loop {
                        let (done, running) = ctl.manager.take_completions();
                        if running == 0 || !done.is_empty() {
                            let completed: Vec<Value> = done
                                .iter()
                                .map(|r| {
                                    json!({
                                        "agent": ctl.name_for(&r.id).unwrap_or_else(|| r.id.clone()),
                                        "id": r.id,
                                        "state": r.state,
                                        "exit_code": r.exit_code,
                                        "summary": crate::agent_orchestration::summarize_agent_output(&ctl.manager.output(&r.id).unwrap_or_default()),
                                    })
                                })
                                .collect();
                            return Ok(CallToolResult::json(&json!({
                                "timedOut": false,
                                "completions": completed,
                                "running": running,
                                "note": if completed.is_empty() { "No new agent input is pending." } else { "Subagent completion notification(s) available." },
                            })));
                        }
                        if Instant::now() >= deadline {
                            return Ok(CallToolResult::json(&json!({
                                "timedOut": true,
                                "completions": [],
                                "running": running,
                                "note": "Timed out waiting; subagents are still running.",
                            })));
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            },
        );
    }
    {
        let ctl = controller.clone();
        let harness = harness.clone();
        registry.register_fn(
            "list_subagent_models",
            "Inspect the routes available for explicit subagent model selection. No arguments: authorized providers. `provider`: that provider's authorized models. `provider` + `model`: that model and its reasoning efforts.",
            object_schema(
                json!({
                    "provider": {"type": "string", "description": "Provider id from the no-argument listing."},
                    "model": {"type": "string", "description": "Exact model id; requires provider."}
                }),
                &[],
            ),
            move |args| {
                let ctl = ctl.clone();
                let harness = harness.clone();
                async move {
                    let provider_filter = opt_str(&args, "provider");
                    let model_filter = opt_str(&args, "model");
                    if model_filter.is_some() && provider_filter.is_none() {
                        bail!("`model` requires `provider`");
                    }
                    let provider_id = "harness";
                    let provider_json = json!({
                        "id": provider_id,
                        "label": harness.provider_label(),
                        "base_url": harness.config().base_url,
                        "is_local": harness.is_local(),
                        "default_model": harness.model_label(),
                    });
                    match provider_filter {
                        None => {
                            // Also mention the forked-agent CLI configuration.
                            Ok(CallToolResult::json(&json!({
                                "providers": [provider_json],
                                "agent_cli": {
                                    "program": ctl.manager.config().program,
                                    "default_model": ctl.manager.config().default_model,
                                    "note": "Forked subagents also use the configured agent CLI (opencode) and accept provider/model references."
                                },
                            })))
                        }
                        Some(p) if p != provider_id && p != "deepseek" && p != "ollama" => {
                            bail!("unknown provider `{p}`; call list_subagent_models with no arguments to list authorized providers")
                        }
                        Some(_) => {
                            let mut models = match harness.list_models().await {
                                Ok(list) => list,
                                Err(_err) => vec![harness.model_label()],
                                // Keep silent; the fallback list still includes the active model.
                            };
                            if models.is_empty() {
                                models.push(harness.model_label());
                            }
                            match model_filter {
                                None => Ok(CallToolResult::json(&json!({
                                    "provider": provider_id,
                                    "models": models,
                                }))),
                                Some(m) => {
                                    if !models.iter().any(|x| x == m) && harness.model_label() != m {
                                        bail!("unknown model `{m}` for provider `{provider_id}`");
                                    }
                                    Ok(CallToolResult::json(&json!({
                                        "provider": provider_id,
                                        "model": m,
                                        "reasoning_efforts": harness.config().reasoning_effort.clone().map(|r| vec![r]).unwrap_or_else(|| vec!["none".into()]),
                                        "subagent_model_ref": format!("deepseek/{m}"),
                                    })))
                                }
                            }
                        }
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn setup(dir: &Path) -> (Arc<ToolRegistry>, Arc<Workspace>, PathBuf) {
        let ws = Arc::new(Workspace::new(dir.join("ws")).unwrap());
        let data = dir.join("data");
        let reg = Arc::new(ToolRegistry::new());
        reg.register_fn(
            "echo_tool",
            "Echoes text",
            object_schema(json!({"text": {"type": "string"}}), &["text"]),
            |args| async move { Ok(CallToolResult::text(req_str(&args, "text")?.to_string())) },
        );
        let harness =
            Arc::new(crate::tools::harness::DeepSeekHarness::new(Default::default()).unwrap());
        let agents = AgentManager::new(Default::default(), ws.root());
        let skills = SkillRegistry::new(&ws.root(), Default::default());
        register(&reg, ws.clone(), data.clone(), harness, agents, skills);
        (reg, ws, data)
    }

    #[tokio::test]
    async fn run_code_bridges_tools_and_returns_result() {
        if which("node").is_none() {
            return;
        }
        let dir = tempdir().unwrap();
        let (reg, ws, _data) = setup(dir.path());
        let res = reg
            .call(
                "run_code",
                json!({
                    "description": "call echo tool and compute",
                    "code": "const greeting: string = await tools.echo_tool({ text: 'hello-from-bridge' });\nconsole.log('tool said', greeting);\nconst sum = [1,2,3].reduce((a,b)=>a+b, 0);\nreturn { greeting, sum };"
                }),
            )
            .await
            .unwrap();
        assert!(!res.is_error, "{}", res.joined_text());
        let v: Value = serde_json::from_str(&res.joined_text()).unwrap();
        assert_eq!(v["success"], true, "{v}");
        assert_eq!(v["result"]["sum"], 6);
        assert_eq!(v["result"]["greeting"], "hello-from-bridge");
        assert!(v["output"]
            .as_str()
            .unwrap()
            .contains("tool said hello-from-bridge"));
        // files created by run_code land in workspace
        std::fs::write(ws.root().join("x.txt"), "x").unwrap();

        // script error is reported as tool error with stderr
        let bad = reg
            .call(
                "run_code",
                json!({"description": "throw", "code": "throw new Error('boom-bridge');"}),
            )
            .await
            .unwrap();
        assert!(bad.is_error);
        assert!(
            bad.joined_text().contains("boom-bridge"),
            "{}",
            bad.joined_text()
        );
    }

    #[tokio::test]
    async fn workflow_parallel_and_agent_bridge() {
        if which("node").is_none() {
            return;
        }
        let dir = tempdir().unwrap();
        let (reg, _ws, _data) = setup(dir.path());
        // Without an opencode binary, agent() fails; test args/parallel/pipeline and phase.
        let res = reg
            .call(
                "workflow",
                json!({
                    "script": "phase('start'); const vals = await parallel([1,2,3], async (n) => n * args.factor); const summed = await pipeline(vals, async (n) => n + 1); log('done', summed.join(',')); return { vals, summed };",
                    "meta": {"factor": 10}
                }),
            )
            .await
            .unwrap();
        assert!(!res.is_error, "{}", res.joined_text());
        let v: Value = serde_json::from_str(&res.joined_text()).unwrap();
        assert_eq!(v["result"]["summed"], json!([11, 21, 31]));
        assert!(v["output"].as_str().unwrap().contains("[phase] start"));
    }

    #[tokio::test]
    async fn cordis_inspect_and_lsp_and_dependencies() {
        let dir = tempdir().unwrap();
        let (reg, ws, _data) = setup(dir.path());
        std::fs::write(ws.root().join("lib.rs"), "/// Adds one.\npub fn add_one(x: i32) -> i32 { x + 1 }\nfn main() { let y = add_one(2); }\n").unwrap();

        let directory = reg.call("cordis_inspect", json!({})).await.unwrap();
        assert!(directory.joined_text().contains("harness.tools"));
        assert!(directory.joined_text().contains("echo_tool"));
        let q = reg.call("cordis_inspect", json!({"query": {"platform": "host", "provider": "harness.tools", "method": "echo_tool"}})).await.unwrap();
        assert!(
            q.joined_text().contains("inputSchema"),
            "{}",
            q.joined_text()
        );
        let bad = reg.call("cordis_inspect", json!({"query": {"platform": "host", "provider": "harness.tools", "method": "nope"}})).await.unwrap();
        assert!(bad.is_error);

        let hover = reg
            .call(
                "lsp",
                json!({"operation": "hover", "file_path": "lib.rs", "line": 3, "character": 21}),
            )
            .await
            .unwrap();
        assert!(
            hover.joined_text().contains("add_one"),
            "{}",
            hover.joined_text()
        );
        let def = reg.call("lsp", json!({"operation": "goToDefinition", "file_path": "lib.rs", "line": 3, "character": 21})).await.unwrap();
        let v: Value = serde_json::from_str(&def.joined_text()).unwrap();
        assert!(v["count"].as_u64().unwrap() >= 1, "{v}");
        assert!(v["locations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["line"] == 2));
        let refs = reg.call("lsp", json!({"operation": "findReferences", "file_path": "lib.rs", "line": 3, "character": 21})).await.unwrap();
        let v: Value = serde_json::from_str(&refs.joined_text()).unwrap();
        assert!(v["count"].as_u64().unwrap() >= 2, "{v}");

        let deps = reg
            .call("load_workspace_dependencies", json!({}))
            .await
            .unwrap();
        assert!(
            deps.joined_text().contains("\"python\""),
            "{}",
            deps.joined_text()
        );
    }

    #[tokio::test]
    async fn worktree_enter_and_exit() {
        if which("git").is_none() {
            return;
        }
        let dir = tempdir().unwrap();
        let (reg, ws, data) = setup(dir.path());
        let repo = ws.root();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        std::fs::write(repo.join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);

        let entered = reg
            .call("enter_worktree", json!({"name": "feature-x"}))
            .await
            .unwrap();
        assert!(!entered.is_error, "{}", entered.joined_text());
        let v: Value = serde_json::from_str(&entered.joined_text()).unwrap();
        assert_eq!(v["created"], true);
        assert_eq!(v["branch"], "feature-x");
        let wt = ws.root();
        assert_ne!(wt, repo);
        assert!(wt.starts_with(data.join("worktrees")));
        // Source checkout untouched; worktree shares repository.
        assert!(wt.join("a.txt").is_file());
        std::fs::write(wt.join("new.txt"), "worktree file\n").unwrap();
        assert!(!repo.join("new.txt").exists());

        // Already inside -> error
        let again = reg
            .call("enter_worktree", json!({"name": "feature-y"}))
            .await
            .unwrap();
        assert!(again.is_error);
        let exited = reg.call("exit_worktree", json!({})).await.unwrap();
        assert!(!exited.is_error, "{}", exited.joined_text());
        assert_eq!(ws.root(), repo);
        assert!(wt.is_dir(), "worktree should remain");
        let twice = reg.call("exit_worktree", json!({})).await.unwrap();
        assert!(twice.is_error);
        // Re-enter existing worktree by name.
        let reentered = reg
            .call("enter_worktree", json!({"name": "feature-x"}))
            .await
            .unwrap();
        assert!(!reentered.is_error, "{}", reentered.joined_text());
        let v: Value = serde_json::from_str(&reentered.joined_text()).unwrap();
        assert_eq!(v["created"], false);
        assert_eq!(ws.root(), wt);
    }

    #[tokio::test]
    async fn document_tools_when_libreoffice_available() {
        if which("soffice").is_none() && which("libreoffice").is_none() {
            return;
        }
        let dir = tempdir().unwrap();
        let (reg, ws, _data) = setup(dir.path());
        // Create a tiny text file and convert to pdf via LibreOffice writer.
        std::fs::write(ws.root().join("note.txt"), "Hello document\n").unwrap();
        let conv = reg
            .call(
                "document_convert",
                json!({"input": "note.txt", "format": "pdf"}),
            )
            .await
            .unwrap();
        assert!(!conv.is_error, "{}", conv.joined_text());
        let v: Value = serde_json::from_str(&conv.joined_text()).unwrap();
        let pdf = PathBuf::from(v["output_path"].as_str().unwrap());
        assert!(pdf.is_file());
        // copy pdf into workspace to render
        let pdf_in_ws = ws.root().join("note.pdf");
        std::fs::copy(&pdf, &pdf_in_ws).unwrap();
        if which("pdftoppm").is_some() {
            let render = reg
                .call(
                    "document_render",
                    json!({"input": "note.pdf", "dpi": 72, "pages": [1]}),
                )
                .await
                .unwrap();
            assert!(!render.is_error, "{}", render.joined_text());
            assert!(render
                .content
                .iter()
                .any(|c| matches!(c, Content::Image { .. })));
            assert!(render.joined_text().contains("\"count\": 1"));
        }
        let bad = reg
            .call(
                "document_convert",
                json!({"input": "missing.docx", "format": "pdf"}),
            )
            .await
            .unwrap();
        assert!(bad.is_error);
    }

    #[tokio::test]
    async fn subagent_aliases_control_flow_with_fake_agent() {
        let dir = tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path().join("ws")).unwrap());
        let fake = dir.path().join("fake-agent.sh");
        std::fs::write(&fake, "#!/bin/sh\nprintf 'fake output for: %s\\n' \"$*\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let agent_cfg = crate::agent_orchestration::AgentConfig {
            program: fake.to_string_lossy().to_string(),
            use_opencode_flags: false,
            ..Default::default()
        };
        let agents = AgentManager::new(agent_cfg, ws.root());
        let reg = Arc::new(ToolRegistry::new());
        crate::agent_orchestration::register_tools(&reg, agents.clone());
        let harness =
            Arc::new(crate::tools::harness::DeepSeekHarness::new(Default::default()).unwrap());
        let skills = SkillRegistry::new(&ws.root(), Default::default());
        // Reuse the full registration by mimicking setup; worktree/git not needed.
        register(
            &reg,
            ws.clone(),
            dir.path().join("data"),
            harness,
            agents,
            skills,
        );
        // Note: misc::register registers its own subagent controller over the same manager.
        let spawned = reg
            .call(
                "subagent",
                json!({"description": "echo task", "prompt": "say hi"}),
            )
            .await
            .unwrap();
        assert!(!spawned.is_error, "{}", spawned.joined_text());
        let v: Value = serde_json::from_str(&spawned.joined_text()).unwrap();
        let id = v["id"].as_str().unwrap().to_string();
        let name = v["agent"].as_str().unwrap().to_string();
        assert_eq!(v["status"], "running");
        // wait for finish using wait_agent
        let waited = reg
            .call("wait_agent", json!({"timeout_ms": 2000}))
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&waited.joined_text()).unwrap();
        assert_eq!(v["timedOut"], false, "{v}");
        let listed = reg.call("list_agents", json!({})).await.unwrap();
        let v: Value = serde_json::from_str(&listed.joined_text()).unwrap();
        assert!(v["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == serde_json::Value::from(id.clone())));
        assert!(listed.joined_text().contains(&name));
        let interrupted = reg
            .call("interrupt_agent", json!({"agent": name}))
            .await
            .unwrap();
        // agent already completed; cancel still resolves the run id
        assert!(!interrupted.is_error, "{}", interrupted.joined_text());
        let models = reg.call("list_subagent_models", json!({})).await.unwrap();
        assert!(models.joined_text().contains("providers"));
    }
}
