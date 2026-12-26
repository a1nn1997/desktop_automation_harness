//! Shell command execution tool (workspace-confined working directory, timeout + output caps).

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use serde_json::json;
use tokio::process::Command;

use super::exec_tools::{drain_reader, ProcessGroup};
use super::fs::Workspace;
use super::{object_schema, opt_str, opt_u64, req_str, truncate_chars, ToolRegistry};
use crate::mcp::protocol::CallToolResult;

const MAX_OUTPUT_CHARS: usize = 60_000;

// Keep draining both pipes after the display limit so the child never
// blocks. One extra non-whitespace character suffices to distinguish
// truncated output from trailing whitespace removed by trim_end().
#[cfg(test)]
async fn read_prefix(reader: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<String> {
    let mut out = String::new();
    let mut remaining = MAX_OUTPUT_CHARS;
    let mut truncated = false;
    drain_reader(reader, "", |text| {
        if truncated {
            return;
        }
        let mut chars = text.chars();
        let before = out.len();
        out.extend(chars.by_ref().take(remaining));
        remaining -= out[before..].chars().count();
        if let Some(c) = chars.find(|c| !c.is_whitespace()) {
            out.push(c);
            truncated = true;
        }
    })
    .await?;
    Ok(out)
}

async fn read_prefix_shared(
    reader: impl tokio::io::AsyncRead + Unpin,
    out: Arc<std::sync::Mutex<String>>,
) -> std::io::Result<()> {
    let mut truncated = false;
    drain_reader(reader, "", |text| {
        if truncated {
            return;
        }
        let mut guard = out.lock().unwrap_or_else(|e| e.into_inner());
        let current = guard.chars().count();
        if current >= MAX_OUTPUT_CHARS {
            return;
        }
        let remaining = MAX_OUTPUT_CHARS - current;
        let mut chars = text.chars();
        guard.extend(chars.by_ref().take(remaining));
        if let Some(c) = chars.find(|c| !c.is_whitespace()) {
            if guard.chars().count() < MAX_OUTPUT_CHARS + 1 {
                guard.push(c);
            }
            truncated = true;
        }
    })
    .await
}

fn format_command_output(
    code: &str,
    stdout: &str,
    stderr: &str,
    prefix: Option<&str>,
    failed: bool,
) -> CallToolResult {
    let mut text = String::new();
    if let Some(prefix) = prefix {
        text.push_str(prefix);
        text.push('\n');
    }
    text.push_str(&format!("exit code: {code}\n"));
    if !stdout.is_empty() {
        text.push_str(&format!(
            "\n--- stdout ---\n{}\n",
            truncate_chars(stdout.trim_end(), MAX_OUTPUT_CHARS)
        ));
    }
    if !stderr.is_empty() {
        text.push_str(&format!(
            "\n--- stderr ---\n{}\n",
            truncate_chars(stderr.trim_end(), MAX_OUTPUT_CHARS)
        ));
    }
    let result = CallToolResult::text(text);
    if failed {
        CallToolResult {
            is_error: true,
            ..result
        }
    } else {
        result
    }
}

pub fn register(registry: &ToolRegistry, workspace: Arc<Workspace>) {
    registry.register_fn(
        "run_command",
        "Run a shell command in the workspace (or a workspace subdirectory). Returns exit code, stdout and stderr; kills the process group on timeout.",
        object_schema(
            json!({
                "command": {"type": "string", "description": "Shell command line to execute"},
                "cwd": {"type": "string", "description": "Workspace-relative working directory (default workspace root)"},
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": 600, "description": "Timeout in seconds (default 60)"}
            }),
            &["command"],
        ),
        move |args| {
            let ws = workspace.clone();
            async move {
                let command = req_str(&args, "command")?;
                let cwd = ws.resolve(opt_str(&args, "cwd").unwrap_or("."))?;
                if !cwd.is_dir() {
                    bail!("cwd {} is not a directory", ws.relative(&cwd));
                }
                let timeout_secs = opt_u64(&args, "timeout_secs")?.unwrap_or(60).clamp(1, 600);

                #[cfg(unix)]
                let mut cmd = {
                    let mut c = Command::new("sh");
                    c.arg("-c").arg(command);
                    c
                };
                #[cfg(windows)]
                let mut cmd = {
                    let mut c = Command::new("cmd");
                    c.arg("/C").arg(command);
                    c
                };
                cmd.current_dir(&cwd)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                #[cfg(unix)]
                {
                    // Own process group so a timeout kills grandchildren too.
                    cmd.process_group(0);
                }

                let child = cmd.spawn().with_context(|| format!("spawning shell for `{command}`"))?;
                let mut group = ProcessGroup(child);
                let stdout = group.0.stdout.take().context("missing shell stdout")?;
                let stderr = group.0.stderr.take().context("missing shell stderr")?;
                let out_buf = Arc::new(std::sync::Mutex::new(String::new()));
                let err_buf = Arc::new(std::sync::Mutex::new(String::new()));
                let mut out_task = tokio::spawn(read_prefix_shared(stdout, out_buf.clone()));
                let mut err_task = tokio::spawn(read_prefix_shared(stderr, err_buf.clone()));
                let wait_result = tokio::select! {
                    res = group.0.wait() => Some(res),
                    _ = tokio::time::sleep(Duration::from_secs(timeout_secs)) => None,
                };
                let mut timed_out = false;
                let mut status = None;
                match wait_result {
                    Some(res) => {
                        status = Some(res.context("waiting for command")?);
                        // Allow a short drain for normal buffered output; a
                        // background child may keep the pipes open forever, so
                        // never wait for pipe EOF after the shell exits.
                        let _ = tokio::time::timeout(Duration::from_millis(250), async {
                            let _ = (&mut out_task).await;
                            let _ = (&mut err_task).await;
                        })
                        .await;
                    }
                    None => {
                        timed_out = true;
                        kill_process_tree(&mut group);
                    }
                }
                out_task.abort();
                err_task.abort();
                let stdout = out_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let stderr = err_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if timed_out {
                    return Ok(format_command_output(
                        "timeout",
                        &stdout,
                        &stderr,
                        Some(&format!(
                            "command timed out after {timeout_secs}s and was killed"
                        )),
                        true,
                    ));
                }
                let status = status.expect("status set when not timed out");
                let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into());
                Ok(format_command_output(&code, &stdout, &stderr, None, !status.success()))
            }
        },
    );
}

