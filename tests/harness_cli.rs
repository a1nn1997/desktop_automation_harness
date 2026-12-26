//! Tests for the `harness` CLI app: help, interactive shell over pipes, and
//! Linux desktop install/uninstall into temporary XDG directories.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

fn offline_config(dir: &Path) -> std::path::PathBuf {
    let cfg = dir.join("harness.json");
    std::fs::write(
        &cfg,
        serde_json::to_string_pretty(&json!({
            "data_dir": dir.join("data"),
            "freefall": {"enabled": false, "auto_discover": false},
            "harness": {"auto_discover_local": false},
            "agents": {"program": "true", "use_opencode_flags": false}
        }))
        .unwrap(),
    )
    .unwrap();
    cfg
}

#[tokio::test]
async fn help_uses_harness_name_and_lists_app_commands() {
    let out = Command::new(env!("CARGO_BIN_EXE_harness"))
        .arg("--help")
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Usage: harness"), "{stdout}");
    for cmd in [
        "repl",
        "run",
        "models",
        "stats",
        "session",
        "install",
        "uninstall",
        "serve-stdio",
        "serve-http",
        "open-code-plan",
        "doctor",
        "ui",
    ] {
        assert!(stdout.contains(cmd), "help missing `{cmd}`:\n{stdout}");
    }
}

#[tokio::test]
async fn install_and_uninstall_desktop_launcher() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = offline_config(dir.path());
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let bin_dir = dir.path().join("bin");
    let desktop_dir = dir.path().join("applications");
    let icon_dir = dir.path().join("icons");

    let out = Command::new(env!("CARGO_BIN_EXE_harness"))
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
            "install",
        ])
        .arg("--bin-dir")
        .arg(&bin_dir)
        .arg("--desktop-dir")
        .arg(&desktop_dir)
        .arg("--icon-dir")
        .arg(&icon_dir)
        .env("RUST_LOG", "error")
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Installed Ann Harness"), "{stdout}");

    // Binary copied and executable
    let installed_bin = bin_dir.join("harness");
    assert!(installed_bin.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert!(
            std::fs::metadata(&installed_bin)
                .unwrap()
                .permissions()
                .mode()
                & 0o111
                != 0
        );
    }
    let installed_run = Command::new(&installed_bin)
        .arg("--version")
        .output()
        .await
        .unwrap();
    assert!(installed_run.status.success());
    assert!(String::from_utf8_lossy(&installed_run.stdout).contains("harness"));

    // The standalone desktop binary is installed next to `harness` in UI builds.
    let installed_ui = bin_dir.join("harness-ui");
    if cfg!(feature = "ui") {
        assert!(installed_ui.is_file(), "harness-ui should be installed");
        let ui_help = Command::new(&installed_ui)
            .arg("--help")
            .output()
            .await
            .unwrap();
        assert!(ui_help.status.success());
        let help_text = String::from_utf8_lossy(&ui_help.stdout);
        assert!(help_text.contains("Usage: harness-ui"), "{help_text}");
    }

    // Desktop entry points at the installed binary
    let desktop = std::fs::read_to_string(desktop_dir.join("harness.desktop")).unwrap();
    assert!(desktop.contains("Name=Ann Harness\n"), "{desktop}");
    assert!(desktop.contains("Type=Application\n"));
    if cfg!(feature = "ui") {
        assert!(
            desktop.contains(&format!("Exec={} ui\n", installed_bin.display())),
            "{desktop}"
        );
        assert!(desktop.contains("Terminal=false\n"), "{desktop}");
    } else {
        assert!(
            desktop.contains(&format!("Exec={}\n", installed_bin.display())),
            "{desktop}"
        );
        assert!(desktop.contains("Terminal=true\n"), "{desktop}");
    }
    assert!(desktop.contains("Icon=harness\n"));
    assert!(desktop.contains("Categories=Development;IDE;\n"));

    // Icon installed
    let icon = std::fs::read_to_string(icon_dir.join("harness.svg")).unwrap();
    assert!(icon.contains("<svg"));

    // `--terminal` forces a terminal launcher even in a UI build
    let out = Command::new(env!("CARGO_BIN_EXE_harness"))
        .args(["install", "--terminal"])
        .arg("--bin-dir")
        .arg(&bin_dir)
        .arg("--desktop-dir")
        .arg(&desktop_dir)
        .arg("--icon-dir")
        .arg(&icon_dir)
        .env("RUST_LOG", "error")
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let desktop = std::fs::read_to_string(desktop_dir.join("harness.desktop")).unwrap();
    assert!(
        desktop.contains(&format!("Exec={}\n", installed_bin.display())),
        "{desktop}"
    );
    assert!(desktop.contains("Terminal=true\n"), "{desktop}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("Installed Ann Harness"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    // Uninstall removes everything it installed
    let out = Command::new(env!("CARGO_BIN_EXE_harness"))
        .args(["uninstall"])
        .arg("--bin-dir")
        .arg(&bin_dir)
        .arg("--desktop-dir")
        .arg(&desktop_dir)
        .arg("--icon-dir")
        .arg(&icon_dir)
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!installed_bin.exists());
    assert!(!installed_ui.exists());
    assert!(!desktop_dir.join("harness.desktop").exists());
    assert!(!icon_dir.join("harness.svg").exists());
    assert!(String::from_utf8_lossy(&out.stdout).contains("removed"));
}

