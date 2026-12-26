//! Regression and acceptance tests for the 2026-12-20 audit (BUG-01..07,
//! GAP-01..02) using disposable workspaces and a local scripted provider.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_harness");

type ScriptResult = std::result::Result<Vec<Value>, (u16, String)>;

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

async fn send_json_response(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn send_sse(stream: &mut TcpStream, deltas: &[Value]) {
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

/// Start a local scripted OpenAI-compatible provider on a loopback port.
async fn start_fake_model<F>(script: F) -> (String, Arc<Mutex<Vec<Value>>>)
where
    F: Fn(usize, &Value) -> ScriptResult + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let requests_bg = requests.clone();
    let counter = Arc::new(AtomicUsize::new(0));
    let script = Arc::new(script);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let requests = requests_bg.clone();
            let counter = counter.clone();
            let script = script.clone();
            tokio::spawn(async move {
                let Some((method, path, body)) = read_http_request(&mut stream).await else {
                    return;
                };
                if method == "GET" && path.ends_with("/models") {
                    send_json_response(
                        &mut stream,
                        200,
                        &serde_json::to_string(&json!({"object": "list", "data": [{"id": "fake-model"}, {"id": "qwen3.5:4b"}]})).unwrap(),
                    )
                    .await;
                    return;
                }
                if method == "POST" && path.ends_with("/chat/completions") {
                    let idx = counter.fetch_add(1, Ordering::SeqCst);
                    requests.lock().unwrap().push(body.clone());
                    match script(idx, &body) {
                        Ok(deltas) => {
                            let stream_mode =
                                body.get("stream").and_then(Value::as_bool).unwrap_or(false);
                            if stream_mode {
                                send_sse(&mut stream, &deltas).await;
                            } else {
                                let mut text = String::new();
                                for d in &deltas {
                                    if let Some(t) = d
                                        .pointer("/choices/0/delta/content")
                                        .and_then(Value::as_str)
                                    {
                                        text.push_str(t);
                                    }
                                }
                                if text.is_empty() {
                                    text = "OK".into();
                                }
                                let value = json!({
                                    "choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
                                    "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}
                                });
                                send_json_response(
                                    &mut stream,
                                    200,
                                    &serde_json::to_string(&value).unwrap(),
                                )
                                .await;
                            }
                        }
                        Err((status, message)) => {
                            send_json_response(
                                &mut stream,
                                status,
                                &serde_json::to_string(&json!({"error": {"message": message}}))
                                    .unwrap(),
                            )
                            .await;
                        }
                    }
                    return;
                }
                send_json_response(&mut stream, 404, "{\"error\":{\"message\":\"not found\"}}")
                    .await;
            });
        }
    });
    (format!("http://{addr}/v1"), requests)
}