fn kill_process_tree(group: &mut ProcessGroup) {
    #[cfg(unix)]
    if let Some(pid) = group.0.id() {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = group.0.start_kill();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_commands_and_reports_failures() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        let reg = ToolRegistry::new();
        register(&reg, ws);

        let ok = reg
            .call("run_command", json!({"command": "echo hello && pwd"}))
            .await
            .unwrap();
        assert!(!ok.is_error, "{}", ok.joined_text());
        let text = ok.joined_text();
        assert!(text.contains("hello"));
        assert!(text.contains("exit code: 0"));

        let fail = reg
            .call("run_command", json!({"command": "echo oops >&2; exit 3"}))
            .await
            .unwrap();
        assert!(fail.is_error);
        assert!(fail.joined_text().contains("exit code: 3"));
        assert!(fail.joined_text().contains("oops"));

        // cwd escape is rejected
        let escape = reg
            .call("run_command", json!({"command": "pwd", "cwd": ".."}))
            .await
            .unwrap();
        assert!(escape.is_error);
    }

    #[tokio::test]
    async fn bounded_output_matches_original_trim_and_truncation() {
        let prefix = "λ".repeat(MAX_OUTPUT_CHARS);
        for suffix in ["", "  \n", "  \nend", "🎯"] {
            let raw = format!("{prefix}{suffix}");
            let result = read_prefix(raw.as_bytes()).await.unwrap();
            assert!(result.chars().count() <= MAX_OUTPUT_CHARS + 1);
            assert_eq!(
                truncate_chars(result.trim_end(), MAX_OUTPUT_CHARS),
                truncate_chars(raw.trim_end(), MAX_OUTPUT_CHARS)
            );
        }
    }

    #[tokio::test]
    async fn kills_timed_out_commands() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Arc::new(Workspace::new(dir.path()).unwrap());
        let reg = ToolRegistry::new();
        register(&reg, ws);
        let start = std::time::Instant::now();
        let res = reg
            .call(
                "run_command",
                json!({"command": "sleep 5", "timeout_secs": 1}),
            )
            .await
            .unwrap();
        assert!(res.is_error);
        assert!(
            res.joined_text().contains("timed out"),
            "{}",
            res.joined_text()
        );
        assert!(start.elapsed() < Duration::from_secs(4));
    }
}