#[tokio::test]
async fn interactive_cli_works_over_piped_input() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = offline_config(dir.path());
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_harness"))
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
        ])
        .env_remove("DEEPSEEK_API_KEY")
        .env("RUST_LOG", "error")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        let script = concat!(
            "/help\n",
            "/tools\n",
            "/plan Ship the CLI app\n",
            "/call write_file {\"path\":\"repl.txt\",\"content\":\"from repl\"}\n",
            "/call read_file {\"path\":\"missing.txt\"}\n",
            "/agents\n",
            "/tasks\n",
            "/doctor\n",
            "what is the answer\n",
            "/quit\n"
        );
        stdin.write_all(script.as_bytes()).await.unwrap();
        stdin.shutdown().await.unwrap();
    }
    let out = child.wait_with_output().await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        stdout.contains("Ann Harness 0.2.0 — local AI agent harness CLI"),
        "{stdout}"
    );
    assert!(stdout.contains("/call <tool> [json-args]"), "{stdout}");
    assert!(stdout.contains("read_file"), "{stdout}");
    assert!(stdout.contains("open_code_plan"), "{stdout}");
    assert!(
        stdout.contains("Opened code plan: Ship the CLI app"),
        "{stdout}"
    );
    assert!(ws.join("repl.txt").is_file());
    assert_eq!(
        std::fs::read_to_string(ws.join("repl.txt")).unwrap(),
        "from repl"
    );
    assert!(ws.join(".harness/current-plan.json").is_file());
    assert!(
        stdout.contains("error: "),
        "missing read_file should report an error:\n{stdout}"
    );
    assert!(
        stdout.contains("No agent runs in this session."),
        "{stdout}"
    );
    assert!(stdout.contains("No scheduled tasks."), "{stdout}");
    assert!(stdout.contains("\"name\": \"harness\""), "{stdout}");
    assert!(
        stdout.contains("No model provider is configured"),
        "plain text should explain how to configure the model gateway:\n{stdout}"
    );
    assert!(stdout.trim_end().ends_with("bye"), "{stdout}");
}

fn online_config(dir: &Path, base_url: &str) -> std::path::PathBuf {
    let cfg = dir.join("harness-online.json");
    std::fs::write(
        &cfg,
        serde_json::to_string_pretty(&json!({
            "data_dir": dir.join("data"),
            "freefall": {"enabled": false, "auto_discover": false},
            "harness": {
                "base_url": base_url,
                "model": "fake-model",
                "auto_discover_local": false,
                "max_steps": 3
            },
            "agents": {"program": "true", "use_opencode_flags": false}
        }))
        .unwrap(),
    )
    .unwrap();
    cfg
}