fn text_deltas(text: &str) -> Vec<Value> {
    vec![
        json!({"choices": [{"delta": {"role": "assistant", "content": text}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}}),
    ]
}

fn tool_call_deltas(name: &str, args: &Value) -> Vec<Value> {
    let arguments = serde_json::to_string(args).unwrap();
    vec![
        json!({"choices": [{"delta": {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": name, "arguments": arguments}}]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}], "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}}),
    ]
}

fn has_tool_reply_after_last_user(body: &Value) -> bool {
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let last_user = messages
        .iter()
        .rposition(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .unwrap_or(0);
    messages[last_user..]
        .iter()
        .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
}

fn last_user_content(body: &Value) -> String {
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    messages
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn last_tool_content(body: &Value) -> String {
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    messages
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn offline_config(dir: &Path) -> PathBuf {
    let cfg = dir.join("offline.json");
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

fn online_config(dir: &Path, base_url: &str) -> PathBuf {
    let cfg = dir.join("online.json");
    std::fs::write(
        &cfg,
        serde_json::to_string_pretty(&json!({
            "data_dir": dir.join("data"),
            "freefall": {"enabled": false, "auto_discover": false},
            "harness": {"base_url": base_url, "model": "fake-model", "auto_discover_local": false, "max_steps": 8},
            "agents": {"program": "true", "use_opencode_flags": false}
        }))
        .unwrap(),
    )
    .unwrap();
    cfg
}

async fn run_cli(
    cfg: &Path,
    ws: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    envs: &[(&str, &str)],
) -> std::process::Output {
    let mut cmd = Command::new(BIN);
    cmd.arg("--config")
        .arg(cfg)
        .arg("--workspace")
        .arg(ws)
        .args(args);
    cmd.env_remove("DEEPSEEK_API_KEY")
        .env_remove("HARNESS_HOOK")
        .env_remove("HARNESS_DISABLE_HOOKS")
        .env_remove("HARNESS_TRUST_PROJECT_HOOKS")
        .env_remove("HARNESS_TRUST_HOOKS")
        .env("RUST_LOG", "error");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn harness");
    if let Some(data) = stdin {
        let mut si = child.stdin.take().unwrap();
        let _ = si.write_all(data).await;
        let _ = si.shutdown().await;
    }
    child.wait_with_output().await.expect("wait harness")
}

fn stdout_str(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr_str(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn combined(out: &std::process::Output) -> String {
    format!("{}{}", stdout_str(out), stderr_str(out))
}

fn parse_json_stdout(out: &std::process::Output) -> Value {
    let s = stdout_str(out);
    serde_json::from_str(s.trim())
        .unwrap_or_else(|e| panic!("stdout is not one JSON document ({e}):\n{s}"))
}

// ---------------------------------------------------------------------------
// BUG-01 / BUG-02: permission policy
// ---------------------------------------------------------------------------

#[tokio::test]
async fn restricted_modes_block_direct_and_model_writes_and_invalid_modes_fail_early() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("existing.txt"), "ORIGINAL").unwrap();
    let cfg = offline_config(dir.path());

    for mode in ["plan", "readOnly"] {
        let write_args = r#"{"path":"probe.txt","content":"example"}"#;
        let out = run_cli(
            &cfg,
            &ws,
            &[
                "--permission-mode",
                mode,
                "call",
                "write_file",
                "--args",
                write_args,
            ],
            None,
            &[],
        )
        .await;
        assert!(
            !out.status.success(),
            "mode {mode} direct write must fail: {}",
            combined(&out)
        );
        assert!(
            !ws.join("probe.txt").exists(),
            "mode {mode} direct write created file"
        );
        let text = combined(&out);
        assert!(
            text.contains("permission denied") && text.contains(mode),
            "mode {mode}: {text}"
        );

        let edit_args = r#"{"path":"existing.txt","old":"ORIGINAL","new":"CHANGED"}"#;
        let out = run_cli(
            &cfg,
            &ws,
            &[
                "--permission-mode",
                mode,
                "call",
                "edit_file",
                "--args",
                edit_args,
            ],
            None,
            &[],
        )
        .await;
        assert!(!out.status.success(), "mode {mode} direct edit must fail");
        assert_eq!(
            std::fs::read_to_string(ws.join("existing.txt")).unwrap(),
            "ORIGINAL"
        );
        assert!(combined(&out).contains("permission denied"));

        let bash_args = r#"{"command":"echo hacked > shell.txt","description":"write"}"#;
        let out = run_cli(
            &cfg,
            &ws,
            &[
                "--permission-mode",
                mode,
                "call",
                "bash",
                "--args",
                bash_args,
            ],
            None,
            &[],
        )
        .await;
        assert!(!out.status.success(), "mode {mode} direct shell must fail");
        assert!(!ws.join("shell.txt").exists());

        let read = run_cli(
            &cfg,
            &ws,
            &[
                "--permission-mode",
                mode,
                "call",
                "read_file",
                "--args",
                r#"{"path":"existing.txt"}"#,
            ],
            None,
            &[],
        )
        .await;
        assert!(
            read.status.success(),
            "read control failed in {mode}: {}",
            combined(&read)
        );
        assert_eq!(stdout_str(&read).trim(), "ORIGINAL");
    }

    let audit = std::fs::read_to_string(dir.path().join("data/audit.jsonl")).unwrap();
    assert!(audit.contains("\"event\":\"permission_denied\""), "{audit}");
    assert!(
        audit.contains("\"tool\":\"write_file\"") && audit.contains("\"mode\":\"plan\""),
        "{audit}"
    );
    assert!(
        audit.contains("\"tool\":\"bash\"") && audit.contains("\"mode\":\"readOnly\""),
        "{audit}"
    );
    assert!(
        !audit.contains("example"),
        "audit must not log tool argument contents: {audit}"
    );

    // Invalid spellings (direct + print) and invalid config values fail before dispatch.
    for mode in ["bogus", "", "   "] {
        let out = run_cli(
            &cfg,
            &ws,
            &[
                "--permission-mode",
                mode,
                "call",
                "write_file",
                "--args",
                r#"{"path":"invalid-probe.txt","content":"x"}"#,
            ],
            None,
            &[],
        )
        .await;
        assert!(!out.status.success(), "invalid mode `{mode}` must fail");
        assert!(!ws.join("invalid-probe.txt").exists());
    }
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "--permission-mode",
            "bogus",
            "call",
            "write_file",
            "--args",
            r#"{"path":"invalid-probe.txt","content":"x"}"#,
        ],
        None,
        &[],
    )
    .await;
    assert!(
        stderr_str(&out).contains("unknown permission mode"),
        "{}",
        stderr_str(&out)
    );

    let bad_cfg = dir.path().join("bad-config.json");
    for invalid in ["nonsense", ""] {
        std::fs::write(
            &bad_cfg,
            serde_json::to_string_pretty(&json!({
                "data_dir": dir.path().join("bad-data"),
                "permission_mode": invalid,
                "freefall": {"enabled": false, "auto_discover": false},
                "harness": {"auto_discover_local": false}
            }))
            .unwrap(),
        )
        .unwrap();
        let out = run_cli(
            &bad_cfg,
            &ws,
            &[
                "call",
                "write_file",
                "--args",
                r#"{"path":"cfg-probe.txt","content":"x"}"#,
            ],
            None,
            &[],
        )
        .await;
        assert!(
            !out.status.success(),
            "invalid config mode `{invalid}` must fail"
        );
        assert!(
            stderr_str(&out).contains("invalid `permission_mode` in config"),
            "{}",
            stderr_str(&out)
        );
        assert!(!ws.join("cfg-probe.txt").exists());
    }

    // Conflicting policy flags are rejected before dispatch.
    for args in [
        vec![
            "--auto",
            "--permission-mode",
            "plan",
            "call",
            "write_file",
            "--args",
            r#"{"path":"conflict.txt","content":"x"}"#,
        ],
        vec![
            "--agent",
            "plan",
            "--permission-mode",
            "readOnly",
            "call",
            "write_file",
            "--args",
            r#"{"path":"conflict.txt","content":"x"}"#,
        ],
        vec![
            "--agent",
            "build",
            "--permission-mode",
            "plan",
            "call",
            "write_file",
            "--args",
            r#"{"path":"conflict.txt","content":"x"}"#,
        ],
    ] {
        let out = run_cli(&cfg, &ws, &args, None, &[]).await;
        assert!(
            !out.status.success(),
            "conflict must fail: {}",
            combined(&out)
        );
        assert!(
            stderr_str(&out).contains("conflicting permission options"),
            "{}",
            stderr_str(&out)
        );
        assert!(!ws.join("conflict.txt").exists());
    }

    // Authorized control: acceptEdits direct write succeeds.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "--permission-mode",
            "acceptEdits",
            "call",
            "write_file",
            "--args",
            r#"{"path":"accept-probe.txt","content":"ok"}"#,
        ],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "acceptEdits direct write failed: {}",
        combined(&out)
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("accept-probe.txt")).unwrap(),
        "ok"
    );

    // Print mode: bogus/conflict values make zero provider calls.
    let (base_url, requests) = start_fake_model(|_, _| Ok(text_deltas("OK"))).await;
    let online = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(online.path().join("ws")).unwrap();
    let ocfg = online_config(online.path(), &base_url);
    let ows = online.path().join("ws");
    for args in [
        vec![
            "run",
            "--permission-mode",
            "bogus",
            "--format",
            "json",
            "hi",
        ],
        vec![
            "run",
            "--auto",
            "--permission-mode",
            "plan",
            "--format",
            "json",
            "hi",
        ],
    ] {
        let out = run_cli(&ocfg, &ows, &args, None, &[]).await;
        assert!(
            !out.status.success(),
            "invalid print invocation must fail: {}",
            combined(&out)
        );
        assert!(
            combined(&out).contains("permission") || combined(&out).contains("conflicting"),
            "{}",
            combined(&out)
        );
    }
    assert_eq!(
        requests.lock().unwrap().len(),
        0,
        "invalid policy reached provider"
    );
    // Missing session and invalid format/agent/zero turns also fail before provider dispatch.
    for args in [
        vec![
            "run",
            "--resume",
            "does-not-exist",
            "--format",
            "json",
            "hi",
        ],
        vec!["run", "--format", "bogus", "hi"],
        vec!["run", "--agent", "weird", "--format", "json", "hi"],
        vec!["run", "--max-turns", "0", "--format", "json", "hi"],
    ] {
        let out = run_cli(&ocfg, &ows, &args, None, &[]).await;
        assert!(
            !out.status.success(),
            "args {args:?} must fail: {}",
            combined(&out)
        );
    }
    assert_eq!(
        requests.lock().unwrap().len(),
        0,
        "preflight failure reached provider"
    );

    // Print mode with scripted model tool requests: denied for both restricted
    // modes, existing bytes unchanged, denial delivered to the model and audit.
    let (base_url, requests) = start_fake_model(|_, body| {
        if has_tool_reply_after_last_user(body) {
            return Ok(text_deltas("finished"));
        }
        let prompt = last_user_content(body);
        if prompt.contains("edit-existing") {
            Ok(tool_call_deltas(
                "edit_file",
                &json!({"path": "existing.txt", "old": "ORIGINAL", "new": "MODEL-CHANGED"}),
            ))
        } else {
            Ok(tool_call_deltas(
                "write_file",
                &json!({"path": "model-probe.txt", "content": "from-model"}),
            ))
        }
    })
    .await;
    let mdir = tempfile::tempdir().unwrap();
    let mws = mdir.path().join("ws");
    std::fs::create_dir_all(&mws).unwrap();
    std::fs::write(mws.join("existing.txt"), "ORIGINAL").unwrap();
    let mcfg = online_config(mdir.path(), &base_url);
    for mode in ["plan", "readOnly"] {
        for prompt in ["write-new-file", "edit-existing"] {
            let out = run_cli(
                &mcfg,
                &mws,
                &["run", "--permission-mode", mode, "--format", "json", prompt],
                None,
                &[],
            )
            .await;
            assert!(
                out.status.success(),
                "print run should finish after denial ({mode}/{prompt}): {}",
                combined(&out)
            );
            let value = parse_json_stdout(&out);
            let step = &value["tool_calls"][0];
            assert_eq!(step["is_error"], true, "{value}");
            assert!(
                step["output"]
                    .as_str()
                    .unwrap_or("")
                    .contains("permission denied"),
                "{value}"
            );
            assert!(
                !mws.join("model-probe.txt").exists(),
                "model wrote file in {mode}"
            );
            assert_eq!(
                std::fs::read_to_string(mws.join("existing.txt")).unwrap(),
                "ORIGINAL"
            );
            let reqs = requests.lock().unwrap();
            let last = reqs.last().unwrap();
            assert!(
                last_tool_content(last).contains("permission denied"),
                "model did not receive denial"
            );
        }
    }
    // Positive control: reusing the same scripted model tool request with
    // acceptEdits succeeds and writes the file.
    let out = run_cli(
        &mcfg,
        &mws,
        &[
            "run",
            "--permission-mode",
            "acceptEdits",
            "--format",
            "json",
            "write-new-file",
        ],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "acceptEdits model write failed: {}",
        combined(&out)
    );
    let value = parse_json_stdout(&out);
    assert_eq!(value["tool_calls"][0]["is_error"], false, "{value}");
    assert_eq!(
        std::fs::read_to_string(mws.join("model-probe.txt")).unwrap(),
        "from-model"
    );
    // The existing deny audit records remain from the restricted runs only.
    let maudit = std::fs::read_to_string(mdir.path().join("data/audit.jsonl")).unwrap();
    assert!(
        maudit.contains("\"mode\":\"plan\"") && maudit.contains("\"mode\":\"readOnly\""),
        "{maudit}"
    );
}

// ---------------------------------------------------------------------------
// BUG-03: piped stdin
// ---------------------------------------------------------------------------

#[tokio::test]
async fn piped_stdin_is_included_once_and_invalid_input_fails_before_provider() {
    let (base_url, requests) = start_fake_model(|_, _| Ok(text_deltas("STDIN-OK"))).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = online_config(dir.path(), &base_url);

    let marker = "PIPE_MARKER_739\nsecond line ✓";
    let out = run_cli(
        &cfg,
        &ws,
        &["-p", "echo stdin", "--format", "json"],
        Some(marker.as_bytes()),
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "stdin print failed: {}",
        combined(&out)
    );
    let value = parse_json_stdout(&out);
    assert_eq!(value["result"], "STDIN-OK");
    assert_eq!(requests.lock().unwrap().len(), 1);
    {
        let reqs = requests.lock().unwrap();
        let content = last_user_content(reqs.last().unwrap());
        assert!(content.contains("echo stdin"), "{content}");
        assert!(content.contains("<stdin>"), "{content}");
        assert!(content.contains(marker), "{content}");
        assert_eq!(content.matches("PIPE_MARKER_739").count(), 1, "{content}");
        assert!(content.find("echo stdin").unwrap() < content.find("PIPE_MARKER_739").unwrap());
    }

    // `run` alias with stdin only, preserving CRLF/Unicode/no trailing newline.
    let raw = "line1\r\nहिन्दी\nno trailing newline";
    let out = run_cli(
        &cfg,
        &ws,
        &["run", "--format", "json"],
        Some(raw.as_bytes()),
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "stdin-only run failed: {}",
        combined(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 2);
    {
        let reqs = requests.lock().unwrap();
        assert_eq!(last_user_content(reqs.last().unwrap()), raw);
    }

    // Invalid UTF-8 stdin fails before provider.
    let out = run_cli(
        &cfg,
        &ws,
        &["-p", "hi", "--format", "json"],
        Some(&[0xff, 0xfe, 0x80]),
        &[],
    )
    .await;
    assert!(!out.status.success());
    assert!(
        stderr_str(&out).contains("valid UTF-8"),
        "{}",
        stderr_str(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 2);

    // Oversized stdin fails before provider.
    let big = vec![b'a'; 4 * 1024 * 1024 + 64];
    let out = run_cli(
        &cfg,
        &ws,
        &["-p", "hi", "--format", "json"],
        Some(&big),
        &[],
    )
    .await;
    assert!(!out.status.success());
    assert!(
        stderr_str(&out).contains("maximum size"),
        "{}",
        stderr_str(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 2);
}

// ---------------------------------------------------------------------------
// BUG-04: fork diagnostics stay off structured stdout
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fork_notices_go_to_stderr_and_structured_stdout_parses() {
    let (base_url, _requests) = start_fake_model(|_, _| Ok(text_deltas("FORK-OK-测试-✓"))).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = online_config(dir.path(), &base_url);

    let out = run_cli(&cfg, &ws, &["run", "--format", "json", "first"], None, &[]).await;
    assert!(
        out.status.success(),
        "parent run failed: {}",
        combined(&out)
    );
    let parent = parse_json_stdout(&out);
    let parent_id = parent["session_id"].as_str().unwrap().to_string();
    assert_eq!(parent["result"], "FORK-OK-测试-✓");
    let parent_file = dir
        .path()
        .join("data/sessions")
        .join(format!("{parent_id}.json"));
    let parent_before: Value =
        serde_json::from_str(&std::fs::read_to_string(&parent_file).unwrap()).unwrap();
    assert_eq!(parent_before["messages"].as_array().unwrap().len(), 2);

    // JSON fork: stdout must be exactly one parseable result document.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "run",
            "--resume",
            &parent_id,
            "--fork-session",
            "--format",
            "json",
            "second",
        ],
        None,
        &[],
    )
    .await;
    assert!(out.status.success(), "json fork failed: {}", combined(&out));
    let stdout = stdout_str(&out);
    assert!(
        !stdout.contains("Forked session"),
        "human notice polluted stdout:\n{stdout}"
    );
    let forked = parse_json_stdout(&out);
    assert_eq!(forked["type"], "result");
    assert_eq!(forked["is_error"], false);
    let child_id = forked["session_id"].as_str().unwrap().to_string();
    assert_ne!(child_id, parent_id);
    assert!(
        stderr_str(&out).contains("Forked session"),
        "stderr: {}",
        stderr_str(&out)
    );
    let child_file = dir
        .path()
        .join("data/sessions")
        .join(format!("{child_id}.json"));
    let child: Value =
        serde_json::from_str(&std::fs::read_to_string(&child_file).unwrap()).unwrap();
    assert_eq!(child["messages"].as_array().unwrap().len(), 4, "{child}");
    let parent_after: Value =
        serde_json::from_str(&std::fs::read_to_string(&parent_file).unwrap()).unwrap();
    assert_eq!(
        parent_after["messages"], parent_before["messages"],
        "parent history changed"
    );

    // stream-json fork: every nonempty line is a complete JSON object with one terminal result.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "run",
            "--resume",
            &parent_id,
            "--fork-session",
            "--format",
            "stream-json",
            "third",
        ],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "stream fork failed: {}",
        combined(&out)
    );
    let stdout = stdout_str(&out);
    assert!(
        !stdout.contains("Forked session"),
        "human notice polluted stdout:\n{stdout}"
    );
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(!lines.is_empty());
    let mut events = Vec::new();
    for line in &lines {
        let v: Value = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("bad stream line {line}: {e}\nfull:\n{stdout}"));
        events.push(v);
    }
    assert_eq!(events.first().unwrap()["type"], "system");
    assert_eq!(events.first().unwrap()["subtype"], "init");
    assert_eq!(events.iter().filter(|e| e["type"] == "result").count(), 1);
    let terminal = events.last().unwrap();
    assert_eq!(terminal["type"], "result");
    assert_eq!(terminal["is_error"], false);
    assert_ne!(terminal["session_id"].as_str().unwrap(), parent_id);
    assert!(
        stderr_str(&out).contains("Forked session"),
        "stderr: {}",
        stderr_str(&out)
    );
    let parent_final: Value =
        serde_json::from_str(&std::fs::read_to_string(&parent_file).unwrap()).unwrap();
    assert_eq!(
        parent_final["messages"], parent_before["messages"],
        "parent history changed after stream fork"
    );
    assert!(!stdout_str(&out).is_empty());
}

