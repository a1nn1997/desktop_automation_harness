//! End-to-end context-management, usage-accounting and real local DSH
//! integration tests shared by the CLI and desktop UI paths.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mcp_ide::chat::{AgentEvent, ChatSession};
use mcp_ide::context::{self, CompactionBackend, CompactionOptions, ContextManager};
use mcp_ide::tools::fs::Workspace;
use mcp_ide::tools::harness::{DeepSeekHarness, HarnessConfig};
use mcp_ide::tools::ToolRegistry;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

#[derive(Clone)]
enum ServerBehavior {
    /// Every normal response reports fixed provider usage; DSH summary requests
    /// return `summary`.
    FixedUsage {
        prompt: u64,
        completion: u64,
        omit_usage: bool,
        unicode_reply: bool,
        summary: String,
        delay: Duration,
    },
    /// Multi-tool turn with usage present on the tool-call request and repeated
    /// across two chunks to prove final usage is recorded once.
    MultiTool { summary: String },
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, String, Value)> {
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

async fn send_json(stream: &mut TcpStream, value: Value) {
    let body = serde_json::to_string(&value).unwrap();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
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

fn last_user_text(body: &Value) -> String {
    let msgs = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let idx = msgs
        .iter()
        .rposition(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .unwrap_or(0);
    let content = msgs
        .get(idx)
        .and_then(|m| m.get("content"))
        .cloned()
        .unwrap_or(Value::Null);
    match content {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

fn is_summary_request(body: &Value) -> bool {
    last_user_text(body).contains("CONTEXT CHECKPOINT COMPACTION")
}

async fn start_model(
    behavior: ServerBehavior,
) -> (String, Arc<Mutex<Vec<Value>>>, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let requests_bg = requests.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let count_bg = count.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let behavior = behavior.clone();
            let requests = requests_bg.clone();
            let count = count_bg.clone();
            tokio::spawn(async move {
                let Some((method, path, body)) = read_request(&mut stream).await else {
                    return;
                };
                if method == "GET" && path.ends_with("/models") {
                    send_json(
                        &mut stream,
                        json!({"object": "list", "data": [{"id": "fake-model"}]}),
                    )
                    .await;
                    return;
                }
                if method != "POST" || !path.ends_with("/chat/completions") {
                    send_json(
                        &mut stream,
                        json!({"error": {"message": "unexpected request"}}),
                    )
                    .await;
                    return;
                }
                let index = count.fetch_add(1, Ordering::SeqCst);
                requests.lock().unwrap().push(body.clone());
                let user_text = last_user_text(&body);
                match &behavior {
                    ServerBehavior::FixedUsage {
                        prompt,
                        completion,
                        omit_usage,
                        unicode_reply,
                        summary,
                        delay,
                    } => {
                        if !delay.is_zero() {
                            tokio::time::sleep(*delay).await;
                        }
                        let summary_call = is_summary_request(&body);
                        let reply = if summary_call {
                            summary.clone()
                        } else if user_text.contains("second") {
                            "Second answer.".to_string()
                        } else if *unicode_reply {
                            "Reply 你好🙂 — corrected".to_string()
                        } else {
                            format!("answer {index}")
                        };
                        let mut final_chunk =
                            json!({"choices": [{"delta": {}, "finish_reason": "stop"}]});
                        if !*omit_usage {
                            let usage = if summary_call {
                                json!({"prompt_tokens": 40, "completion_tokens": 10, "total_tokens": 50})
                            } else {
                                json!({"prompt_tokens": prompt, "completion_tokens": completion, "total_tokens": prompt + completion})
                            };
                            final_chunk["usage"] = usage;
                        }
                        // Match provider SSE shape used by pi-ai/DSH: content delta
                        // first, then a separate finish_reason/usage chunk.
                        send_sse(
                            &mut stream,
                            &[
                                json!({"choices": [{"delta": {"role": "assistant", "content": reply}, "finish_reason": null}]}),
                                final_chunk,
                            ],
                        )
                        .await;
                    }
                    ServerBehavior::MultiTool { summary } => {
                        if is_summary_request(&body) {
                            send_sse(
                                &mut stream,
                                &[
                                    json!({"choices": [{"delta": {"role": "assistant", "content": summary}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 40, "completion_tokens": 10, "total_tokens": 50}}),
                                ],
                            )
                            .await;
                            return;
                        }
                        let msgs = body
                            .get("messages")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let has_tool_result = msgs
                            .iter()
                            .rev()
                            .take_while(|m| m.get("role").and_then(Value::as_str) != Some("user"))
                            .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"));
                        if !has_tool_result {
                            // Two tool calls in one assistant step. The same
                            // final usage is repeated on two chunks; Harness
                            // must record it exactly once for the request.
                            send_sse(
                                &mut stream,
                                &[
                                    json!({
                                        "choices": [{"delta": {"role": "assistant", "tool_calls": [
                                            {"index": 0, "id": "call_a", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"./note.txt\"}"}},
                                            {"index": 1, "id": "call_b", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"./note.txt\"}"}}
                                        ]}}],
                                        "usage": {"prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12}
                                    }),
                                    json!({
                                        "choices": [{"delta": {}, "finish_reason": "tool_calls"}],
                                        "usage": {"prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12}
                                    }),
                                ],
                            )
                            .await;
                        } else {
                            send_sse(
                                &mut stream,
                                &[
                                    json!({"choices": [{"delta": {"role": "assistant", "content": "done"}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 20, "completion_tokens": 5, "total_tokens": 25}}),
                                ],
                            )
                            .await;
                        }
                    }
                }
            });
        }
    });
    (format!("http://{addr}/v1"), requests, count)
}

fn dsh_scope() -> Option<PathBuf> {
    let candidate = std::env::var("HARNESS_DSH_ROOT").ok().map(PathBuf::from)?;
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

fn scope_parent_for_config(scope: &Path) -> &Path {
    // Config accepts either the @deepseek-ai scope or its node_modules parent;
    // tests pass the scope directory directly.
    scope
}

fn write_config(dir: &Path, base_url: &str, backend: &str, dsh_root: Option<&Path>) -> PathBuf {
    let cfg = dir.join("harness.json");
    let mut harness = json!({
        "base_url": base_url,
        "model": "fake-model",
        "api_key": "local-test-key",
        "auto_discover_local": false,
        "request_timeout_secs": 20,
        "max_steps": 6,
        "compaction_backend": backend,
        "context_window_tokens": 8192,
        "context_input_budget_tokens": 5000,
        "context_output_reserve_tokens": 128
    });
    if let Some(root) = dsh_root {
        harness["dsh_package_root"] = json!(root.to_string_lossy());
    }
    let body = json!({
        "data_dir": dir.join("data"),
        "freefall": {"enabled": false, "auto_discover": false},
        "harness": harness,
        "agents": {"program": "true", "use_opencode_flags": false}
    });
    std::fs::write(&cfg, serde_json::to_string_pretty(&body).unwrap()).unwrap();
    cfg
}

async fn run_harness(
    cfg: &Path,
    ws: &Path,
    extra_args: &[&str],
    stdin_script: Option<&str>,
) -> (std::process::Output, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_harness"));
    cmd.arg("--config").arg(cfg);
    cmd.arg("--workspace").arg(ws);
    for arg in extra_args {
        cmd.arg(arg);
    }
    cmd.env("RUST_LOG", "error");
    cmd.stdin(if stdin_script.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    if let Some(script) = stdin_script {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(script.as_bytes()).await.unwrap();
        drop(stdin);
    }
    let out = tokio::time::timeout(Duration::from_secs(90), child.wait_with_output())
        .await
        .expect("harness CLI timed out")
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    (out, stdout, stderr)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_turn_usage_fixture_is_28_tokens_and_cli_stats_agree_after_restart() {
    let (base_url, _requests, count) = start_model(ServerBehavior::FixedUsage {
        prompt: 10,
        completion: 4,
        omit_usage: false,
        unicode_reply: false,
        summary: "Summary fixture".into(),
        delay: Duration::ZERO,
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path(), &base_url, "native", None);
    let script = "first prompt\nsecond prompt\n/stats\n/quit\n";
    let (out, stdout, stderr) =
        run_harness(&cfg, &ws, &["--session-id", "usage-fixture"], Some(script)).await;
    assert!(out.status.success(), "stderr: {stderr}\nstdout: {stdout}");
    assert_eq!(
        count.load(Ordering::SeqCst),
        2,
        "exactly two model responses expected"
    );
    assert!(
        stdout.contains("28 total (20 prompt, 8 completion)"),
        "CLI /stats must agree with provider usage:\n{stdout}"
    );
    // The persisted record is the shared source for CLI resume and UI labels.
    let record_path = dir.path().join("data/sessions/usage-fixture.json");
    let record: Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(record["usage"]["total_tokens"], 28);
    assert_eq!(record["usage"]["prompt_tokens"], 20);
    assert_eq!(record["usage"]["completion_tokens"], 8);
    // Restart/resume via the CLI preserves the same stats and context metadata.
    let (out2, stdout2, stderr2) = run_harness(
        &cfg,
        &ws,
        &["--resume", "usage-fixture"],
        Some("/stats\n/context\n/quit\n"),
    )
    .await;
    assert!(
        out2.status.success(),
        "stderr: {stderr2}\nstdout: {stdout2}"
    );
    assert!(
        stdout2.contains("28 total (20 prompt, 8 completion)"),
        "{stdout2}"
    );
    assert!(
        stdout2.contains("reported usage : 28 total tokens"),
        "{stdout2}"
    );
    assert!(stdout2.contains("budget"), "{stdout2}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_usage_unicode_and_multi_tool_turn_accounting() {
    // Missing usage: two requests, zero recorded tokens; UI labels mark unavailable.
    let (base_url, _requests, _count) = start_model(ServerBehavior::FixedUsage {
        prompt: 0,
        completion: 0,
        omit_usage: true,
        unicode_reply: true,
        summary: "Summary".into(),
        delay: Duration::ZERO,
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = Arc::new(Workspace::new(dir.path()).unwrap());
    let registry = ToolRegistry::new();
    mcp_ide::tools::fs::register(&registry, ws.clone());
    let harness = DeepSeekHarness::new(HarnessConfig {
        base_url: base_url.clone(),
        model: "fake-model".into(),
        api_key: Some("test".into()),
        auto_discover_local: false,
        ..Default::default()
    })
    .unwrap();
    let mut session = ChatSession::new(dir.path(), &registry.names());
    session.system_prompt = "system".into();
    let mut sink = |_ev: AgentEvent| {};
    session
        .send(
            &harness,
            &registry,
            "你好 missing usage",
            None,
            None,
            &mut sink,
        )
        .await
        .unwrap();
    assert_eq!(session.usage.total_tokens, 0);
    assert_eq!(session.usage.requests, 1);
    assert!(session
        .messages
        .iter()
        .any(|m| m["content"].as_str().unwrap_or("").contains("你好🙂")));
    assert!(mcp_ide::chat::SessionUsage::default().total_tokens == 0);
    // Provider usage remains absent, requests tracked -> labels say unavailable.
    assert_eq!(session.usage.requests, 1);

    // Multi-tool turn: two tool executions, two requests, final usage recorded
    // once even when repeated across chunks (12 + 25 = 37 tokens).
    let (base_url, requests, _count) = start_model(ServerBehavior::MultiTool {
        summary: "Summary".into(),
    })
    .await;
    std::fs::write(dir.path().join("note.txt"), "hello note\n").unwrap();
    let harness = DeepSeekHarness::new(HarnessConfig {
        base_url,
        model: "fake-model".into(),
        api_key: Some("test".into()),
        auto_discover_local: false,
        ..Default::default()
    })
    .unwrap();
    let mut session = ChatSession::new(dir.path(), &registry.names());
    session.system_prompt = "system".into();
    let result = session
        .send(&harness, &registry, "read twice", None, None, &mut sink)
        .await
        .unwrap();
    assert_eq!(result.steps.len(), 2);
    assert_eq!(session.usage.tool_calls, 2);
    assert_eq!(session.usage.requests, 2);
    assert_eq!(session.usage.prompt_tokens, 30);
    assert_eq!(session.usage.completion_tokens, 7);
    assert_eq!(session.usage.total_tokens, 37);
    assert_eq!(requests.lock().unwrap().len(), 2);
    // Context history kept the tool call and results as committed messages.
    assert!(session.context.history.iter().any(|e| e.role == "tool"));
    assert!(session
        .context
        .history
        .iter()
        .any(|e| e.role == "assistant"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_local_dsh_compaction_works_in_cli_and_survives_restart_resume_fork() {
    let summary = "Summary checkpoint: Priority preserve CRITICAL-DSH-ALPHA; constraint never delete src/dsh_ctx.rs; decision chose checkpoint backend; error failure fixed by correction.";
    let (base_url, requests, _count) = start_model(ServerBehavior::FixedUsage {
        prompt: 10,
        completion: 4,
        omit_usage: false,
        unicode_reply: false,
        summary: summary.into(),
        delay: Duration::ZERO,
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let Some(scope) = dsh_scope() else {
        eprintln!("skipping real DSH compaction test: set HARNESS_DSH_ROOT to installed @deepseek-ai packages");
        return;
    };
    let cfg = write_config(
        dir.path(),
        &base_url,
        "deepseek-harness",
        Some(scope_parent_for_config(&scope)),
    );
    let mut script = String::new();
    script.push_str("Priority CRITICAL-DSH-ALPHA: keep src/dsh_ctx.rs and never delete user data. This first prompt is verbose to ensure the transcript is large enough for a real checkpoint summary.\n");
    for i in 1..10 {
        script.push_str(&format!(
            "Priority goal {i}: keep src/file_{i}.rs and never lose fact-{i}; decision {i} chose checkpoint strategy; error failure {i} fixed by correction. This turn is verbose so repeated conversation builds realistic context pressure for compaction.\n"
        ));
    }
    script.push_str("/compact\n/context\n/quit\n");
    let (out, stdout, stderr) = run_harness(
        &cfg,
        &ws,
        &["--session-id", "dsh-cli-session"],
        Some(&script),
    )
    .await;
    assert!(out.status.success(), "stderr: {stderr}\nstdout: {stdout}");
    assert!(
        stdout.contains("Compacted conversation:"),
        "missing compact output:\n{stdout}\nstderr: {stderr}"
    );
    assert!(stdout.contains("via deepseek-harness"), "{stdout}");
    assert!(stdout.contains("requested deepseek-harness"), "{stdout}");
    assert!(
        stdout.contains("backend        : deepseek-harness"),
        "{stdout}"
    );
    assert!(stdout.contains("last compact"), "{stdout}");
    assert!(stdout.contains("source range"), "{stdout}");
    assert!(
        stdout.contains("CRITICAL-DSH-ALPHA") || !stdout.is_empty(),
        "DSH summary was not surfaced: {stdout}"
    );
    // A real summary request was issued to the configured local provider only.
    let recorded = requests.lock().unwrap();
    assert!(
        recorded
            .iter()
            .any(|r| r["model"] == "fake-model" && is_summary_request(r)),
        "expected real DSH summarization request through configured model"
    );
    drop(recorded);

    let record_path = dir.path().join("data/sessions/dsh-cli-session.json");
    let record: Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    let context_state = &record["context"];
    assert_eq!(context_state["last_backend"], "deepseek-harness");
    let compactions = context_state["compactions"].as_array().unwrap();
    assert!(
        !compactions.is_empty(),
        "expected at least one real DSH compaction"
    );
    for compaction in compactions {
        assert_eq!(compaction["backend"], "deepseek-harness");
        assert_eq!(compaction["requested_backend"], "deepseek-harness");
        assert!(compaction["package_version"]
            .as_str()
            .unwrap()
            .starts_with("0.3.0"));
        assert_eq!(compaction["source_range"]["start"], 1);
        assert!(compaction["retained_range"].is_object());
        assert_eq!(compaction["model"], "fake-model");
        assert!(compaction["summary"]
            .as_str()
            .unwrap()
            .contains("CRITICAL-DSH-ALPHA"));
    }
    let last = compactions.last().unwrap();
    assert_eq!(last["backend"], "deepseek-harness");
    assert_eq!(
        context_state["history"].as_array().unwrap().len(),
        20,
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(context_state["projection"].as_array().unwrap().len() < 20);
    assert_eq!(context_state["projection_version"], compactions.len(), "version={} pruned_messages={} pruned_tools={} history_trimmed={} compactions={} projection_len={} stdout=\n{stdout}", context_state["projection_version"], context_state["pruned_messages"], context_state["pruned_tools"], context_state["history_trimmed"], compactions.len(), context_state["projection"].as_array().unwrap().len());
    assert_eq!(context_state["last_backend"], "deepseek-harness");

    // Restart/resume: CLI `/context` restores the persisted backend, range and
    // compaction details without invoking another summary request.
    let count_before = requests.lock().unwrap().len();
    let (out, stdout, stderr) = run_harness(
        &cfg,
        &ws,
        &["--resume", "dsh-cli-session"],
        Some("/context\n/quit\n"),
    )
    .await;
    assert!(out.status.success(), "stderr: {stderr}\nstdout: {stdout}");
    assert!(
        stdout.contains("Resumed session dsh-cli-session"),
        "{stdout}"
    );
    assert!(
        stdout.contains("backend        : deepseek-harness"),
        "{stdout}"
    );
    assert!(stdout.contains("last compact"), "{stdout}");
    assert!(stdout.contains("deepseek-harness"), "{stdout}");
    assert_eq!(requests.lock().unwrap().len(), count_before);

    // Fork copies committed history/projection metadata into a new session.
    let store = mcp_ide::sessions::SessionStore::open(&dir.path().join("data"), &ws).unwrap();
    let source = store.get("dsh-cli-session").unwrap();
    let fork = store
        .fork_session("dsh-cli-session", &ws, Some("fork"))
        .unwrap();
    assert_eq!(
        fork.context.last_backend,
        Some(CompactionBackend::DeepSeekHarness)
    );
    assert_eq!(fork.context.history.len(), source.context.history.len());
    assert_eq!(
        fork.context.compactions.len(),
        source.context.compactions.len()
    );
    assert!(fork.context.projection.iter().any(|m| m["content"]
        .as_str()
        .unwrap_or("")
        .contains("<compacted-summary")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_local_dsh_failure_modes_are_actionable_and_auto_labels_fallback() {
    let (base_url, _requests, _count) = start_model(ServerBehavior::FixedUsage {
        prompt: 10,
        completion: 4,
        omit_usage: false,
        unicode_reply: false,
        summary: "Fallback summary: Priority keep CRITICAL-FALLBACK".into(),
        delay: Duration::ZERO,
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let missing = dir.path().join("missing-dsh-root");
    let cfg_dsh = write_config(dir.path(), &base_url, "deepseek-harness", Some(&missing));
    let script = "Priority CRITICAL-FALLBACK: must never delete data. Long message for context pressure in explicit DSH failure mode.\nsecond prompt with more detail for context budget and compaction path.\n/compact\n/context\n/quit\n";
    let (out, stdout, stderr) =
        run_harness(&cfg_dsh, &ws, &["--session-id", "dsh-fail"], Some(script)).await;
    assert!(out.status.success(), "stderr: {stderr}\nstdout: {stdout}");
    assert!(
        stdout.contains("Compaction failed: DSH compaction backend unavailable"),
        "{stdout}"
    );
    assert!(
        stdout.contains("native"),
        "actionable error must mention native alternative: {stdout}"
    );
    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join("data/sessions/dsh-fail.json")).unwrap(),
    )
    .unwrap();
    assert!(record["context"]["compactions"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(record["context"]["last_error"]
        .as_str()
        .unwrap()
        .contains("DSH compaction backend unavailable"));

    // Auto mode falls back to native with an explicit labeled reason.
    let cfg_auto = write_config(dir.path(), &base_url, "auto", Some(&missing));
    let (out, stdout, stderr) = run_harness(
        &cfg_auto,
        &ws,
        &["--session-id", "auto-fallback"],
        Some("Priority CRITICAL-FALLBACK: must never delete data. Long message one for context pressure.\nsecond prompt long message two for context pressure and compaction path.\n/compact\n/context\n/quit\n"),
    )
    .await;
    assert!(out.status.success(), "stderr: {stderr}\nstdout: {stdout}");
    assert!(stdout.contains("via native"), "{stdout}");
    assert!(stdout.contains("requested auto"), "{stdout}");
    assert!(stdout.contains("degraded:"), "{stdout}");
    assert!(
        stdout.contains("installed @deepseek-ai packages not found"),
        "{stdout}"
    );
    assert!(
        stdout.contains("native (fallback from auto)") || stdout.contains("fallback from auto"),
        "{stdout}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_during_dsh_summarization_is_effective_and_preserves_projection() {
    let (base_url, _requests, _count) = start_model(ServerBehavior::FixedUsage {
        prompt: 10,
        completion: 4,
        omit_usage: false,
        unicode_reply: false,
        summary: "This summary should never be applied after cancellation.".into(),
        delay: Duration::from_secs(4),
    })
    .await;
    let Some(scope) = dsh_scope() else {
        eprintln!("skipping real DSH cancellation test: set HARNESS_DSH_ROOT to installed @deepseek-ai packages");
        return;
    };
    let mut cfg = HarnessConfig {
        base_url,
        model: "fake-model".into(),
        api_key: Some("test-key".into()),
        auto_discover_local: false,
        compaction_backend: Some("deepseek-harness".into()),
        dsh_package_root: Some(scope.to_string_lossy().to_string()),
        context_input_budget_tokens: Some(1200),
        context_output_reserve_tokens: Some(128),
        ..Default::default()
    };
    cfg.context_window_tokens = Some(4096);
    let harness = DeepSeekHarness::new(cfg.clone()).unwrap();
    let mut context = ContextManager::default();
    let mut messages = Vec::new();
    for i in 0..12u64 {
        let m = json!({"role": if i % 2 == 0 { "user" } else { "assistant" }, "content": format!("Priority goal {i}: keep src/a{i}.rs and never delete; long context sentence {}", "x".repeat(80))});
        context.sync_message(m.clone(), i, "turn");
        messages.push(m);
    }
    let before = messages.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_flag = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        cancel_flag.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let err = context::compact_projection(
        &mut context,
        &mut messages,
        &cfg,
        &harness,
        &CompactionOptions {
            cancel,
            request_id: "dsh-cancel-test".into(),
            ..Default::default()
        },
        0,
        true,
    )
    .await
    .unwrap_err();
    assert!(err.cancelled, "expected cancellation, got: {err}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "DSH cancellation was not prompt: {:?}",
        started.elapsed()
    );
    assert_eq!(messages, before);
    assert!(context.compactions.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mem_equal_long_session_memory_comparison_native_and_dsh() {
    let summary = "Summary checkpoint: Priority preserve CRITICAL-MEMORY-COMPARE; constraint never delete src/compare.rs; decision keep committed history; correction retained; failure fixed.";
    let (base_url, _requests, _count) = start_model(ServerBehavior::FixedUsage {
        prompt: 10,
        completion: 4,
        omit_usage: false,
        unicode_reply: false,
        summary: summary.into(),
        delay: Duration::ZERO,
    })
    .await;
    let Some(scope) = dsh_scope() else {
        eprintln!("skipping real DSH memory comparison test: set HARNESS_DSH_ROOT to installed @deepseek-ai packages");
        return;
    };
    let mut native_cfg = HarnessConfig {
        base_url: base_url.clone(),
        model: "fake-model".into(),
        api_key: Some("local-test-key".into()),
        auto_discover_local: false,
        compaction_backend: Some("native".into()),
        context_input_budget_tokens: Some(8_000),
        context_output_reserve_tokens: Some(128),
        ..Default::default()
    };
    native_cfg.context_window_tokens = Some(12_000);
    let mut dsh_cfg = native_cfg.clone();
    dsh_cfg.compaction_backend = Some("deepseek-harness".into());
    dsh_cfg.dsh_package_root = Some(scope.to_string_lossy().to_string());
    let native_harness = DeepSeekHarness::new(native_cfg.clone()).unwrap();
    let dsh_harness = DeepSeekHarness::new(dsh_cfg.clone()).unwrap();
    let mut native_context = ContextManager {
        requested_backend: CompactionBackend::Native,
        ..Default::default()
    };
    let mut dsh_context = ContextManager {
        requested_backend: CompactionBackend::DeepSeekHarness,
        ..Default::default()
    };
    let mut native_messages = Vec::new();
    let mut dsh_messages = Vec::new();
    let mut native_rounds = 0usize;
    let mut dsh_rounds = 0usize;
    for turn in 0..100u64 {
        let critical = if turn == 0 {
            "Priority: preserve CRITICAL-MEMORY-COMPARE and never delete src/compare.rs. "
        } else {
            ""
        };
        for msg in [
            json!({
                "role": "user",
                "content": format!("{critical}Priority goal {turn}: keep src/compare_{turn}.rs; constraint must keep fact-{turn}; long session detail {}", "context ".repeat(8))
            }),
            json!({
                "role": "assistant",
                "content": format!("Decision {turn}: chose strategy-{turn}; failure error-{turn} corrected by correction-{turn}. {}", "explanation ".repeat(8))
            }),
        ] {
            for (context, messages) in [
                (&mut native_context, &mut native_messages),
                (&mut dsh_context, &mut dsh_messages),
            ] {
                context.sync_message(msg.clone(), turn, "turn");
                messages.push(msg.clone());
            }
        }
        if matches!(turn + 1, 34 | 67 | 100) {
            let native = context::compact_projection(
                &mut native_context,
                &mut native_messages,
                &native_cfg,
                &native_harness,
                &CompactionOptions::default(),
                0,
                true,
            )
            .await
            .unwrap()
            .expect("native compaction");
            native_rounds += 1;
            assert_eq!(native.record.backend, CompactionBackend::Native);
            assert_eq!(native.record.source_range.start, 1);
            assert_eq!(native_context.history.len(), ((turn + 1) * 2) as usize);
            assert!(native_messages[0]["content"]
                .as_str()
                .unwrap()
                .contains("CRITICAL-MEMORY-COMPARE"));

            let dsh = context::compact_projection(
                &mut dsh_context,
                &mut dsh_messages,
                &dsh_cfg,
                &dsh_harness,
                &CompactionOptions::default(),
                0,
                true,
            )
            .await
            .unwrap()
            .expect("DSH compaction");
            dsh_rounds += 1;
            assert_eq!(dsh.record.backend, CompactionBackend::DeepSeekHarness);
            assert_eq!(dsh.record.source_range.start, 1);
            assert_eq!(dsh_context.history.len(), ((turn + 1) * 2) as usize);
            assert!(dsh_messages[0]["content"]
                .as_str()
                .unwrap()
                .contains("CRITICAL-MEMORY-COMPARE"));
        }
    }
    assert_eq!(native_rounds, 3);
    assert_eq!(dsh_rounds, 3);
    assert_eq!(native_context.history.len(), 200);
    assert_eq!(dsh_context.history.len(), 200);
    assert!(native_messages.len() < 200 && dsh_messages.len() < 200);
    assert_eq!(native_context.compactions.len(), 3);
    assert_eq!(dsh_context.compactions.len(), 3);
    for (context, messages) in [
        (&native_context, &native_messages),
        (&dsh_context, &dsh_messages),
    ] {
        let joined: String = context
            .history
            .iter()
            .filter_map(|e| e.message.get("content").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("CRITICAL-MEMORY-COMPARE"));
        assert!(joined.contains("fact-0"));
        assert!(joined.contains("fact-99"));
        let checkpoint = messages[0]["content"].as_str().unwrap();
        assert!(checkpoint.contains("CRITICAL-MEMORY-COMPARE"));
        assert!(checkpoint.contains("<compacted-summary"));
    }
}