async fn read_http_request(stream: &mut TcpStream) -> Option<(String, String, Value)> {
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

async fn send_json_response(stream: &mut TcpStream, value: Value) {
    let body = serde_json::to_string(&value).unwrap();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn send_sse_response(stream: &mut TcpStream, deltas: &[Value]) {
    let mut body = String::new();
    for d in deltas {
        body.push_str(&format!("data: {}\n\n", serde_json::to_string(d).unwrap()));
    }
    body.push_str("data: [DONE]\n\n");
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Minimal OpenAI-compatible fake model: `/models` lists two models and
/// `/chat/completions` streams a deterministic text reply.
async fn start_fake_model() -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let requests_bg = requests.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let requests = requests_bg.clone();
            tokio::spawn(async move {
                let Some((method, path, body)) = read_http_request(&mut stream).await else {
                    return;
                };
                if method == "GET" && path.ends_with("/models") {
                    send_json_response(
                        &mut stream,
                        json!({"object": "list", "data": [{"id": "fake-model"}, {"id": "qwen3.5:4b"}]}),
                    )
                    .await;
                    return;
                }
                if method == "POST" && path.ends_with("/chat/completions") {
                    requests.lock().unwrap().push(body.clone());
                    let stream_mode = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
                    let messages = body
                        .get("messages")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let last_user = messages
                        .iter()
                        .rev()
                        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                        .and_then(|m| m.get("content"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let snippet: String = last_user.chars().take(60).collect();
                    let reply = format!("Fake reply to: {}", snippet.trim());
                    if stream_mode {
                        send_sse_response(
                            &mut stream,
                            &[
                                json!({"choices": [{"delta": {"role": "assistant", "content": reply}}]}),
                                json!({
                                    "choices": [{"delta": {}, "finish_reason": "stop"}],
                                    "usage": {"prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16}
                                }),
                            ],
                        )
                        .await;
                    } else {
                        send_json_response(
                            &mut stream,
                            json!({
                                "choices": [{"message": {"role": "assistant", "content": reply}, "finish_reason": "stop"}],
                                "usage": {"prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16}
                            }),
                        )
                        .await;
                    }
                    return;
                }
                send_json_response(
                    &mut stream,
                    json!({"error": {"message": "unexpected request"}}),
                )
                .await;
            });
        }
    });
    (format!("http://{addr}/v1"), requests)
}

#[tokio::test]
async fn claude_and_opencode_slash_commands_work_in_piped_repl() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = offline_config(dir.path());
    let ws = dir.path().join("ws");
    let extra = dir.path().join("extra");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&extra).unwrap();

    let script = format!(
        concat!(
            "/model\n",
            "/models\n",
            "/context\n",
            "/cost\n",
            "/stats\n",
            "/usage\n",
            "/permissions\n",
            "/mode plan\n",
            "/permissions\n",
            "/mode default\n",
            "/theme\n",
            "/theme light\n",
            "/details off\n",
            "/details\n",
            "/init\n",
            "/memory\n",
            "/memory add Always run tests.\n",
            "/export -\n",
            "/export exported.md\n",
            "/share\n",
            "/timeline\n",
            "/mcp\n",
            "/hooks\n",
            "/modl\n",
            "/model qwen3.5:4b\n",
            "/add-dir {extra}\n",
            "/sandbox\n",
            "/effort\n",
            "/effort high\n",
            "/effort auto\n",
            "/fast\n",
            "/voice\n",
            "/remote-control\n",
            "/goal Ship the CLI\n",
            "/goals\n",
            "/loop 5m check the build\n",
            "/tasks\n",
            "/worktree\n",
            "/stop\n",
            "!echo shell-escape\n",
            "/clear\n",
            "/quit\n"
        ),
        extra = extra.display()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_harness"))
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
        ])
        .env_remove("DEEPSEEK_API_KEY")
        .env("RUST_LOG", "error")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(script.as_bytes()).await.unwrap();
        stdin.shutdown().await.unwrap();
    }
    let out = child.wait_with_output().await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for expected in [
        "Context for session",
        "estimated use",
        "Usage/cost for session",
        "Session statistics:",
        "Token usage for session",
        "permission mode: default",
        "permission mode set to plan",
        "permission mode set to default (plan mode: off)",
        "theme set to light",
        "work details: off",
        "Created",
        "Project memory files loaded into the system prompt:",
        "Added memory note",
        "# Harness session",
        "Share bundle saved locally",
        "event(s) total for session",
        "Harness MCP server:",
        "Hotkeys:",
        "Did you mean `/model`?",
        "Model set to `qwen3.5:4b`",
        "Added directory to workspace access",
        "reasoning effort: auto",
        "reasoning effort set to high",
        "reasoning effort reset to provider default",
        "fast mode: not a separate switch",
        "Voice input is not bundled",
        "Remote control / remote clients:",
        "Created goal",
        "Scheduled recurring loop every 5m",
        "check the build",
        "No turn or background loop is running",
        "shell-escape",
        "Started a new chat",
    ] {
        assert!(
            stdout.contains(expected),
            "missing `{expected}` in output:\n{stdout}"
        );
    }
    assert!(stdout.trim_end().ends_with("bye"), "{stdout}");

    let agents = std::fs::read_to_string(ws.join("AGENTS.md")).unwrap();
    assert!(agents.contains("# AGENTS.md"), "{agents}");
    assert!(agents.contains("Always run tests."), "{agents}");
    let exported = std::fs::read_to_string(ws.join("exported.md")).unwrap();
    assert!(exported.contains("# Harness session"), "{exported}");
    let prefs: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("data/ui.json")).unwrap())
            .unwrap();
    assert_eq!(prefs["theme"], "light", "{prefs}");
    assert_eq!(prefs["work_details"], false, "{prefs}");
}