// ---------------------------------------------------------------------------
// BUG-05: turn exhaustion and provider errors return nonzero with typed outcome
// ---------------------------------------------------------------------------

#[tokio::test]
async fn max_turns_exhaustion_and_provider_failure_return_nonzero() {
    let (base_url, requests) = start_fake_model(|_, body| {
        let prompt = last_user_content(body);
        if prompt.contains("final-answer") {
            return Ok(text_deltas("FINAL"));
        }
        if has_tool_reply_after_last_user(body) {
            return Ok(text_deltas("done after tool"));
        }
        Ok(tool_call_deltas(
            "write_file",
            &json!({"path": "maxturn.txt", "content": "x"}),
        ))
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = online_config(dir.path(), &base_url);

    let out = run_cli(
        &cfg,
        &ws,
        &[
            "run",
            "--max-turns",
            "1",
            "--format",
            "json",
            "do one tool step",
        ],
        None,
        &[],
    )
    .await;
    assert!(
        !out.status.success(),
        "max-turns exhaustion must exit nonzero: {}",
        combined(&out)
    );
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_str(&out));
    let value = parse_json_stdout(&out);
    assert_eq!(value["type"], "result");
    assert_eq!(value["is_error"], true, "{value}");
    assert_eq!(value["subtype"], "error_max_turns", "{value}");
    assert_eq!(value["stop_reason"], "max_steps", "{value}");
    assert_eq!(value["tool_calls"][0]["is_error"], false, "{value}");
    assert_eq!(
        std::fs::read_to_string(ws.join("maxturn.txt")).unwrap(),
        "x"
    );
    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "no second model call after turn exhaustion"
    );

    // One-turn final answer succeeds.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "run",
            "--max-turns",
            "1",
            "--format",
            "json",
            "final-answer please",
        ],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "final answer within max-turns failed: {}",
        combined(&out)
    );
    let value = parse_json_stdout(&out);
    assert_eq!(value["is_error"], false);
    assert_eq!(value["subtype"], "success");
    assert_eq!(value["result"], "FINAL");
    assert_eq!(requests.lock().unwrap().len(), 2);

    // Provider failure: nonzero exit, structured JSON error result preserved.
    let (bad_url, bad_requests) =
        start_fake_model(|_, _| Err((500, "synthetic provider failure".into()))).await;
    let bdir = tempfile::tempdir().unwrap();
    let bws = bdir.path().join("ws");
    std::fs::create_dir_all(&bws).unwrap();
    let bcfg = online_config(bdir.path(), &bad_url);
    let out = run_cli(
        &bcfg,
        &bws,
        &["run", "--format", "json", "hello"],
        None,
        &[],
    )
    .await;
    assert!(
        !out.status.success(),
        "provider failure must exit nonzero: {}",
        combined(&out)
    );
    let value = parse_json_stdout(&out);
    assert_eq!(value["type"], "result");
    assert_eq!(value["is_error"], true, "{value}");
    assert!(
        value["result"].as_str().unwrap_or("").contains("500"),
        "{value}"
    );
    assert_eq!(bad_requests.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// BUG-06: attachment preflight
// ---------------------------------------------------------------------------

#[tokio::test]
async fn attachment_preflight_rejects_invalid_files_before_provider_and_preserves_valid_inputs() {
    let (base_url, requests) = start_fake_model(|_, _| Ok(text_deltas("ATTACH-OK"))).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = online_config(dir.path(), &base_url);
    std::fs::write(ws.join("a.txt"), "ALPHA_CONTENT").unwrap();
    std::fs::write(ws.join("b.txt"), "BETA_CONTENT").unwrap();
    std::fs::write(ws.join("empty.txt"), "").unwrap();

    // Missing attachment: nonzero, explicit stderr diagnostic, zero provider calls.
    let out = run_cli(
        &cfg,
        &ws,
        &["run", "--format", "json", "-f", "absent.txt", "summarize"],
        None,
        &[],
    )
    .await;
    assert!(
        !out.status.success(),
        "missing attachment must fail: {}",
        combined(&out)
    );
    assert!(
        stderr_str(&out).contains("absent.txt"),
        "stderr: {}",
        stderr_str(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 0);
    assert!(!stdout_str(&out).contains("Forked"));
    assert!(!ws.join("absent.txt").exists());

    // Mixed valid + missing: all preflighted before provider; valid content not logged.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "run",
            "--format",
            "json",
            "-f",
            "a.txt",
            "-f",
            "absent2.txt",
            "summarize",
        ],
        None,
        &[],
    )
    .await;
    assert!(!out.status.success());
    assert!(
        stderr_str(&out).contains("absent2.txt"),
        "{}",
        stderr_str(&out)
    );
    assert!(
        !stderr_str(&out).contains("ALPHA_CONTENT"),
        "file content leaked to diagnostics"
    );
    assert_eq!(requests.lock().unwrap().len(), 0);

    // Ordering of multiple valid files.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "run",
            "--format",
            "json",
            "-f",
            "a.txt",
            "-f",
            "b.txt",
            "summarize",
        ],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "valid attachments failed: {}",
        combined(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
    {
        let reqs = requests.lock().unwrap();
        let content = last_user_content(reqs.last().unwrap());
        let a_pos = content.find("ALPHA_CONTENT").expect("a content");
        let b_pos = content.find("BETA_CONTENT").expect("b content");
        assert!(
            a_pos < b_pos,
            "attachment ordering not preserved: {content}"
        );
        assert_eq!(
            content.matches("<attached_file path=").count(),
            2,
            "{content}"
        );
    }

    // Duplicate attachment is included once.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "run",
            "--format",
            "json",
            "-f",
            "a.txt",
            "-f",
            "a.txt",
            "summarize",
        ],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "duplicate attachment failed: {}",
        combined(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 2);
    {
        let reqs = requests.lock().unwrap();
        let content = last_user_content(reqs.last().unwrap());
        assert_eq!(content.matches("ALPHA_CONTENT").count(), 1, "{content}");
        assert_eq!(
            content.matches("<attached_file path=").count(),
            1,
            "{content}"
        );
    }

    // Empty file is valid and included.
    let out = run_cli(
        &cfg,
        &ws,
        &["run", "--format", "json", "-f", "empty.txt", "summarize"],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "empty attachment failed: {}",
        combined(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 3);
    {
        let reqs = requests.lock().unwrap();
        let content = last_user_content(reqs.last().unwrap());
        assert!(
            content.contains("empty.txt") && content.contains("<attached_file path="),
            "{content}"
        );
    }

    // Directory, symlink, unreadable, oversized and binary attachments.
    std::fs::create_dir_all(ws.join("subdir")).unwrap();
    let out = run_cli(&cfg, &ws, &["run", "-f", "subdir", "hi"], None, &[]).await;
    assert!(!out.status.success());
    assert!(
        stderr_str(&out).contains("directory"),
        "{}",
        stderr_str(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 3);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::os::unix::fs::symlink(ws.join("a.txt"), ws.join("link.txt")).unwrap();
        let out = run_cli(&cfg, &ws, &["run", "-f", "link.txt", "hi"], None, &[]).await;
        assert!(!out.status.success());
        assert!(
            stderr_str(&out).contains("symbolic link"),
            "{}",
            stderr_str(&out)
        );
        assert_eq!(requests.lock().unwrap().len(), 3);

        let unreadable = ws.join("unreadable.txt");
        std::fs::write(&unreadable, "SECRET_UNREADABLE").unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        let cannot_read = std::fs::File::open(&unreadable).is_err();
        if cannot_read {
            let out = run_cli(&cfg, &ws, &["run", "-f", "unreadable.txt", "hi"], None, &[]).await;
            assert!(!out.status.success());
            assert!(
                stderr_str(&out).contains("cannot read attachment"),
                "{}",
                stderr_str(&out)
            );
            assert!(!stderr_str(&out).contains("SECRET_UNREADABLE"));
            assert_eq!(requests.lock().unwrap().len(), 3);
        }
        let _ = std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o644));
    }

    let big = vec![b'a'; 512 * 1024 + 10];
    std::fs::write(ws.join("big.txt"), &big).unwrap();
    let out = run_cli(&cfg, &ws, &["run", "-f", "big.txt", "hi"], None, &[]).await;
    assert!(!out.status.success());
    assert!(
        stderr_str(&out).contains("too large"),
        "{}",
        stderr_str(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 3);

    std::fs::write(ws.join("binary.dat"), [0u8, 159, 146, 150, 0, 255]).unwrap();
    let out = run_cli(&cfg, &ws, &["run", "-f", "binary.dat", "hi"], None, &[]).await;
    assert!(!out.status.success());
    assert!(stderr_str(&out).contains("binary"), "{}", stderr_str(&out));
    assert_eq!(requests.lock().unwrap().len(), 3);

    std::fs::write(ws.join("bad-utf8.dat"), [0xff, 0xfe, 0xfd]).unwrap();
    let out = run_cli(&cfg, &ws, &["run", "-f", "bad-utf8.dat", "hi"], None, &[]).await;
    assert!(!out.status.success());
    assert!(stderr_str(&out).contains("UTF-8"), "{}", stderr_str(&out));
    assert_eq!(requests.lock().unwrap().len(), 3);
}

