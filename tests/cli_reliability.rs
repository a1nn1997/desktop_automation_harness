//! CLI reliability regressions: BUG-08 cross-process session concurrency,
//! BUG-09 truncated provider responses and BUG-10 empty/invalid responses.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::Barrier;

const BIN: &str = env!("CARGO_BIN_EXE_harness");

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

async fn send_json(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = if status == 200 { "OK" } else { "Error" };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn send_sse_deltas(stream: &mut TcpStream, deltas: &[Value], include_done: bool) {
    let mut body = String::new();
    for d in deltas {
        body.push_str(&format!("data: {}\n\n", serde_json::to_string(d).unwrap()));
    }
    if include_done {
        body.push_str("data: [DONE]\n\n");
    }
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(head.as_bytes()).await;
    for chunk in body.as_bytes().chunks(19) {
        let _ = stream.write_all(chunk).await;
        let _ = stream.flush().await;
    }
    let _ = stream.shutdown().await;
}

fn text_delta(text: &str, finish: Option<&str>) -> Value {
    match finish {
        Some(f) => {
            json!({"choices": [{"delta": {"role": "assistant", "content": text}, "finish_reason": f}]})
        }
        None => json!({"choices": [{"delta": {"role": "assistant", "content": text}}]}),
    }
}

fn tool_call_delta(call_id: &str, name: &str, arguments: &str, finish: Option<&str>) -> Value {
    let mut choice = json!({
        "delta": {
            "role": "assistant",
            "tool_calls": [{
                "index": 0,
                "id": call_id,
                "type": "function",
                "function": {"name": name, "arguments": arguments}
            }]
        }
    });
    if let Some(f) = finish {
        choice["finish_reason"] = json!(f);
    }
    json!({"choices": [choice]})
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

struct TestServer {
    base_url: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

async fn start_server(writer_count: usize) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let requests_bg = requests.clone();
    let barrier = if writer_count > 0 {
        Some(Arc::new(Barrier::new(writer_count)))
    } else {
        None
    };
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let requests = requests_bg.clone();
            let barrier = barrier.clone();
            tokio::spawn(async move {
                let Some((method, path, body)) = read_http_request(&mut stream).await else {
                    return;
                };
                if method == "GET" && path.ends_with("/models") {
                    send_json(
                        &mut stream,
                        200,
                        &json!({"object": "list", "data": [{"id": "fake-model"}]}).to_string(),
                    )
                    .await;
                    return;
                }
                if method != "POST" || !path.ends_with("/chat/completions") {
                    send_json(&mut stream, 404, "{\"error\":{\"message\":\"not found\"}}").await;
                    return;
                }
                requests.lock().unwrap().push(body.clone());
                let user = last_user_content(&body);
                let stream_enabled = body.get("stream").and_then(Value::as_bool).unwrap_or(false);

                if user.contains("hang") {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    return;
                }
                if user.contains("http-error-") {
                    let code = user
                        .split("http-error-")
                        .nth(1)
                        .and_then(|s| s.split_whitespace().next())
                        .and_then(|s| s.parse::<u16>().ok())
                        .unwrap_or(500);
                    send_json(
                        &mut stream,
                        code,
                        &json!({"error": {"message": format!("synthetic status {code}")}})
                            .to_string(),
                    )
                    .await;
                    return;
                }
                if user.contains("malformed-json") {
                    send_json(&mut stream, 200, "{not valid json").await;
                    return;
                }
                if user.starts_with("writer-") {
                    if let Some(barrier) = &barrier {
                        barrier.wait().await;
                    }
                    send_sse_deltas(
                        &mut stream,
                        &[
                            text_delta(&format!("reply to {user}"), None),
                            json!({"choices": [{"delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}}),
                        ],
                        true,
                    )
                    .await;
                    return;
                }
                if user.contains("seed") {
                    send_sse_deltas(
                        &mut stream,
                        &[
                            text_delta("seed reply", None),
                            json!({"choices": [{"delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}}),
                        ],
                        true,
                    )
                    .await;
                    return;
                }
                if user.contains("length-test") {
                    send_sse_deltas(&mut stream, &[text_delta("PARTIAL", Some("length"))], true)
                        .await;
                    return;
                }
                if user.contains("missing-finish") {
                    send_sse_deltas(&mut stream, &[text_delta("PARTIAL", None)], true).await;
                    return;
                }
                if user.contains("interrupted-stream") {
                    send_sse_deltas(&mut stream, &[text_delta("PARTIAL", None)], false).await;
                    return;
                }
                if user.contains("truncated-tool-args") {
                    send_sse_deltas(
                        &mut stream,
                        &[
                            text_delta("working", None),
                            tool_call_delta(
                                "call_bad",
                                "write_file",
                                "{\"path\":\"should-not-exist.txt\",\"content\":\"NOT-",
                                Some("tool_calls"),
                            ),
                        ],
                        true,
                    )
                    .await;
                    return;
                }
                if user.contains("truncated-tool") {
                    send_sse_deltas(
                        &mut stream,
                        &[
                            text_delta("working", None),
                            tool_call_delta(
                                "call_len",
                                "write_file",
                                "{\"path\":\"should-not-exist.txt\",\"content\":\"x\"}",
                                Some("length"),
                            ),
                        ],
                        true,
                    )
                    .await;
                    return;
                }
                if user.contains("content-filter") {
                    send_sse_deltas(
                        &mut stream,
                        &[text_delta("PARTIAL", Some("content_filter"))],
                        true,
                    )
                    .await;
                    return;
                }
                if user.contains("empty-choices") {
                    send_json(&mut stream, 200, &json!({"choices": []}).to_string()).await;
                    return;
                }
                if user.contains("missing-message") {
                    send_json(
                        &mut stream,
                        200,
                        &json!({"choices": [{"finish_reason": "stop"}]}).to_string(),
                    )
                    .await;
                    return;
                }
                if user.contains("null-message") {
                    let response = json!({
                        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": null}}],
                        "usage": {"prompt_tokens": 2, "completion_tokens": 0, "total_tokens": 2}
                    });
                    send_json(&mut stream, 200, &response.to_string()).await;
                    return;
                }
                if user.contains("whitespace-empty") {
                    send_sse_deltas(&mut stream, &[text_delta("   \n\t ", Some("stop"))], true)
                        .await;
                    return;
                }
                if user.contains("empty-text") {
                    send_sse_deltas(
                        &mut stream,
                        &[json!({"choices": [{"delta": {"role": "assistant"}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 2, "completion_tokens": 0, "total_tokens": 2}})],
                        true,
                    )
                    .await;
                    return;
                }
                if !stream_enabled || !user.contains("force-stream") {
                    // Non-streaming JSON response (used by deepseek_chat / regular JSON clients).
                    if stream_enabled && !user.contains("json-body") {
                        // Normal streaming chat response.
                        send_sse_deltas(
                            &mut stream,
                            &[
                                text_delta("OK", None),
                                json!({"choices": [{"delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}}),
                            ],
                            true,
                        )
                        .await;
                    } else {
                        let response = json!({
                            "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "OK"}}],
                            "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}
                        });
                        send_json(&mut stream, 200, &response.to_string()).await;
                    }
                    return;
                }
                send_sse_deltas(
                    &mut stream,
                    &[
                        text_delta("OK", None),
                        json!({"choices": [{"delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3}}),
                    ],
                    true,
                )
                .await;
            });
        }
    });
    TestServer {
        base_url: format!("http://{addr}/v1"),
        requests,
    }
}

fn write_config(dir: &Path, base_url: &str) -> PathBuf {
    let cfg = dir.join("config.json");
    std::fs::write(
        &cfg,
        serde_json::to_string_pretty(&json!({
            "data_dir": dir.join("data"),
            "freefall": {"enabled": false, "auto_discover": false},
            "harness": {"base_url": base_url, "model": "fake-model", "auto_discover_local": false, "max_steps": 8, "request_timeout_secs": 15},
            "agents": {"program": "true", "use_opencode_flags": false}
        }))
        .unwrap(),
    )
    .unwrap();
    cfg
}

fn clean_command(cfg: &Path, ws: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.arg("--config")
        .arg(cfg)
        .arg("--workspace")
        .arg(ws)
        .args(args)
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("HARNESS_HOOK")
        .env_remove("HARNESS_DISABLE_HOOKS")
        .env_remove("HARNESS_TRUST_PROJECT_HOOKS")
        .env_remove("HARNESS_TRUST_HOOKS")
        .env("RUST_LOG", "error")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    cmd
}

async fn run_cli(cfg: &Path, ws: &Path, args: &[&str]) -> std::process::Output {
    clean_command(cfg, ws, args)
        .output()
        .await
        .expect("spawn harness")
}

fn parse_json_stdout(out: &std::process::Output) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not one JSON document ({e}):\n{stdout}"))
}

fn session_path(dir: &Path, session_id: &str) -> PathBuf {
    dir.join("data/sessions").join(format!("{session_id}.json"))
}

async fn create_seed_session(_dir: &Path, ws: &Path, cfg: &Path) -> String {
    let out = run_cli(cfg, ws, &["run", "--format", "json", "seed"]).await;
    assert!(
        out.status.success(),
        "seed run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let result = parse_json_stdout(&out);
    assert_eq!(result["result"], "seed reply", "{result}");
    result["session_id"].as_str().unwrap().to_string()
}

async fn run_concurrent_writers(writer_count: usize) {
    let server = start_server(writer_count).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path(), &server.base_url);
    let session_id = create_seed_session(dir.path(), &ws, &cfg).await;

    let mut children = Vec::new();
    for idx in 0..writer_count {
        let prompt = format!("writer-{idx}");
        let child = clean_command(
            &cfg,
            &ws,
            &["run", "--resume", &session_id, "--format", "json", &prompt],
        )
        .spawn()
        .expect("spawn concurrent writer");
        children.push((prompt, child));
    }
    let mut outputs = Vec::new();
    for (prompt, child) in children {
        let out = child.wait_with_output().await.expect("wait writer");
        assert!(
            out.status.success(),
            "writer {prompt} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let value = parse_json_stdout(&out);
        assert_eq!(value["is_error"], false, "{value}");
        assert_eq!(value["session_id"], session_id, "{value}");
        assert_eq!(value["result"], format!("reply to {prompt}"), "{value}");
        outputs.push((prompt, value));
    }

    // Every accepted turn must survive exactly once in the persisted session.
    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(session_path(dir.path(), &session_id)).unwrap(),
    )
    .unwrap();
    let messages = record["messages"].as_array().unwrap();
    assert_eq!(
        messages.len(),
        2 + writer_count * 2,
        "expected seed turn + {writer_count} concurrent turns; got {} messages: {record:?}",
        messages.len()
    );
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"], "seed");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["content"], "seed reply");
    for idx in 0..writer_count {
        let prompt = format!("writer-{idx}");
        let reply = format!("reply to {prompt}");
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["role"] == "user" && m["content"] == prompt)
                .count(),
            1,
            "missing/duplicate user turn {prompt}: {record:?}"
        );
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["role"] == "assistant" && m["content"] == reply)
                .count(),
            1,
            "missing/duplicate assistant reply for {prompt}: {record:?}"
        );
    }
    let mut message_ids: Vec<String> = messages
        .iter()
        .map(|m| m["id"].as_str().unwrap_or("").to_string())
        .collect();
    assert!(
        message_ids.iter().all(|id| !id.is_empty()),
        "missing message IDs: {record:?}"
    );
    message_ids.sort();
    message_ids.dedup();
    assert_eq!(
        message_ids.len(),
        2 + writer_count * 2,
        "duplicate message IDs"
    );

    // Event sequence numbers are unique and monotonic; operation IDs are unique.
    let events = record["events"].as_array().unwrap();
    let mut prev = 0u64;
    for event in events {
        let seq = event["seq"].as_u64().unwrap();
        assert!(seq > prev, "non-monotonic event seq in {record:?}");
        prev = seq;
        assert!(event["id"].as_str().map(|s| !s.is_empty()).unwrap_or(false));
    }
    let started: Vec<&str> = events
        .iter()
        .filter(|e| e["type"] == "turn_started")
        .filter_map(|e| e["operation_id"].as_str())
        .collect();
    let completed: Vec<&str> = events
        .iter()
        .filter(|e| e["type"] == "turn_completed")
        .filter_map(|e| e["operation_id"].as_str())
        .collect();
    assert_eq!(started.len(), 1 + writer_count, "{record:?}");
    assert_eq!(completed.len(), 1 + writer_count, "{record:?}");
    let unique_started: std::collections::HashSet<_> = started.iter().collect();
    assert_eq!(
        unique_started.len(),
        started.len(),
        "duplicate operation IDs"
    );
    for op in &started {
        assert!(
            completed.contains(op),
            "operation {op} has no completion event"
        );
    }
    assert_eq!(
        record["revision"].as_u64().unwrap(),
        4 + (writer_count as u64) * 3,
        "unexpected revision after serialized turn commits: {record:?}"
    );

    // Concurrent export returns one complete, parseable record matching disk.
    let out = run_cli(&cfg, &ws, &["session", "export", &session_id]).await;
    assert!(
        out.status.success(),
        "export failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let exported = parse_json_stdout(&out);
    assert_eq!(exported["revision"], record["revision"]);
    assert_eq!(
        exported["messages"].as_array().unwrap().len(),
        2 + writer_count * 2
    );
    assert_eq!(
        exported["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].clone())
            .collect::<Vec<_>>(),
        messages.iter().map(|m| m["id"].clone()).collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_simultaneous_cli_writers_preserve_both_turns() {
    run_concurrent_writers(2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_simultaneous_cli_writers_preserve_all_turns() {
    run_concurrent_writers(10).await;
}

fn new_session_store(dir: &Path, ws: &Path) -> (Arc<ann_harness::sessions::SessionStore>, PathBuf) {
    std::fs::create_dir_all(ws).unwrap();
    let data = dir.join("data");
    let store = ann_harness::sessions::SessionStore::open(&data, ws).unwrap();
    (store, data)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn one_hundred_concurrent_store_transactions_merge_without_loss() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let (store, data) = new_session_store(dir.path(), &ws);
    let session = store.create_session(&ws, Some("stress")).unwrap();
    let stores: Vec<Arc<ann_harness::sessions::SessionStore>> = (0..10)
        .map(|_| ann_harness::sessions::SessionStore::open(&data, &ws).unwrap())
        .collect();
    let session_id = session.id.clone();
    let mut tasks = Vec::new();
    for idx in 0..100usize {
        let store = stores[idx % stores.len()].clone();
        let session_id = session_id.clone();
        tasks.push(tokio::spawn(async move {
            store
                .append_event(&session_id, "stress", json!({"idx": idx}))
                .unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let record = store.get(&session_id).unwrap();
    let stress: Vec<usize> = record
        .events
        .iter()
        .filter(|e| e.kind == "stress")
        .map(|e| e.data["idx"].as_u64().unwrap() as usize)
        .collect();
    assert_eq!(stress.len(), 100);
    let unique: std::collections::HashSet<_> = stress.iter().copied().collect();
    assert_eq!(unique.len(), 100);
    for idx in 0..100 {
        assert!(unique.contains(&idx), "missing stress event {idx}");
    }
    let mut ids: Vec<&str> = record.events.iter().map(|e| e.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), record.events.len(), "duplicate event ids");
    let mut prev = 0;
    for event in &record.events {
        assert!(event.seq > prev);
        prev = event.seq;
    }
    assert_eq!(record.revision, 101);
}

#[tokio::test]
async fn duplicate_operation_ids_and_stale_reservations_are_rejected_explicitly() {
    use ann_harness::chat::SessionUsage;
    use ann_harness::sessions::{TurnFinalize, TurnToolEvent};
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let (store, _data) = new_session_store(dir.path(), &ws);
    let session = store.create_session(&ws, None).unwrap();
    let id = session.id;

    // Duplicate operation ID is rejected before a second model call/reservation
    // and cannot duplicate the reserved user message.
    let first = store
        .begin_turn(&id, "op-duplicate", json!("hello"))
        .unwrap();
    let dup = store
        .begin_turn(&id, "op-duplicate", json!("hello"))
        .unwrap_err();
    assert!(dup.to_string().contains("duplicate operation_id"), "{dup}");
    assert_eq!(store.get(&id).unwrap().messages.len(), 1);

    let finalize = |answer: &str| TurnFinalize {
        assistant_content: json!(answer),
        tool_events: vec![TurnToolEvent {
            step: 1,
            tool: "read_file".into(),
            arguments: json!({"path": "a"}),
            output: "ok".into(),
            is_error: false,
        }],
        outcome: "completed".into(),
        stop_reason: "completed".into(),
        provider_finish_reason: Some("stop".into()),
        usage_delta: Some(SessionUsage {
            prompt_tokens: 2,
            completion_tokens: 1,
            total_tokens: 3,
            requests: 1,
            turns: 1,
            tool_calls: 1,
            ..Default::default()
        }),

        context: None,
    };
    let commit = store.finalize_turn(&first, finalize("done")).unwrap();
    assert!(!commit.duplicate);
    let repeated = store.finalize_turn(&first, finalize("done")).unwrap();
    assert!(repeated.duplicate);
    assert_eq!(repeated.assistant_message_id, commit.assistant_message_id);
    let after = store.get(&id).unwrap();
    assert_eq!(after.messages.len(), 2);
    assert_eq!(after.usage.total_tokens, 3);
    // Abort after commit is an idempotent no-op and cannot remove committed data.
    let rev = store
        .abort_turn(&first, "turn_error", json!({"error": "late"}), None)
        .unwrap();
    assert_eq!(rev, after.revision);
    assert_eq!(store.get(&id).unwrap().messages.len(), 2);

    // A reservation invalidated by a concurrent conversation replacement/rollback
    // is rejected explicitly instead of overwriting the newer history.
    let stale = store
        .begin_turn(&id, "op-stale", json!("stale turn"))
        .unwrap();
    store
        .replace_conversation_messages(&id, &[json!({"role": "user", "content": "rolled back"})])
        .unwrap();
    let conflict = store
        .finalize_turn(&stale, finalize("stale answer"))
        .unwrap_err();
    assert!(
        conflict.to_string().contains("session conflict"),
        "{conflict}"
    );
    let latest = store.get(&id).unwrap();
    assert_eq!(latest.messages.len(), 1);
    assert_eq!(latest.messages[0].content, "rolled back");
}

#[tokio::test]
async fn interrupted_write_temp_files_are_ignored_and_main_record_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let (store, data) = new_session_store(dir.path(), &ws);
    let session = store.create_session(&ws, None).unwrap();
    store
        .append_message(&session.id, "user", json!("persisted"))
        .unwrap();
    // Simulate a crash leaving a partial temp file next to the committed record.
    let sessions = data.join("sessions");
    let orphan = sessions.join(format!(".{}.json.tmp-99999-0", session.id));
    std::fs::write(&orphan, "{\"id\":\"truncated").unwrap();

    let reopened = ann_harness::sessions::SessionStore::open(&data, &ws).unwrap();
    let loaded = reopened.get(&session.id).unwrap();
    assert_eq!(loaded.messages.len(), 1);
    assert_eq!(loaded.messages[0].content, "persisted");
    assert!(loaded.revision >= 2);

    // A corrupt/truncated committed record returns an explicit error.
    let corrupt = sessions.join("ses-corrupt-record.json");
    std::fs::write(&corrupt, "{\"id\":\"ses-corrupt-record\"").unwrap();
    let err = reopened.get("ses-corrupt-record").unwrap_err();
    assert!(
        err.to_string().contains("corrupt") || err.to_string().contains("truncated"),
        "{err}"
    );
}

async fn run_one_shot(
    _dir: &Path,
    ws: &Path,
    cfg: &Path,
    prompt: &str,
) -> (std::process::Output, Value) {
    let out = run_cli(cfg, ws, &["run", "--format", "json", prompt]).await;
    let value = parse_json_stdout(&out);
    (out, value)
}

#[tokio::test]
async fn truncated_provider_response_is_incomplete_nonzero_and_never_executes_tools() {
    let server = start_server(0).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path(), &server.base_url);

    let (out, value) = run_one_shot(dir.path(), &ws, &cfg, "length-test").await;
    assert_eq!(
        out.status.code(),
        Some(1),
        "truncated output must exit nonzero: {value}"
    );
    assert_eq!(value["type"], "result", "{value}");
    assert_eq!(value["subtype"], "error_output_truncated", "{value}");
    assert_eq!(value["is_error"], true, "{value}");
    assert_eq!(value["outcome"], "output_truncated", "{value}");
    assert_eq!(value["stop_reason"], "output_truncated", "{value}");
    assert_eq!(
        value["result"], "PARTIAL",
        "partial text must be preserved: {value}"
    );
    assert_eq!(value["termination"], "length_exceeded", "{value}");
    assert_eq!(value["provider_finish_reason"], "length", "{value}");

    // The partial assistant response is persisted as recoverable history.
    let session_id = value["session_id"].as_str().unwrap();
    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(session_path(dir.path(), session_id)).unwrap(),
    )
    .unwrap();
    let messages = record["messages"].as_array().unwrap();
    assert!(
        messages
            .iter()
            .any(|m| m["role"] == "assistant" && m["content"] == "PARTIAL"),
        "{record:?}"
    );
    assert!(
        record["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["type"] == "turn_completed" && e["data"]["outcome"] == "output_truncated"),
        "{record:?}"
    );

    // Missing finish_reason / interrupted stream are distinct incomplete states.
    let (out, value) = run_one_shot(dir.path(), &ws, &cfg, "missing-finish").await;
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!(value["outcome"], "partially_completed", "{value}");
    assert_eq!(value["stop_reason"], "unknown_termination", "{value}");
    assert_eq!(value["termination"], "unknown", "{value}");
    assert_eq!(value["result"], "PARTIAL", "{value}");

    let (out, value) = run_one_shot(dir.path(), &ws, &cfg, "interrupted-stream").await;
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!(value["subtype"], "error_interrupted_stream", "{value}");
    assert_eq!(value["termination"], "interrupted_stream", "{value}");
    assert_eq!(value["result"], "PARTIAL", "{value}");

    let (out, value) = run_one_shot(dir.path(), &ws, &cfg, "content-filter").await;
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!(value["subtype"], "error_content_filtered", "{value}");
    assert_eq!(value["termination"], "content_filtered", "{value}");

    // A length-truncated response carrying a complete tool call must not execute.
    let probe = ws.join("should-not-exist.txt");
    let (out, value) = run_one_shot(dir.path(), &ws, &cfg, "truncated-tool").await;
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!(value["subtype"], "error_output_truncated", "{value}");
    assert_eq!(value["tool_calls"].as_array().unwrap().len(), 0, "{value}");
    assert!(!probe.exists(), "truncated response executed a tool");

    // Truncated/invalid tool arguments never execute either.
    let (out, value) = run_one_shot(dir.path(), &ws, &cfg, "truncated-tool-args").await;
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!(value["subtype"], "error_invalid_response", "{value}");
    assert_eq!(value["stop_reason"], "invalid_tool_arguments", "{value}");
    assert_eq!(value["outcome"], "invalid_provider_response", "{value}");
    assert!(!probe.exists(), "invalid tool arguments executed a tool");

    // Non-streaming deepseek_chat rejects truncation/empty instead of returning success.
    let call = run_cli(
        &cfg,
        &ws,
        &[
            "call",
            "deepseek_chat",
            "--args",
            r#"{"prompt":"length-test"}"#,
        ],
    )
    .await;
    assert!(
        !call.status.success(),
        "deepseek_chat truncation must fail: {}",
        String::from_utf8_lossy(&call.stdout)
    );
}

#[tokio::test]
async fn empty_model_responses_retry_boundedly_then_fail_structured() {
    let server = start_server(0).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path(), &server.base_url);

    for prompt in ["empty-text", "whitespace-empty", "null-message"] {
        let before = server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|b| last_user_content(b).contains(prompt))
            .count();
        let (out, value) = run_one_shot(dir.path(), &ws, &cfg, prompt).await;
        assert_eq!(
            out.status.code(),
            Some(1),
            "empty response `{prompt}` must exit nonzero: {value}"
        );
        assert_eq!(value["subtype"], "error_empty_response", "{value}");
        assert_eq!(value["is_error"], true, "{value}");
        assert_eq!(value["outcome"], "invalid_provider_response", "{value}");
        assert_eq!(value["stop_reason"], "empty_response", "{value}");
        assert_eq!(value["result"], "", "{value}");
        let after = server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|b| last_user_content(b).contains(prompt))
            .count();
        assert_eq!(
            after - before,
            2,
            "empty response `{prompt}` must have exactly one bounded retry (2 total attempts)"
        );
        // Empty/whitespace turns are not persisted as dangling user/assistant messages.
        let session_id = value["session_id"].as_str().unwrap();
        let record: Value = serde_json::from_str(
            &std::fs::read_to_string(session_path(dir.path(), session_id)).unwrap(),
        )
        .unwrap();
        assert!(
            record["messages"].as_array().unwrap().is_empty(),
            "dangling empty turn: {record:?}"
        );
    }

    // Structurally invalid JSON responses fail explicitly with nonzero exit.
    for (prompt, needle) in [
        ("empty-choices", "empty choices"),
        ("missing-message", "missing"),
    ] {
        let (out, value) = run_one_shot(dir.path(), &ws, &cfg, prompt).await;
        assert_eq!(out.status.code(), Some(1), "{prompt}: {value}");
        assert_eq!(value["type"], "result", "{value}");
        assert_eq!(value["is_error"], true, "{value}");
        let msg = value["result"].as_str().unwrap_or("");
        assert!(
            msg.contains(needle),
            "expected `{needle}` in error: {value}"
        );
    }

    // Non-streaming empty deepseek_chat is also rejected.
    let call = run_cli(
        &cfg,
        &ws,
        &[
            "call",
            "deepseek_chat",
            "--args",
            r#"{"prompt":"null-message"}"#,
        ],
    )
    .await;
    assert!(
        !call.status.success(),
        "empty deepseek_chat response must fail"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_export_and_fork_snapshots_are_atomic_and_consistent() {
    let server = start_server(2).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path(), &server.base_url);
    let session_id = create_seed_session(dir.path(), &ws, &cfg).await;

    let mut writers = Vec::new();
    for idx in 0..2 {
        let prompt = format!("writer-{idx}");
        let child = clean_command(
            &cfg,
            &ws,
            &["run", "--resume", &session_id, "--format", "json", &prompt],
        )
        .spawn()
        .unwrap();
        writers.push((prompt, child));
    }

    // Export repeatedly while writers are in-flight; every snapshot must parse
    // and remain bounded to complete committed turns.
    let cfg_export = cfg.clone();
    let ws_export = ws.clone();
    let sid_export = session_id.clone();
    let export_task = tokio::spawn(async move {
        let mut seen_valid = 0usize;
        for _ in 0..8 {
            let out = run_cli(&cfg_export, &ws_export, &["session", "export", &sid_export]).await;
            assert!(
                out.status.success(),
                "concurrent export failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let record = parse_json_stdout(&out);
            assert_eq!(record["id"], sid_export, "{record:?}");
            let messages = record["messages"].as_array().unwrap();
            assert!(
                (2..=6).contains(&messages.len()),
                "export saw partial/corrupt message set: {record:?}"
            );
            assert_eq!(messages[0]["content"], "seed", "{record:?}");
            assert!(record["revision"].as_u64().unwrap() >= 3, "{record:?}");
            seen_valid += 1;
        }
        seen_valid
    });

    // Fork the session from its latest committed snapshot while writers run.
    let fork_out = run_cli(
        &cfg,
        &ws,
        &[
            "run",
            "--resume",
            &session_id,
            "--fork-session",
            "--format",
            "json",
            "seed",
        ],
    )
    .await;
    assert!(
        fork_out.status.success(),
        "concurrent fork failed: stdout={} stderr={}",
        String::from_utf8_lossy(&fork_out.stdout),
        String::from_utf8_lossy(&fork_out.stderr)
    );
    let fork_result = parse_json_stdout(&fork_out);
    let fork_id = fork_result["session_id"].as_str().unwrap();
    assert_ne!(fork_id, session_id, "{fork_result}");
    assert_eq!(fork_result["is_error"], false, "{fork_result}");
    let fork_record: Value =
        serde_json::from_str(&std::fs::read_to_string(session_path(dir.path(), fork_id)).unwrap())
            .unwrap();
    let fork_messages = fork_record["messages"].as_array().unwrap();
    assert!(
        fork_messages.len() >= 4,
        "fork lost copied or new messages: {fork_record}"
    );
    assert!(
        fork_messages.iter().any(|m| m["content"] == "seed reply"),
        "{fork_record}"
    );

    for (prompt, child) in writers {
        let out = child.wait_with_output().await.unwrap();
        assert!(
            out.status.success(),
            "writer {prompt} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let value = parse_json_stdout(&out);
        assert_eq!(value["is_error"], false, "{value}");
    }
    assert_eq!(export_task.await.unwrap(), 8);

    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(session_path(dir.path(), &session_id)).unwrap(),
    )
    .unwrap();
    let messages = record["messages"].as_array().unwrap();
    assert_eq!(
        messages.len(),
        6,
        "concurrent fork/export/writers lost messages: {record:?}"
    );
    for idx in 0..2 {
        let prompt = format!("writer-{idx}");
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["role"] == "user" && m["content"] == prompt)
                .count(),
            1,
            "{record:?}"
        );
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["role"] == "assistant" && m["content"] == format!("reply to {prompt}"))
                .count(),
            1,
            "{record:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn process_killed_after_reservation_recovers_on_restart() {
    let server = start_server(0).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path(), &server.base_url);
    let session_id = create_seed_session(dir.path(), &ws, &cfg).await;

    let mut child = clean_command(
        &cfg,
        &ws,
        &["run", "--resume", &session_id, "--format", "json", "hang"],
    )
    .spawn()
    .unwrap();
    // Wait until the killed process has durably reserved its user turn.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Ok(text) = std::fs::read_to_string(session_path(dir.path(), &session_id)) {
            if let Ok(record) = serde_json::from_str::<Value>(&text) {
                if record["messages"]
                    .as_array()
                    .map(|m| m.iter().any(|msg| msg["content"] == "hang"))
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "reservation was not persisted"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    child.kill().await.expect("kill in-flight writer");
    let _ = child.wait().await;

    // Restart and append another turn; the interrupted reserved turn remains a
    // valid, parseable pending user record and does not block unrelated writes.
    let out = run_cli(
        &cfg,
        &ws,
        &["run", "--resume", &session_id, "--format", "json", "seed"],
    )
    .await;
    assert!(
        out.status.success(),
        "restart after killed writer failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let result = parse_json_stdout(&out);
    assert_eq!(result["result"], "seed reply", "{result}");
    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(session_path(dir.path(), &session_id)).unwrap(),
    )
    .unwrap();
    let messages = record["messages"].as_array().unwrap();
    assert!(
        messages
            .iter()
            .any(|m| m["role"] == "user" && m["content"] == "hang"),
        "{record:?}"
    );
    assert!(
        messages
            .iter()
            .filter(|m| m["role"] == "user" && m["content"] == "seed")
            .count()
            >= 1,
        "{record:?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m["role"] == "assistant" && m["content"] == "seed reply"),
        "{record:?}"
    );
    let mut ids: Vec<&str> = messages.iter().map(|m| m["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        ids.len(),
        messages.len(),
        "duplicate ids after crash recovery"
    );
    // Existing export remains valid.
    let export = run_cli(&cfg, &ws, &["session", "export", &session_id]).await;
    assert!(export.status.success());
    let _ = parse_json_stdout(&export);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_abort_and_finalize_produce_one_terminal_outcome() {
    use ann_harness::chat::SessionUsage;
    use ann_harness::sessions::{TurnFinalize, TurnToolEvent};
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let (store, data) = new_session_store(dir.path(), &ws);
    let session = store.create_session(&ws, None).unwrap();
    let id = session.id;
    for iteration in 0..8 {
        let reservation = store
            .begin_turn(
                &id,
                &format!("op-race-{iteration}"),
                json!(format!("turn {iteration}")),
            )
            .unwrap();
        let store_a = ann_harness::sessions::SessionStore::open(&data, &ws).unwrap();
        let store_b = ann_harness::sessions::SessionStore::open(&data, &ws).unwrap();
        let res_a = reservation.clone();
        let res_b = reservation.clone();
        let barrier = Arc::new(Barrier::new(2));
        let b1 = barrier.clone();
        let t1 = tokio::spawn(async move {
            b1.wait().await;
            store_a.finalize_turn(
                &res_a,
                TurnFinalize {
                    assistant_content: json!("final answer"),
                    tool_events: vec![TurnToolEvent {
                        step: 1,
                        tool: "read_file".into(),
                        arguments: json!({}),
                        output: "ok".into(),
                        is_error: false,
                    }],
                    outcome: "completed".into(),
                    stop_reason: "completed".into(),
                    provider_finish_reason: Some("stop".into()),
                    usage_delta: Some(SessionUsage {
                        total_tokens: 1,
                        ..Default::default()
                    }),

                    context: None,
                },
            )
        });
        let b2 = barrier.clone();
        let t2 = tokio::spawn(async move {
            b2.wait().await;
            store_b.abort_turn(
                &res_b,
                "turn_error",
                json!({"error": "cancelled concurrently"}),
                Some(&SessionUsage {
                    total_tokens: 1,
                    ..Default::default()
                }),
            )
        });
        let finalized = t1.await.unwrap();
        let aborted = t2.await.unwrap();
        assert!(
            aborted.is_ok(),
            "abort must be idempotent/successful: {:?}",
            aborted.err()
        );
        let record = store.get(&id).unwrap();
        let completed_events = record
            .events
            .iter()
            .filter(|e| {
                e.operation_id.as_deref() == Some(format!("op-race-{iteration}").as_str())
                    && e.kind == "turn_completed"
            })
            .count();
        let aborted_events = record
            .events
            .iter()
            .filter(|e| {
                e.operation_id.as_deref() == Some(format!("op-race-{iteration}").as_str())
                    && matches!(
                        e.kind.as_str(),
                        "turn_error" | "turn_cancelled" | "turn_aborted"
                    )
            })
            .count();
        match finalized {
            Ok(_) => {
                assert_eq!(
                    completed_events, 1,
                    "finalize winner must have one completion: {record:?}"
                );
                assert_eq!(
                    aborted_events, 0,
                    "abort after finalize must not add terminal event: {record:?}"
                );
                assert!(
                    record.messages.iter().any(|m| m.operation_id.as_deref()
                        == Some(format!("op-race-{iteration}").as_str())
                        && m.role == "assistant"),
                    "{record:?}"
                );
            }
            Err(err) => {
                let err = err.to_string();
                assert!(
                    err.contains("session conflict"),
                    "loser must fail explicitly: {err}"
                );
                assert_eq!(completed_events, 0, "{record:?}");
                assert_eq!(
                    aborted_events, 1,
                    "abort winner must have one terminal event: {record:?}"
                );
                assert!(
                    !record.messages.iter().any(|m| m.operation_id.as_deref()
                        == Some(format!("op-race-{iteration}").as_str())),
                    "aborted turn left messages: {record:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn legacy_session_migration_and_read_only_persistence_failure_are_safe() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let data = dir.path().join("data");
    let sessions_dir = data.join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let legacy_id = "ses-legacy-001";
    let legacy = json!({
        "id": legacy_id,
        "workspace_id": "ws-legacy",
        "workspace_root": ws.to_string_lossy(),
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-01T00:00:00Z",
        "messages": [
            {"role": "user", "content": "old question", "timestamp": "2026-01-01T00:00:01Z"},
            {"role": "assistant", "content": "old answer", "timestamp": "2026-01-01T00:00:02Z"}
        ],
        "events": [
            {"seq": 1, "type": "message", "timestamp": "2026-01-01T00:00:01Z", "data": {"role": "user"}},
            {"seq": 1, "type": "message", "timestamp": "2026-01-01T00:00:02Z", "data": {"role": "assistant"}}
        ],
        "next_seq": 1
    });
    std::fs::write(
        sessions_dir.join(format!("{legacy_id}.json")),
        serde_json::to_string_pretty(&legacy).unwrap(),
    )
    .unwrap();
    let store = ann_harness::sessions::SessionStore::open(&data, &ws).unwrap();
    let migrated = store.get(legacy_id).unwrap();
    assert_eq!(migrated.revision, 1);
    assert_eq!(migrated.messages.len(), 2);
    assert!(migrated.messages.iter().all(|m| !m.id.is_empty()));
    assert_ne!(migrated.messages[0].id, migrated.messages[1].id);
    assert_eq!(migrated.events[0].seq, 1);
    assert_eq!(
        migrated.events[1].seq, 2,
        "out-of-order duplicate seq must be normalized"
    );
    assert!(migrated.events.iter().all(|e| !e.id.is_empty()));
    assert!(migrated.next_seq >= 3);
    store
        .append_message(legacy_id, "user", json!("new question"))
        .unwrap();
    let persisted: Value = serde_json::from_str(
        &std::fs::read_to_string(sessions_dir.join(format!("{legacy_id}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(persisted["revision"], 2);
    assert!(persisted["messages"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["id"].as_str().map(|s| !s.is_empty()).unwrap_or(false)));
    assert!(persisted["events"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["id"].as_str().map(|s| !s.is_empty()).unwrap_or(false)));

    // Read-only sessions directory: persistence fails explicitly and leaves the
    // last committed revision intact (skipped when running as root).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let before = store.get(legacy_id).unwrap();
        std::fs::set_permissions(&sessions_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let probe = sessions_dir.join(".probe-write");
        let writable = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok();
        if !writable {
            let err = store
                .append_message(legacy_id, "user", json!("must fail"))
                .unwrap_err();
            assert!(!err.to_string().is_empty());
        }
        let _ = std::fs::remove_file(&probe);
        std::fs::set_permissions(&sessions_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let after = store.get(legacy_id).unwrap();
        if !writable {
            assert_eq!(after.revision, before.revision);
            assert_eq!(after.messages.len(), before.messages.len());
        }
    }
}

#[tokio::test]
async fn provider_http_error_statuses_and_malformed_json_exit_nonzero_with_structured_errors() {
    let server = start_server(0).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path(), &server.base_url);
    for status in ["400", "401", "403", "404", "429", "500", "503"] {
        let prompt = format!("http-error-{status}");
        let (out, value) = run_one_shot(dir.path(), &ws, &cfg, &prompt).await;
        assert_eq!(
            out.status.code(),
            Some(1),
            "HTTP {status} must exit 1: {value}"
        );
        assert_eq!(value["type"], "result", "{value}");
        assert_eq!(value["is_error"], true, "{value}");
        let msg = value["result"].as_str().unwrap_or("");
        assert!(msg.contains(status), "expected status {status} in {value}");
    }
    let (out, value) = run_one_shot(dir.path(), &ws, &cfg, "malformed-json").await;
    assert_eq!(out.status.code(), Some(1), "{value}");
    assert_eq!(value["type"], "result", "{value}");
    assert_eq!(value["is_error"], true, "{value}");
    let msg = value["result"].as_str().unwrap_or("");
    assert!(msg.contains("parsing LLM response JSON"), "{value}");
}

#[tokio::test]
async fn independent_sessions_do_not_interfere_under_concurrency() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let (store, data) = new_session_store(dir.path(), &ws);
    let a = store.create_session(&ws, Some("session A")).unwrap();
    let b = store.create_session(&ws, Some("session B")).unwrap();
    let stores: Vec<Arc<ann_harness::sessions::SessionStore>> = (0..4)
        .map(|_| ann_harness::sessions::SessionStore::open(&data, &ws).unwrap())
        .collect();
    let mut tasks = Vec::new();
    for idx in 0..40usize {
        let store = stores[idx % stores.len()].clone();
        let (id, prefix) = if idx % 2 == 0 {
            (a.id.clone(), "a")
        } else {
            (b.id.clone(), "b")
        };
        tasks.push(tokio::spawn(async move {
            store
                .append_event(&id, "stress", json!({"side": prefix, "idx": idx}))
                .unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let rec_a = store.get(&a.id).unwrap();
    let rec_b = store.get(&b.id).unwrap();
    assert_eq!(rec_a.events.len(), 20);
    assert_eq!(rec_b.events.len(), 20);
    assert!(rec_a.events.iter().all(|e| e.data["side"] == "a"));
    assert!(rec_b.events.iter().all(|e| e.data["side"] == "b"));
    assert_eq!(rec_a.revision, 21);
    assert_eq!(rec_b.revision, 21);
    let ids_a: std::collections::HashSet<_> = rec_a.events.iter().map(|e| e.id.clone()).collect();
    let ids_b: std::collections::HashSet<_> = rec_b.events.iter().map(|e| e.id.clone()).collect();
    assert!(
        ids_a.is_disjoint(&ids_b),
        "event IDs must be globally unique across sessions"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn desktop_store_and_cli_writer_merge_concurrent_turns() {
    use ann_harness::chat::SessionUsage;
    use ann_harness::sessions::{TurnFinalize, TurnToolEvent};
    let server = start_server(1).await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path(), &server.base_url);
    let session_id = create_seed_session(dir.path(), &ws, &cfg).await;

    // Simulate the desktop process holding a shared SessionStore while a CLI
    // process writes to the same session concurrently.
    let desktop = ann_harness::sessions::SessionStore::open(&dir.path().join("data"), &ws).unwrap();
    let desktop_res = desktop
        .begin_turn(&session_id, "desktop-op-1", json!("desktop prompt"))
        .unwrap();
    let child = clean_command(
        &cfg,
        &ws,
        &[
            "run",
            "--resume",
            &session_id,
            "--format",
            "json",
            "writer-cli",
        ],
    )
    .spawn()
    .unwrap();
    // Finalize the desktop turn while the CLI request is in flight/committing.
    desktop
        .finalize_turn(
            &desktop_res,
            TurnFinalize {
                assistant_content: json!("desktop reply"),
                tool_events: vec![TurnToolEvent {
                    step: 1,
                    tool: "read_file".into(),
                    arguments: json!({"path": "note.txt"}),
                    output: "ok".into(),
                    is_error: false,
                }],
                outcome: "completed".into(),
                stop_reason: "completed".into(),
                provider_finish_reason: Some("stop".into()),
                usage_delta: Some(SessionUsage {
                    prompt_tokens: 1,
                    completion_tokens: 1,
                    total_tokens: 2,
                    requests: 1,
                    turns: 1,
                    tool_calls: 1,
                    ..Default::default()
                }),

                context: None,
            },
        )
        .unwrap();
    let out = child.wait_with_output().await.unwrap();
    assert!(
        out.status.success(),
        "CLI writer failed alongside desktop store: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let value = parse_json_stdout(&out);
    assert_eq!(value["is_error"], false, "{value}");
    let record: Value = serde_json::from_str(
        &std::fs::read_to_string(session_path(dir.path(), &session_id)).unwrap(),
    )
    .unwrap();
    let messages = record["messages"].as_array().unwrap();
    assert_eq!(
        messages.len(),
        6,
        "desktop/CLI concurrent turn lost: {record:?}"
    );
    for expected in ["seed", "desktop prompt", "writer-cli"] {
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["role"] == "user" && m["content"] == expected)
                .count(),
            1,
            "missing/duplicate {expected}: {record:?}"
        );
    }
    for expected in ["seed reply", "desktop reply", "reply to writer-cli"] {
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["role"] == "assistant" && m["content"] == expected)
                .count(),
            1,
            "missing/duplicate {expected}: {record:?}"
        );
    }
}