#[tokio::test]
async fn interactive_cli_applies_opencode_and_claude_flags() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = offline_config(dir.path());
    let ws = dir.path().join("ws");
    let extra = dir.path().join("extra");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&extra).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_harness"))
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
            "--model",
            "qwen3.5:4b",
            "--auto",
            "-s",
            "cli-session-1",
            "--title",
            "CLI Flags",
            "--add-dir",
            extra.to_str().unwrap(),
        ])
        .env_remove("DEEPSEEK_API_KEY")
        .env("RUST_LOG", "error")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(b"/status\n/permissions\n/sandbox\n/quit\n")
            .await
            .unwrap();
        stdin.shutdown().await.unwrap();
    }
    let out = child.wait_with_output().await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Created session cli-session-1"), "{stdout}");
    assert!(stdout.contains("qwen3.5:4b"), "{stdout}");
    assert!(stdout.contains("cli-session-1 — CLI Flags"), "{stdout}");
    assert!(stdout.contains("permission : acceptEdits"), "{stdout}");
    assert!(stdout.contains("plan mode: off"), "{stdout}");
    assert!(stdout.contains(&extra.display().to_string()), "{stdout}");
}

#[tokio::test]
async fn opencode_run_and_claude_print_formats_with_fake_model() {
    let (base_url, requests) = start_fake_model().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = online_config(dir.path(), &base_url);
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let bin = env!("CARGO_BIN_EXE_harness");
    let run = |args: Vec<String>| {
        Command::new(bin)
            .args(args)
            .env_remove("DEEPSEEK_API_KEY")
            .env("RUST_LOG", "error")
            .output()
    };

    // Claude Code `-p` + `--output-format json` via OpenCode `run`.
    let out = run(vec![
        "--config".into(),
        cfg.to_string_lossy().into(),
        "--workspace".into(),
        ws.to_string_lossy().into(),
        "run".into(),
        "--format".into(),
        "json".into(),
        "hello".into(),
        "world".into(),
    ])
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let result: Value =
        serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("bad json {e}: {stdout}"));
    assert_eq!(result["type"], "result", "{result}");
    assert_eq!(result["subtype"], "success", "{result}");
    assert_eq!(result["is_error"], false, "{result}");
    assert_eq!(result["result"], "Fake reply to: hello world", "{result}");
    assert_eq!(result["usage"]["total_tokens"], 16, "{result}");
    assert_eq!(result["usage"]["input_tokens"], 12, "{result}");
    assert_eq!(result["usage"]["output_tokens"], 4, "{result}");
    let first_session = result["session_id"].as_str().unwrap().to_string();
    assert!(first_session.starts_with("ses-"), "{result}");

    // OpenCode `-c` continues the session created by the previous run.
    let out = run(vec![
        "--config".into(),
        cfg.to_string_lossy().into(),
        "--workspace".into(),
        ws.to_string_lossy().into(),
        "run".into(),
        "-c".into(),
        "--format".into(),
        "json".into(),
        "hello".into(),
    ])
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let continued: Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert_eq!(continued["session_id"], first_session, "{continued}");
    // Continued session includes the earlier exchange in the model request.
    let last_body = requests.lock().unwrap().last().cloned().unwrap();
    let body_text = serde_json::to_string(&last_body).unwrap();
    assert!(
        body_text.contains("Fake reply to: hello"),
        "history not continued: {body_text}"
    );

    // Claude Code top-level `-p` with `--output-format stream-json`.
    let out = run(vec![
        "--config".into(),
        cfg.to_string_lossy().into(),
        "--workspace".into(),
        ws.to_string_lossy().into(),
        "-p".into(),
        "hello".into(),
        "--output-format".into(),
        "stream-json".into(),
    ])
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let events: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad event json {e}: {l}")))
        .collect();
    assert_eq!(events.first().unwrap()["type"], "system", "{events:?}");
    assert_eq!(events.first().unwrap()["subtype"], "init", "{events:?}");
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "stream_event" && e["event"]["delta"]["type"] == "text_delta"),
        "{events:?}"
    );
    let final_event = events.last().unwrap();
    assert_eq!(final_event["type"], "result", "{events:?}");
    assert_eq!(final_event["result"], "Fake reply to: hello", "{events:?}");

    // OpenCode `-m/--model` selects the model, including provider-prefixed names.
    let out = run(vec![
        "--config".into(),
        cfg.to_string_lossy().into(),
        "--workspace".into(),
        ws.to_string_lossy().into(),
        "run".into(),
        "-m".into(),
        "qwen3.5:4b".into(),
        "--format".into(),
        "json".into(),
        "hello".into(),
    ])
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let last_body = requests.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last_body["model"], "qwen3.5:4b", "{last_body}");

    // Unknown `-m` models are rejected when the provider reports its list.
    let out = run(vec![
        "--config".into(),
        cfg.to_string_lossy().into(),
        "--workspace".into(),
        ws.to_string_lossy().into(),
        "run".into(),
        "-m".into(),
        "no-such-model".into(),
        "hello".into(),
    ])
    .await
    .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("was not found"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // `-f/--file` attaches file content to the prompt.
    std::fs::write(ws.join("attached.txt"), "attached-marker-content").unwrap();
    let out = run(vec![
        "--config".into(),
        cfg.to_string_lossy().into(),
        "--workspace".into(),
        ws.to_string_lossy().into(),
        "run".into(),
        "-f".into(),
        "attached.txt".into(),
        "--format".into(),
        "json".into(),
        "summarize".into(),
    ])
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let last_body = requests.lock().unwrap().last().cloned().unwrap();
    let body_text = serde_json::to_string(&last_body).unwrap();
    assert!(
        body_text.contains("attached-marker-content"),
        "attachment missing: {body_text}"
    );

    // OpenCode `models` lists provider models with the active one marked.
    let out = run(vec![
        "--config".into(),
        cfg.to_string_lossy().into(),
        "--workspace".into(),
        ws.to_string_lossy().into(),
        "models".into(),
    ])
    .await
    .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("fake-model"), "{stdout}");
    assert!(stdout.contains("qwen3.5:4b"), "{stdout}");

    // `run` without a message is an error.
    let out = run(vec![
        "--config".into(),
        cfg.to_string_lossy().into(),
        "--workspace".into(),
        ws.to_string_lossy().into(),
        "run".into(),
    ])
    .await
    .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("requires a message"));
}