// ---------------------------------------------------------------------------
// GAP-01: checkpoint + selective rollback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn checkpoint_rollback_manual_restart_and_combined_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("test.txt"), "ORIGINAL").unwrap();
    let cfg = offline_config(dir.path());

    // Manual checkpoint, shell-escape mutation, preview, then files+conversation restore.
    let script = "/checkpoint baseline\n!printf 'CHANGED' > test.txt\n/rollback --preview\n/rollback --all\n/quit\n";
    let out = run_cli(&cfg, &ws, &[], Some(script.as_bytes()), &[]).await;
    assert!(
        out.status.success(),
        "checkpoint REPL failed: {}",
        combined(&out)
    );
    let text = stdout_str(&out);
    assert!(text.contains("Created checkpoint"), "{text}");
    assert!(text.contains("Rollback plan"), "{text}");
    assert!(text.contains("restore test.txt"), "{text}");
    assert!(text.contains("Restored checkpoint"), "{text}");
    assert!(
        text.contains("Restored conversation to 0 message(s)"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("test.txt")).unwrap(),
        "ORIGINAL"
    );
    assert!(dir.path().join("data/checkpoints").is_dir());

    // Checkpoint persistence across restart and rollback from a new process.
    let out = run_cli(
        &cfg,
        &ws,
        &[],
        Some(b"/checkpoint persistent\n/quit\n"),
        &[],
    )
    .await;
    assert!(out.status.success(), "{}", combined(&out));
    assert!(stdout_str(&out).contains("Created checkpoint"));
    std::fs::write(ws.join("test.txt"), "CHANGED2").unwrap();
    std::fs::write(ws.join("created-after.txt"), "NEW").unwrap();
    let out = run_cli(
        &cfg,
        &ws,
        &[],
        Some(b"/rollback --preview\n/rollback\n/quit\n"),
        &[],
    )
    .await;
    assert!(out.status.success(), "{}", combined(&out));
    let text = stdout_str(&out);
    assert!(text.contains("restore test.txt"), "{text}");
    assert!(text.contains("delete  created-after.txt"), "{text}");
    assert!(text.contains("Restored checkpoint"), "{text}");
    assert_eq!(
        std::fs::read_to_string(ws.join("test.txt")).unwrap(),
        "ORIGINAL"
    );
    assert!(!ws.join("created-after.txt").exists());

    // /rewind stays conversation-only; /rollback --all restores both files and conversation.
    let (base_url, requests) = start_fake_model(|_, body| {
        if last_user_content(body).contains("after rollback") {
            Ok(text_deltas("POST-ROLLBACK"))
        } else if has_tool_reply_after_last_user(body) {
            Ok(text_deltas("done"))
        } else {
            Ok(tool_call_deltas(
                "write_file",
                &json!({"path": "test.txt", "content": "example"}),
            ))
        }
    })
    .await;
    let adir = tempfile::tempdir().unwrap();
    let aws = adir.path().join("ws");
    std::fs::create_dir_all(&aws).unwrap();
    std::fs::write(aws.join("test.txt"), "ORIGINAL").unwrap();
    let acfg = online_config(adir.path(), &base_url);
    let out = run_cli(
        &acfg,
        &aws,
        &[],
        Some(b"please edit test.txt\n/rewind 1\n/quit\n"),
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "REPL rewind failed: {}",
        combined(&out)
    );
    assert!(
        stdout_str(&out).contains("Undid 1 step"),
        "{}",
        stdout_str(&out)
    );
    assert_eq!(
        std::fs::read_to_string(aws.join("test.txt")).unwrap(),
        "example",
        "/rewind must not change files"
    );
    let out = run_cli(&acfg, &aws, &[], Some(b"/rollback --all\n/quit\n"), &[]).await;
    assert!(out.status.success(), "{}", combined(&out));
    let text = stdout_str(&out);
    assert!(text.contains("Restored checkpoint"), "{text}");
    assert!(
        text.contains("Restored conversation to 0 message(s)"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(aws.join("test.txt")).unwrap(),
        "ORIGINAL"
    );

    // Conversation rollback is durable: a fresh process continuing the same
    // session does not see the rolled-back turn in its provider request.
    let out = run_cli(
        &acfg,
        &aws,
        &["run", "--continue", "--format", "json", "after rollback"],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "post-rollback restart failed: {}",
        combined(&out)
    );
    assert_eq!(
        requests.lock().unwrap().len(),
        3,
        "two calls for original turn + one follow-up"
    );
    {
        let reqs = requests.lock().unwrap();
        let body = reqs.last().unwrap();
        let messages = body.get("messages").and_then(Value::as_array).unwrap();
        assert_eq!(
            messages.len(),
            2,
            "expected system + new user after rollback/restart: {body}"
        );
        assert_eq!(messages.last().unwrap()["content"], "after rollback");
        assert!(!serde_json::to_string(body)
            .unwrap()
            .contains("please edit test.txt"));
    }
}

#[tokio::test]
async fn rewind_conversation_rollback_is_durable_across_restart() {
    let (base_url, requests) = start_fake_model(|_, _| Ok(text_deltas("ACK"))).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = online_config(dir.path(), &base_url);
    let out = run_cli(
        &cfg,
        &ws,
        &[],
        Some(b"first\nsecond\nthird\n/rewind 1\n/quit\n"),
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "rewind REPL failed: {}",
        combined(&out)
    );
    assert!(
        stdout_str(&out).contains("Undid 1 step"),
        "{}",
        stdout_str(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 3);
    let out = run_cli(
        &cfg,
        &ws,
        &["run", "--continue", "--format", "json", "fourth"],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "restart after rewind failed: {}",
        combined(&out)
    );
    assert_eq!(requests.lock().unwrap().len(), 4);
    let reqs = requests.lock().unwrap();
    let serialized = serde_json::to_string(reqs.last().unwrap()).unwrap();
    assert!(
        serialized.contains("first")
            && serialized.contains("second")
            && serialized.contains("fourth"),
        "{serialized}"
    );
    assert!(
        !serialized.contains("third"),
        "rewound turn reappeared after restart: {serialized}"
    );
}

#[tokio::test]
async fn checkpoint_conflict_preview_blocks_without_force_and_force_restores() {
    let (base_url, _requests) = start_fake_model(|_, body| {
        if has_tool_reply_after_last_user(body) {
            Ok(text_deltas("Edited."))
        } else {
            Ok(tool_call_deltas(
                "write_file",
                &json!({"path": "test.txt", "content": "example"}),
            ))
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("test.txt"), "ORIGINAL").unwrap();
    let cfg = online_config(dir.path(), &base_url);
    let out = run_cli(
        &cfg,
        &ws,
        &["run", "--format", "json", "edit test.txt"],
        None,
        &[],
    )
    .await;
    assert!(
        out.status.success(),
        "agent turn failed: {}",
        combined(&out)
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("test.txt")).unwrap(),
        "example"
    );
    // Manual edit after the turn completes creates a conflict.
    std::fs::write(ws.join("test.txt"), "MANUAL").unwrap();
    let script = "/rollback --preview\n/rollback\n/rollback --force\n/quit\n";
    let out = run_cli(&cfg, &ws, &["--continue"], Some(script.as_bytes()), &[]).await;
    assert!(
        out.status.success(),
        "conflict rollback REPL failed: {}",
        combined(&out)
    );
    let text = stdout_str(&out);
    assert!(text.contains("CONFLICT"), "{text}");
    assert!(text.contains("Rollback blocked"), "{text}");
    assert!(text.contains("Restored checkpoint"), "{text}");
    assert_eq!(
        std::fs::read_to_string(ws.join("test.txt")).unwrap(),
        "ORIGINAL"
    );
}

// ---------------------------------------------------------------------------
// GAP-02: lifecycle hooks
// ---------------------------------------------------------------------------

fn write_claude_hooks(ws: &Path, hooks: Value) {
    let dir = ws.join(".claude");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("settings.json"),
        serde_json::to_string_pretty(&json!({ "hooks": hooks })).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn hooks_untrusted_inert_and_trusted_user_prompt_marker_runs_once() {
    let (base_url, requests) = start_fake_model(|_, _| Ok(text_deltas("HOOK-OK"))).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    write_claude_hooks(
        &ws,
        json!({
            "UserPromptSubmit": [{
                "matcher": "",
                "hooks": [{"type": "command", "command": "echo hit >> hook-marker.txt"}]
            }],
            "Stop": [{
                "matcher": "",
                "hooks": [{"type": "command", "command": "echo stop >> stop-marker.txt"}]
            }]
        }),
    );
    let cfg = online_config(dir.path(), &base_url);

    // Untrusted configuration is inert and explained.
    let out = run_cli(&cfg, &ws, &["run", "--format", "json", "hello"], None, &[]).await;
    assert!(out.status.success(), "{}", combined(&out));
    assert!(
        !ws.join("hook-marker.txt").exists(),
        "untrusted hook executed"
    );
    assert!(
        !ws.join("stop-marker.txt").exists(),
        "untrusted Stop hook executed"
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
    let out = run_cli(&cfg, &ws, &[], Some(b"/hooks\n/quit\n"), &[]).await;
    let text = stdout_str(&out);
    assert!(text.contains("trusted workspace : no"), "{text}");
    assert!(text.contains("untrusted"), "{text}");
    assert!(text.contains(".claude/settings.json"), "{text}");
    assert!(text.contains("UserPromptSubmit"), "{text}");
    assert!(!ws.join("hook-marker.txt").exists());

    // Explicit trust through /hooks trust persists per workspace.
    let out = run_cli(&cfg, &ws, &[], Some(b"/hooks trust\n/quit\n"), &[]).await;
    assert!(out.status.success(), "{}", combined(&out));
    assert!(
        stdout_str(&out).contains("Trusted lifecycle hooks"),
        "{}",
        stdout_str(&out)
    );
    assert!(dir.path().join("data/hooks_trust.json").is_file());
    assert!(!ws.join("hook-marker.txt").exists());

    // Trusted marker runs exactly once for the prompt event.
    let out = run_cli(&cfg, &ws, &["run", "--format", "json", "hello"], None, &[]).await;
    assert!(out.status.success(), "{}", combined(&out));
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert_eq!(
        std::fs::read_to_string(ws.join("hook-marker.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("stop-marker.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let out = run_cli(&cfg, &ws, &[], Some(b"/hooks\n/quit\n"), &[]).await;
    let text = stdout_str(&out);
    assert!(text.contains("trusted workspace : yes"), "{text}");
    assert!(text.contains("active hooks (2)"), "{text}");
    assert!(text.contains("[Stop]"), "{text}");
    assert!(text.contains("[UserPromptSubmit]"), "{text}");

    // Recursive child harness (HARNESS_HOOK=1) skips hooks even when trusted.
    let out = run_cli(
        &cfg,
        &ws,
        &["run", "--format", "json", "hello"],
        None,
        &[("HARNESS_HOOK", "1")],
    )
    .await;
    assert!(out.status.success(), "{}", combined(&out));
    assert_eq!(requests.lock().unwrap().len(), 3);
    assert_eq!(
        std::fs::read_to_string(ws.join("hook-marker.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("stop-marker.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );

    // Untrust makes hooks inert again with an explanation.
    let out = run_cli(&cfg, &ws, &[], Some(b"/hooks untrust\n/quit\n"), &[]).await;
    assert!(
        stdout_str(&out).contains("untrusted and inert"),
        "{}",
        stdout_str(&out)
    );
    let out = run_cli(&cfg, &ws, &["run", "--format", "json", "hello"], None, &[]).await;
    assert!(out.status.success());
    assert_eq!(
        std::fs::read_to_string(ws.join("hook-marker.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("stop-marker.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[tokio::test]
async fn hooks_pre_tool_deny_post_tool_marker_trust_env_and_malformed_settings() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("existing.txt"), "ORIGINAL").unwrap();
    write_claude_hooks(
        &ws,
        json!({
            "PreToolUse": [{
                "matcher": "Write",
                "hooks": [{"type": "command", "command": "echo '{\"decision\":\"deny\",\"reason\":\"blocked by policy hook\"}'"}]
            }],
            "PostToolUse": [{
                "matcher": "Read",
                "hooks": [{"type": "command", "command": "echo post >> post-marker.txt"}]
            }]
        }),
    );
    let cfg = offline_config(dir.path());

    // Trusted via explicit environment: PreToolUse deny blocks write before side effect.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "--permission-mode",
            "acceptEdits",
            "call",
            "write_file",
            "--args",
            r#"{"path":"hook-probe.txt","content":"x"}"#,
        ],
        None,
        &[("HARNESS_TRUST_PROJECT_HOOKS", "1")],
    )
    .await;
    assert!(
        !out.status.success(),
        "hook denial must yield error result/nonzero: {}",
        combined(&out)
    );
    assert!(
        combined(&out).contains("denied by PreToolUse hook: blocked by policy hook"),
        "{}",
        combined(&out)
    );
    assert!(!ws.join("hook-probe.txt").exists());
    let audit = std::fs::read_to_string(dir.path().join("data/audit.jsonl")).unwrap();
    assert!(audit.contains("\"event\":\"hook_denied\""), "{audit}");

    // PostToolUse marker runs once for a matching read tool call.
    let out = run_cli(
        &cfg,
        &ws,
        &["call", "read_file", "--args", r#"{"path":"existing.txt"}"#],
        None,
        &[("HARNESS_TRUST_PROJECT_HOOKS", "1")],
    )
    .await;
    assert!(out.status.success(), "{}", combined(&out));
    assert_eq!(stdout_str(&out).trim(), "ORIGINAL");
    assert_eq!(
        std::fs::read_to_string(ws.join("post-marker.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );

    // Without trust, the same PreToolUse hook is inert and write succeeds.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "--permission-mode",
            "acceptEdits",
            "call",
            "write_file",
            "--args",
            r#"{"path":"untrusted-probe.txt","content":"ok"}"#,
        ],
        None,
        &[],
    )
    .await;
    assert!(out.status.success(), "{}", combined(&out));
    assert_eq!(
        std::fs::read_to_string(ws.join("untrusted-probe.txt")).unwrap(),
        "ok"
    );

    // Malformed settings are reported by /hooks and do not crash.
    let bad_dir = tempfile::tempdir().unwrap();
    let bad_ws = bad_dir.path().join("ws");
    std::fs::create_dir_all(bad_ws.join(".claude")).unwrap();
    std::fs::write(bad_ws.join(".claude/settings.json"), "{not json").unwrap();
    let bad_cfg = offline_config(bad_dir.path());
    let out = run_cli(&bad_cfg, &bad_ws, &[], Some(b"/hooks\n/quit\n"), &[]).await;
    assert!(out.status.success(), "{}", combined(&out));
    assert!(
        stdout_str(&out).contains("malformed JSON"),
        "{}",
        stdout_str(&out)
    );
}

#[tokio::test]
async fn conversation_undo_redo_restores_and_branch_discards_redo() {
    let (base_url, requests) = start_fake_model(|_, _| Ok(text_deltas("ACK"))).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = online_config(dir.path(), &base_url);
    let script = b"one\ntwo\n/undo 1\n/redo\n/undo 1\nthree\n/redo\n/quit\n";
    let out = run_cli(&cfg, &ws, &[], Some(script), &[]).await;
    assert!(
        out.status.success(),
        "REPL undo/redo failed: {}",
        combined(&out)
    );
    let text = stdout_str(&out);
    assert!(text.contains("Undid 1 step"), "{text}");
    assert!(text.contains("Redid step"), "{text}");
    assert!(text.contains("Nothing to redo."), "{text}");
    assert_eq!(requests.lock().unwrap().len(), 3);
    let reqs = requests.lock().unwrap();
    let third = serde_json::to_string(&reqs[2]).unwrap();
    assert!(third.contains("one") && third.contains("three"), "{third}");
    assert!(
        !third.contains("two"),
        "undone branch leaked into next request: {third}"
    );
}

#[tokio::test]
async fn session_reopen_preserves_token_usage_and_metadata() {
    let (base_url, requests) = start_fake_model(|_, _| Ok(text_deltas("USAGE-OK"))).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = online_config(dir.path(), &base_url);

    let out = run_cli(
        &cfg,
        &ws,
        &["run", "--format", "json", "first usage turn"],
        None,
        &[],
    )
    .await;
    assert!(out.status.success(), "{}", combined(&out));
    let first = parse_json_stdout(&out);
    let session_id = first["session_id"].as_str().unwrap().to_string();
    assert_eq!(first["usage"]["total_tokens"], 3, "{first}");
    assert_eq!(first["usage"]["requests"], 1, "{first}");
    assert_eq!(first["num_turns"], 1, "{first}");

    // A fresh process resumes the persisted session: provider-reported usage
    // accumulates rather than resetting to zero.
    let out = run_cli(
        &cfg,
        &ws,
        &[
            "run",
            "--resume",
            &session_id,
            "--format",
            "json",
            "second usage turn",
        ],
        None,
        &[],
    )
    .await;
    assert!(out.status.success(), "{}", combined(&out));
    let second = parse_json_stdout(&out);
    assert_eq!(second["session_id"], session_id, "{second}");
    assert_eq!(second["usage"]["total_tokens"], 6, "{second}");
    assert_eq!(second["usage"]["input_tokens"], 4, "{second}");
    assert_eq!(second["usage"]["output_tokens"], 2, "{second}");
    assert_eq!(second["usage"]["requests"], 2, "{second}");
    assert_eq!(second["num_turns"], 2, "{second}");
    assert_eq!(requests.lock().unwrap().len(), 2);

    let stored: Value = serde_json::from_str(
        &std::fs::read_to_string(
            dir.path()
                .join("data/sessions")
                .join(format!("{session_id}.json")),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(stored["usage"]["total_tokens"], 6, "{stored}");
    assert_eq!(stored["usage"]["turns"], 2, "{stored}");
    assert_eq!(stored["usage"]["requests"], 2, "{stored}");

    // Interactive `/usage` after another restart reports the same accumulated
    // session counters instead of zeroes.
    let out = run_cli(
        &cfg,
        &ws,
        &["--resume", &session_id],
        Some(b"/usage\n/quit\n"),
        &[],
    )
    .await;
    assert!(out.status.success(), "{}", combined(&out));
    let text = stdout_str(&out);
    assert!(
        text.contains("Token usage for session")
            && text.contains("total          : 6")
            && text.contains("turns: 2"),
        "{text}"
    );
}