#[tokio::test]
async fn opencode_session_commands_and_named_sessions() {
    let (base_url, _requests) = start_fake_model().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = online_config(dir.path(), &base_url);
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let bin = env!("CARGO_BIN_EXE_harness");
    let run = |args: Vec<String>| {
        Command::new(bin)
            .args(args)
            .env_remove("DEEPSEEK_API_KEY")
            .env("RUST_LOG", "error")
            .output()
    };
    let base = |cfg: &std::path::Path| {
        vec![
            "--config".to_string(),
            cfg.to_string_lossy().into(),
            "--workspace".to_string(),
            ws.to_string_lossy().into(),
        ]
    };

    // OpenCode `-s <id>` creates a session with that ID; `--title` names it.
    let mut args = base(&cfg);
    args.extend([
        "run".into(),
        "-s".into(),
        "test-session-1".into(),
        "--title".into(),
        "Named Session".into(),
        "--format".into(),
        "json".into(),
        "hello".into(),
    ]);
    let out = run(args).await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result: Value = serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert_eq!(result["session_id"], "test-session-1", "{result}");

    // OpenCode `session list --json`.
    let mut args = base(&cfg);
    args.extend(["session".into(), "list".into(), "--json".into()]);
    let out = run(args).await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows: Value = serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "test-session-1")
        .unwrap_or_else(|| panic!("session missing from list: {rows}"));
    assert_eq!(row["title"], "Named Session", "{row}");

    // OpenCode `session export <id> -o file`.
    let export_path = dir.path().join("exported-session.json");
    let mut args = base(&cfg);
    args.extend([
        "session".into(),
        "export".into(),
        "test-session-1".into(),
        "-o".into(),
        export_path.to_string_lossy().into(),
    ]);
    let out = run(args).await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let exported: Value =
        serde_json::from_str(&std::fs::read_to_string(&export_path).unwrap()).unwrap();
    assert_eq!(exported["id"], "test-session-1", "{exported}");
    assert!(
        !exported["messages"].as_array().unwrap().is_empty(),
        "{exported}"
    );

    // OpenCode `session import <file>` into a different data dir.
    let cfg2 = dir.path().join("harness-online-2.json");
    std::fs::write(
        &cfg2,
        serde_json::to_string_pretty(&json!({
            "data_dir": dir.path().join("data2"),
            "freefall": {"enabled": false, "auto_discover": false},
            "harness": {"base_url": base_url, "model": "fake-model", "auto_discover_local": false},
            "agents": {"program": "true", "use_opencode_flags": false}
        }))
        .unwrap(),
    )
    .unwrap();
    let mut args = base(&cfg2);
    args.extend([
        "session".into(),
        "import".into(),
        export_path.to_string_lossy().into(),
    ]);
    let out = run(args).await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("Imported session test-session-1"));
    let mut args = base(&cfg2);
    args.extend(["session".into(), "export".into(), "test-session-1".into()]);
    let out = run(args).await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let imported: Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert_eq!(
        imported["messages"].as_array().unwrap().len(),
        exported["messages"].as_array().unwrap().len(),
        "{imported}"
    );

    // OpenCode `session delete <id>`.
    let mut args = base(&cfg);
    args.extend(["session".into(), "delete".into(), "test-session-1".into()]);
    let out = run(args).await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("Deleted session test-session-1"));
    let mut args = base(&cfg);
    args.extend(["session".into(), "list".into(), "--json".into()]);
    let out = run(args).await.unwrap();
    let rows: Value = serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    assert!(
        !rows
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "test-session-1"),
        "{rows}"
    );
}

#[tokio::test]
async fn management_tools_sync_custom_tools_presets_and_connectors() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = offline_config(dir.path());
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_harness"))
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
        ])
        .env_remove("DEEPSEEK_API_KEY")
        .env("RUST_LOG", "error")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        let script = concat!(
            "/call custom_tool_manager {\"action\":\"create\",\"name\":\"greet_cli\",\"description\":\"Greet a user\",\"command\":\"echo hi $HARNESS_ARG_NAME\",\"input_schema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\"}}}}\n",
            "/call greet_cli {\"name\":\"Ada\"}\n",
            "/call custom_tool_manager {\"action\":\"disable\",\"name\":\"greet_cli\"}\n",
            "/call greet_cli {\"name\":\"Ada\"}\n",
            "/call custom_tool_manager {\"action\":\"enable\",\"name\":\"greet_cli\"}\n",
            "/call agent_preset {\"action\":\"create\",\"name\":\"CLI Preset\",\"description\":\"test\",\"model\":\"qwen3.5:4b\",\"permission\":\"Read Only\",\"system_prompt\":\"Be brief.\"}\n",
            "/call agent_preset {\"action\":\"set_active\",\"id\":\"CLI Preset\"}\n",
            "/call mcp_connector {\"action\":\"add\",\"name\":\"demo-http\",\"transport\":\"http\",\"url\":\"http://127.0.0.1:9/mcp\",\"token\":\"secret\",\"enabled\":false}\n",
            "/call mcp_connector {\"action\":\"list\"}\n",
            "/mcp\n",
            "/quit\n"
        );
        stdin.write_all(script.as_bytes()).await.unwrap();
        stdin.shutdown().await.unwrap();
    }
    let out = child.wait_with_output().await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("hi Ada"), "{stdout}");
    assert!(
        stdout.contains("Unknown tool: greet_cli"),
        "disabled custom tool should be unregistered:\n{stdout}"
    );
    assert!(stdout.contains("CLI Preset"), "{stdout}");
    assert!(stdout.contains("demo-http"), "{stdout}");
    assert!(stdout.contains("connectors : 1 configured"), "{stdout}");
    assert!(stdout.contains("demo-http [http] disabled"), "{stdout}");

    let data = dir.path().join("data");
    let custom: Value =
        serde_json::from_str(&std::fs::read_to_string(data.join("custom_tools.json")).unwrap())
            .unwrap();
    assert_eq!(custom["tools"][0]["name"], "greet_cli", "{custom}");
    assert_eq!(custom["tools"][0]["enabled"], true, "{custom}");
    let presets: Value =
        serde_json::from_str(&std::fs::read_to_string(data.join("agent_presets.json")).unwrap())
            .unwrap();
    assert!(
        presets["presets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "CLI Preset"),
        "{presets}"
    );
    assert!(
        presets["presets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "CLI Preset" && p["permission"] == "Read Only"),
        "{presets}"
    );
    let connectors: Value =
        serde_json::from_str(&std::fs::read_to_string(data.join("connectors.json")).unwrap())
            .unwrap();
    assert_eq!(
        connectors["connectors"][0]["name"], "demo-http",
        "{connectors}"
    );
}

#[tokio::test]
async fn projects_work_design_and_cowork_management_tools() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = offline_config(dir.path());
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_harness"))
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
        ])
        .env_remove("DEEPSEEK_API_KEY")
        .env("RUST_LOG", "error")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        let script = concat!(
            "/call project_manager {\"action\":\"create\",\"name\":\"CLI Project\",\"description\":\"test project\",\"instructions\":\"Be concise.\"}\n",
            "/call project_manager {\"action\":\"add_file\",\"id\":\"CLI Project\",\"name\":\"notes.md\",\"content\":\"hello project\"}\n",
            "/call project_manager {\"action\":\"context\",\"id\":\"CLI Project\"}\n",
            "/call work_manager {\"action\":\"create\",\"title\":\"CLI Task\",\"description\":\"do the thing\",\"status\":\"backlog\",\"priority\":\"high\",\"project_id\":\"CLI Project\"}\n",
            "/call work_manager {\"action\":\"counts\"}\n",
            "/call design_manager {\"action\":\"create\",\"title\":\"CLI Design\",\"brief\":\"test brief\",\"kind\":\"landing\",\"style\":\"dark\",\"accent\":\"#2563eb\"}\n",
            "/call cowork_manager {\"action\":\"apps\"}\n",
            "/quit\n"
        );
        stdin.write_all(script.as_bytes()).await.unwrap();
        stdin.shutdown().await.unwrap();
    }
    let out = child.wait_with_output().await.unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("CLI Project"), "{stdout}");
    assert!(stdout.contains("hello project"), "{stdout}");
    assert!(stdout.contains("Be concise."), "{stdout}");
    assert!(stdout.contains("CLI Task"), "{stdout}");
    assert!(stdout.contains("\"backlog\": 1"), "{stdout}");
    assert!(stdout.contains("CLI Design"), "{stdout}");
    assert!(stdout.contains("automation"), "{stdout}");

    let data = dir.path().join("data");
    let projects: Value =
        serde_json::from_str(&std::fs::read_to_string(data.join("projects.json")).unwrap())
            .unwrap();
    assert_eq!(projects["projects"][0]["name"], "CLI Project", "{projects}");
    let work: Value =
        serde_json::from_str(&std::fs::read_to_string(data.join("work.json")).unwrap()).unwrap();
    assert_eq!(work["items"][0]["title"], "CLI Task", "{work}");
    assert_eq!(work["items"][0]["project_id"], "CLI Project", "{work}");
    let designs: Value =
        serde_json::from_str(&std::fs::read_to_string(data.join("designs.json")).unwrap()).unwrap();
    let design_id = designs["designs"][0]["id"].as_str().unwrap().to_string();
    assert!(ws
        .join(".ann/designs")
        .join(design_id)
        .join("index.html")
        .is_file());
}
