//! Final remediation regressions: cross-session delivery (MSG-01), actual
//! multimodal image handling (IMG-01), repeated compaction corrections
//! (MEM-22) and provider error propagation/redaction (ERR-01).

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mcp_ide::chat::{AgentEvent, ChatSession};
use mcp_ide::context::{self, CompactionBackend, CompactionOptions, ContextManager};
use mcp_ide::sessions::{SessionStore, TurnFinalize};
use mcp_ide::tools::fs::Workspace;
use mcp_ide::tools::harness::{HarnessConfig, ModelGateway};
use mcp_ide::tools::ToolRegistry;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone)]
struct MockResponse {
    status: u16,
    content_type: String,
    body: String,
    delay: Duration,
}

type Handler = Arc<dyn Fn(&Value, usize) -> MockResponse + Send + Sync>;

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

fn json_response(status: u16, value: Value) -> MockResponse {
    MockResponse {
        status,
        content_type: "application/json".into(),
        body: serde_json::to_string(&value).unwrap(),
        delay: Duration::ZERO,
    }
}

fn sse_response(chunks: Vec<Value>) -> MockResponse {
    let mut body = String::new();
    for chunk in chunks {
        body.push_str(&format!(
            "data: {}\n\n",
            serde_json::to_string(&chunk).unwrap()
        ));
    }
    body.push_str("data: [DONE]\n\n");
    MockResponse {
        status: 200,
        content_type: "text/event-stream".into(),
        body,
        delay: Duration::ZERO,
    }
}

fn sse_text(text: &str) -> MockResponse {
    sse_response(vec![
        json!({"choices":[{"delta":{"role":"assistant","content":text},"finish_reason":null}]}),
        json!({"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}),
    ])
}

fn sse_tool(name: &str, arguments: Value) -> MockResponse {
    sse_response(vec![
        json!({"choices":[{"delta":{"role":"assistant","tool_calls":[{
            "index": 0,
            "id": "call_fixture",
            "type": "function",
            "function": {"name": name, "arguments": arguments.to_string()}
        }]},"finish_reason":null}]}),
        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}),
    ])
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

async fn start_mock(handler: Handler) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let requests_bg = requests.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let handler = handler.clone();
            let requests = requests_bg.clone();
            tokio::spawn(async move {
                let Some((method, path, body)) = read_http_request(&mut stream).await else {
                    return;
                };
                if method == "GET" && path.ends_with("/models") {
                    let resp = json_response(
                        200,
                        json!({"object":"list","data":[{"id":"fixture"},{"id":"vision-test"}]}),
                    );
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                resp.content_type,
                                resp.body.len(),
                                resp.body
                            )
                            .as_bytes(),
                        )
                        .await;
                    return;
                }
                let index = {
                    let mut guard = requests.lock().unwrap();
                    let idx = guard.len();
                    guard.push(body.clone());
                    idx
                };
                let resp = handler(&body, index);
                if !resp.delay.is_zero() {
                    tokio::time::sleep(resp.delay).await;
                }
                let reason = match resp.status {
                    200 => "OK",
                    400 => "Bad Request",
                    401 => "Unauthorized",
                    403 => "Forbidden",
                    408 => "Request Timeout",
                    429 => "Too Many Requests",
                    500 => "Internal Server Error",
                    503 => "Service Unavailable",
                    _ => "Status",
                };
                let head = format!(
                    "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp.status,
                    reason,
                    resp.content_type,
                    resp.body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(resp.body.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    MockServer {
        base_url: format!("http://{addr}/v1"),
        requests,
    }
}

fn harness_cfg(base_url: &str, model: &str) -> HarnessConfig {
    HarnessConfig {
        base_url: base_url.to_string(),
        model: model.to_string(),
        api_key: Some("sk-config-secret-987654".into()),
        auto_discover_local: false,
        request_timeout_secs: 10,
        context_window_tokens: Some(131_072),
        context_output_reserve_tokens: Some(128),
        ..Default::default()
    }
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn all_message_text(body: &Value) -> String {
    body.get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .map(|m| text_of(m.get("content").unwrap_or(&Value::Null)))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn count_marker(body: &Value, marker: &str) -> usize {
    all_message_text(body).matches(marker).count()
}

fn dsh_scope() -> Option<PathBuf> {
    let candidate = std::env::var("HARNESS_NODE_BRIDGE_ROOT")
        .ok()
        .map(PathBuf::from)?;
    let scope = if candidate
        .join("dsh-compaction-basic/package.json")
        .is_file()
    {
        candidate
    } else if candidate
        .join("@deepseek-ai/dsh-compaction-basic/package.json")
        .is_file()
    {
        candidate.join("@deepseek-ai")
    } else {
        return None;
    };
    if scope.join("dsh-llm/package.json").is_file()
        && scope.join("dsh-session-store/package.json").is_file()
    {
        Some(scope)
    } else {
        None
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbox_claims_are_exclusive_ack_only_on_success_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let data = dir.path().join("data");
    let store = SessionStore::open(&data, &ws).unwrap();
    let rec = store.create_session(&ws, Some("inbox")).unwrap();
    let sid = rec.id.clone();
    store.send_message(&sid, "MSG_UNIQUE_ONE").unwrap();

    // Two concurrent turns reserve and try to claim the queue: exactly one wins.
    let ra = store.begin_turn(&sid, "op-a", json!("turn a")).unwrap();
    let rb = store.begin_turn(&sid, "op-b", json!("turn b")).unwrap();
    let s1 = store.clone();
    let s2 = store.clone();
    let id1 = sid.clone();
    let id2 = sid.clone();
    let t1 = std::thread::spawn(move || s1.claim_inbox(&id1, "op-a").unwrap());
    let t2 = std::thread::spawn(move || s2.claim_inbox(&id2, "op-b").unwrap());
    let a = t1.join().unwrap();
    let b = t2.join().unwrap();
    assert_eq!(
        a.len() + b.len(),
        1,
        "queued message claimed twice: {a:?} {b:?}"
    );
    let (winner_res, winner_id, loser_res) = if !a.is_empty() {
        (ra, "op-a", rb)
    } else {
        (rb, "op-b", ra)
    };
    let loser_id = if winner_id == "op-a" { "op-b" } else { "op-a" };
    // The losing turn cannot see the marker in a second claim attempt.
    let again = store.claim_inbox(&sid, loser_id).unwrap();
    assert!(again.is_empty());
    // Finalizing the loser does not acknowledge the winner's claim.
    let loser = store
        .finalize_turn(
            &loser_res,
            TurnFinalize {
                assistant_content: json!("loser done"),
                tool_events: Vec::new(),
                outcome: "completed".into(),
                stop_reason: "completed".into(),
                provider_finish_reason: None,
                usage_delta: None,
                context: None,
            },
        )
        .unwrap();
    assert!(!loser.duplicate);
    let mid = store.get(&sid).unwrap();
    assert_eq!(
        mid.inbox.len(),
        1,
        "loser must not acknowledge winner delivery"
    );

    // An incomplete/failed successful-commit outcome releases the claim but
    // keeps the message pending for a later successful turn.
    let rf = store
        .begin_turn(&sid, "op-fail", json!("failure turn"))
        .unwrap();
    // The winner still owns the claim, so op-fail cannot claim until winner is
    // aborted/released; abort the winner first to exercise failure handling.
    store
        .abort_turn(&winner_res, "turn_cancelled", json!({}), None)
        .unwrap();
    let claimed_fail = store.claim_inbox(&sid, "op-fail").unwrap();
    assert_eq!(claimed_fail.len(), 1);
    let failed = store
        .finalize_turn(
            &rf,
            TurnFinalize {
                assistant_content: json!("partial failure"),
                tool_events: Vec::new(),
                outcome: "provider_error".into(),
                stop_reason: "provider_error".into(),
                provider_finish_reason: None,
                usage_delta: None,
                context: None,
            },
        )
        .unwrap();
    assert!(!failed.duplicate);
    let after_fail = store.get(&sid).unwrap();
    assert_eq!(
        after_fail.inbox.len(),
        1,
        "failed finalize must not ack delivery"
    );
    assert!(after_fail.inbox[0].get("claimed_by").is_none());

    // Reopen from disk (restart) and deliver with a successful finalize.
    drop(store);
    let reopened = SessionStore::open(&data, &ws).unwrap();
    assert_eq!(reopened.get(&sid).unwrap().inbox.len(), 1);
    let ok_res = reopened
        .begin_turn(&sid, "op-ok", json!("ok turn"))
        .unwrap();
    let claimed = reopened.claim_inbox(&sid, "op-ok").unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0]["message"], "MSG_UNIQUE_ONE");
    let ok = reopened
        .finalize_turn(
            &ok_res,
            TurnFinalize {
                assistant_content: json!("ok"),
                tool_events: Vec::new(),
                outcome: "completed".into(),
                stop_reason: "completed".into(),
                provider_finish_reason: None,
                usage_delta: None,
                context: None,
            },
        )
        .unwrap();
    assert!(!ok.duplicate);
    let done = reopened.get(&sid).unwrap();
    assert!(done.inbox.is_empty());
    assert!(done
        .events
        .iter()
        .any(|e| e.kind == "session_message_delivered" && e.data["message"] == "MSG_UNIQUE_ONE"));
    assert!(reopened.claim_inbox(&sid, "op-ok").unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_session_delivers_queued_message_once_and_releases_on_cancellation() {
    let server = start_mock(Arc::new(|body, _| {
        let prompt = all_message_text(body);
        if prompt.contains("CANCEL_ME") {
            MockResponse {
                delay: Duration::from_millis(400),
                ..sse_text("too late")
            }
        } else {
            sse_text("ok")
        }
    }))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let store = SessionStore::open(&dir.path().join("data"), &ws).unwrap();
    let rec = store.create_session(&ws, Some("chat-delivery")).unwrap();
    let sid = rec.id.clone();
    let harness = ModelGateway::new(harness_cfg(&server.base_url, "fixture")).unwrap();
    let registry = ToolRegistry::new();
    let mut chat = ChatSession::new(&ws, &registry.names());
    chat.system_prompt = "system".into();

    store.send_message(&sid, "QUEUED_MARKER_FIRST").unwrap();
    let res1 = store
        .begin_turn(&sid, "op-1", json!("first user input"))
        .unwrap();
    chat.bind_session_store(store.clone(), sid.clone());
    chat.operation_id = Some("op-1".into());
    let mut sink = |_ev: AgentEvent| {};
    let outcome = chat
        .send(
            &harness,
            &registry,
            "first user input",
            None,
            None,
            &mut sink,
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, "completed");
    store
        .finalize_turn(
            &res1,
            TurnFinalize {
                assistant_content: json!(outcome.answer),
                tool_events: Vec::new(),
                outcome: outcome.outcome.as_str().into(),
                stop_reason: outcome.stop_reason.clone(),
                provider_finish_reason: None,
                usage_delta: None,
                context: Some(chat.context.clone()),
            },
        )
        .unwrap();
    let req1 = server.requests.lock().unwrap()[0].clone();
    assert_eq!(count_marker(&req1, "QUEUED_MARKER_FIRST"), 1, "{req1}");
    assert!(store.get(&sid).unwrap().inbox.is_empty());

    // Cancellation after claim must preserve the message, released for retry.
    store.send_message(&sid, "QUEUED_MARKER_CANCEL").unwrap();
    let res2 = store
        .begin_turn(&sid, "op-cancel", json!("CANCEL_ME"))
        .unwrap();
    let record = store.get(&sid).unwrap();
    chat.restore_context(record.context.clone(), &[]);
    chat.operation_id = Some("op-cancel".into());
    let flag = chat.cancel_flag.clone();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        flag.store(true, Ordering::SeqCst);
    });
    let cancelled = chat
        .send(&harness, &registry, "CANCEL_ME", None, None, &mut sink)
        .await
        .unwrap();
    canceller.await.unwrap();
    assert_eq!(cancelled.stop_reason, "cancelled");
    store
        .abort_turn(&res2, "turn_cancelled", json!({}), None)
        .unwrap();
    drop(store);
    let reopened = SessionStore::open(&dir.path().join("data"), &ws).unwrap();
    let after_cancel = reopened.get(&sid).unwrap();
    assert_eq!(after_cancel.inbox.len(), 1);
    assert_eq!(after_cancel.inbox[0]["message"], "QUEUED_MARKER_CANCEL");
    assert!(after_cancel.inbox[0].get("claimed_by").is_none());

    // Next successful turn receives the preserved marker and acknowledges it.
    let res3 = reopened
        .begin_turn(&sid, "op-retry", json!("retry after cancel"))
        .unwrap();
    let record = reopened.get(&sid).unwrap();
    chat.restore_context(record.context.clone(), &[]);
    chat.operation_id = Some("op-retry".into());
    chat.cancel_flag.store(false, Ordering::SeqCst);
    let outcome = chat
        .send(
            &harness,
            &registry,
            "retry after cancel",
            None,
            None,
            &mut sink,
        )
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, "completed");
    reopened
        .finalize_turn(
            &res3,
            TurnFinalize {
                assistant_content: json!(outcome.answer),
                tool_events: Vec::new(),
                outcome: outcome.outcome.as_str().into(),
                stop_reason: outcome.stop_reason.clone(),
                provider_finish_reason: None,
                usage_delta: None,
                context: Some(chat.context.clone()),
            },
        )
        .unwrap();
    let requests = server.requests.lock().unwrap().clone();
    let retry_req = requests.last().unwrap();
    assert_eq!(
        count_marker(retry_req, "QUEUED_MARKER_CANCEL"),
        1,
        "{retry_req}"
    );
    assert!(reopened.get(&sid).unwrap().inbox.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_image_sends_actual_multimodal_payload_to_vision_model_and_explains_unsupported() {
    let server = start_mock(Arc::new(|body, _| {
        let msgs = body
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let has_tool = msgs
            .iter()
            .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"));
        if has_tool {
            sse_text("finished image inspection")
        } else {
            sse_tool("read_image", json!({"file_path":"pixel.png"}))
        }
    }))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let workspace = Workspace::new(&ws).unwrap();
    // Valid 81-byte 16x16 RGB PNG fixture (complete chunks/CRC/pixel data).
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGElEQVR42mNkEGQgCTAxMIxqGNUwXDUAAGf+ADE+z+cXAAAAAElFTkSuQmCC")
        .unwrap();
    std::fs::write(ws.join("pixel.png"), &png).unwrap();
    let registry = ToolRegistry::new();
    mcp_ide::tools::fs_extended::register(&registry, Arc::new(workspace), dir.path().join("data"));
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png);

    // Vision-capable model receives actual image_url data parts.
    let vision_harness = ModelGateway::new(harness_cfg(&server.base_url, "vision-test")).unwrap();
    let mut vision_chat = ChatSession::new(&ws, &registry.names());
    vision_chat.system_prompt = "system".into();
    let mut sink = |_ev: AgentEvent| {};
    vision_chat
        .send(
            &vision_harness,
            &registry,
            "read pixel.png",
            None,
            None,
            &mut sink,
        )
        .await
        .unwrap();
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        2,
        "expected tool call and follow-up model request"
    );
    let followup = &requests[1];
    let image_parts: Vec<&Value> = followup["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m.get("content").and_then(Value::as_array))
        .flat_map(|parts| parts.iter())
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("image_url"))
        .collect();
    assert_eq!(
        image_parts.len(),
        1,
        "actual image part missing: {followup}"
    );
    assert_eq!(
        image_parts[0]["image_url"]["url"],
        format!("data:image/png;base64,{b64}")
    );
    assert!(
        all_message_text(followup).contains("16x16"),
        "tool description must report validated dimensions: {followup}"
    );
    assert!(vision_chat
        .context
        .history
        .iter()
        .any(|e| e.source == "tool-image"));

    // Text-only / unknown model is handled explicitly: no image bytes are sent.
    let unsupported = ModelGateway::new(harness_cfg(&server.base_url, "deepseek-chat")).unwrap();
    let mut text_chat = ChatSession::new(&ws, &registry.names());
    text_chat.system_prompt = "system".into();
    text_chat
        .send(
            &unsupported,
            &registry,
            "read pixel.png",
            None,
            None,
            &mut sink,
        )
        .await
        .unwrap();
    let requests = server.requests.lock().unwrap().clone();
    let latest = requests.last().unwrap();
    let latest_json = serde_json::to_string(latest).unwrap();
    assert!(!latest_json.contains("image_url"), "{latest_json}");
    assert!(
        !latest_json.contains(&b64),
        "image bytes leaked to text-only model"
    );
    assert!(
        latest_json.contains("MODEL_VISION_UNSUPPORTED")
            && latest_json.contains("does not support image inputs")
            && latest_json.contains("not vision-capable")
            && latest_json.contains("vision_capable=true"),
        "unsupported model needs an actionable explanation: {latest_json}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_truncated_image_never_reaches_provider_or_restored_context_and_valid_image_recovers(
) {
    use base64::Engine as _;
    let server = start_mock(Arc::new(|body, _| {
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
        if last_role == "tool" || (last_role == "user" && last_is_image_parts) {
            return sse_text("finished image inspection");
        }
        let prompt = msgs
            .iter()
            .rev()
            .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            .map(|m| text_of(m.get("content").unwrap_or(&Value::Null)))
            .unwrap_or_default();
        if prompt.contains("invalid") {
            sse_tool("read_image", json!({"file_path":"truncated.png"}))
        } else {
            sse_tool("read_image", json!({"file_path":"valid.png"}))
        }
    }))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let valid = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAAGElEQVR42mNkEGQgCTAxMIxqGNUwXDUAAGf+ADE+z+cXAAAAAElFTkSuQmCC")
        .unwrap();
    assert_eq!(valid.len(), 81);
    let truncated = valid[..33].to_vec();
    std::fs::write(ws.join("valid.png"), &valid).unwrap();
    std::fs::write(ws.join("truncated.png"), &truncated).unwrap();
    let truncated_b64 = base64::engine::general_purpose::STANDARD.encode(&truncated);
    let valid_b64 = base64::engine::general_purpose::STANDARD.encode(&valid);
    let workspace = Workspace::new(&ws).unwrap();
    let registry = ToolRegistry::new();
    mcp_ide::tools::fs_extended::register(&registry, Arc::new(workspace), dir.path().join("data"));
    let harness = ModelGateway::new(harness_cfg(&server.base_url, "vision-test")).unwrap();
    let mut chat = ChatSession::new(&ws, &registry.names());
    chat.system_prompt = "system".into();
    let mut sink = |_ev: AgentEvent| {};

    // IMG-E2E-02: truncated 33-byte PNG is rejected before any image bytes
    // reach the provider request.
    chat.send(
        &harness,
        &registry,
        "invalid image please",
        None,
        None,
        &mut sink,
    )
    .await
    .unwrap();
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    let rejected_followup = &requests[1];
    assert!(
        all_message_text(rejected_followup).contains("IMAGE_TRUNCATED"),
        "{rejected_followup}"
    );
    let rejected_blob = serde_json::to_string(rejected_followup).unwrap();
    assert!(!rejected_blob.contains("image_url"), "{rejected_blob}");
    assert!(
        !rejected_blob.contains(&truncated_b64),
        "truncated image bytes leaked"
    );
    assert!(!chat
        .context
        .history
        .iter()
        .any(|e| e.source == "tool-image"));

    // IMG-E2E-04: a subsequent valid image in the same session succeeds.
    chat.send(
        &harness,
        &registry,
        "valid image please",
        None,
        None,
        &mut sink,
    )
    .await
    .unwrap();
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 4);
    let valid_followup = &requests[3];
    let parts: Vec<&Value> = valid_followup["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m.get("content").and_then(Value::as_array))
        .flat_map(|p| p.iter())
        .filter(|p| p.get("type").and_then(Value::as_str) == Some("image_url"))
        .collect();
    assert_eq!(parts.len(), 1, "{valid_followup}");
    assert_eq!(
        parts[0]["image_url"]["url"],
        format!("data:image/png;base64,{valid_b64}")
    );
    assert!(all_message_text(valid_followup).contains("16x16"));

    // IMG-E2E-07: after serialisation/restart the rejected image bytes are not
    // present in the restored model-visible context; the valid image remains.
    let serialized = serde_json::to_string(&chat.context).unwrap();
    let truncated_url = format!("data:image/png;base64,{truncated_b64}");
    assert!(!serialized.contains(&format!("\"{truncated_url}\"")));
    assert!(serialized.contains("IMAGE_TRUNCATED"));
    let mut restored = ChatSession::default();
    restored.restore_context(chat.context.clone(), &[]);
    restored.system_prompt = "system".into();
    restored
        .send(
            &harness,
            &registry,
            "valid after restart",
            None,
            None,
            &mut sink,
        )
        .await
        .unwrap();
    let requests = server.requests.lock().unwrap().clone();
    let after_restart = serde_json::to_string(requests.last().unwrap()).unwrap();
    assert!(!after_restart.contains(&format!("\"{truncated_url}\"")));
    assert!(after_restart.contains(&valid_b64));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_errors_preserve_underlying_detail_and_redact_secrets() {
    let configured_key = "sk-config-secret-987654";
    let body_secret = "sk-body-secret-123456789";
    let prompt_secret = "PRIVATE_USER_PROMPT_CONTENT_XYZ";
    let server = start_mock(Arc::new(move |body, _| {
        let prompt = all_message_text(body);
        if prompt.contains("OVERFLOW_ME") {
            json_response(
                400,
                json!({"error":{"message":"maximum context length exceeded: 9000 tokens > 8192","code":"context_length_exceeded"}}),
            )
        } else if prompt.contains("TIMEOUT_ME") {
            MockResponse {
                delay: Duration::from_millis(1500),
                ..sse_text("late")
            }
        } else if prompt.contains("SSE_AUTH_ME") {
            sse_response(vec![json!({"error":{"message":format!("Incorrect API key provided: {body_secret}"),"code":"invalid_api_key"}})])
        } else if prompt.contains("AUTH_ME") {
            json_response(
                401,
                json!({"error":{"message":format!("Incorrect API key provided: {body_secret} for {configured_key}; prompt was {prompt_secret}"),"type":"authentication_error","code":"invalid_api_key"}}),
            )
        } else {
            sse_text("ok")
        }
    }))
    .await;
    let mut cfg = harness_cfg(&server.base_url, "fixture");
    cfg.request_timeout_secs = 1;
    let harness = ModelGateway::new(cfg).unwrap();

    let auth = harness
        .chat(
            vec![json!({"role":"user","content":format!("AUTH_ME {prompt_secret}")})],
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(auth.contains("[authentication]"), "{auth}");
    assert!(auth.contains("401"), "{auth}");
    assert!(auth.contains("Incorrect API key provided"), "{auth}");
    assert!(auth.contains("invalid_api_key"), "{auth}");
    for secret in [configured_key, body_secret, prompt_secret] {
        assert!(!auth.contains(secret), "secret leaked in error: {auth}");
    }

    let overflow = harness
        .chat(
            vec![json!({"role":"user","content":"OVERFLOW_ME"})],
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(overflow.contains("[context_overflow]"), "{overflow}");
    assert!(
        overflow.contains("maximum context length exceeded"),
        "{overflow}"
    );

    let timeout = harness
        .chat(
            vec![json!({"role":"user","content":"TIMEOUT_ME"})],
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(timeout.contains("[timeout]"), "{timeout}");

    // In-band SSE provider error also classifies and redacts.
    let mut deltas = Vec::new();
    let sse_resp = harness
        .chat_stream(
            vec![json!({"role":"user","content":"SSE_AUTH_ME"})],
            None,
            None,
            None,
            None,
            &mut |d| deltas.push(d),
        )
        .await
        .unwrap();
    assert_eq!(
        sse_resp.termination,
        mcp_ide::tools::harness::ProviderTermination::ProviderError
    );
    let sse_err = sse_resp.termination_detail.unwrap_or_default();
    assert!(sse_err.contains("[authentication]"), "{sse_err}");
    assert!(sse_err.contains("Incorrect API key provided"), "{sse_err}");
    assert!(!sse_err.contains(body_secret), "{sse_err}");

    // Connection failure to a closed loopback port is classified explicitly.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let dead = ModelGateway::new(harness_cfg(&format!("http://{addr}/v1"), "fixture")).unwrap();
    let conn = dead
        .chat(
            vec![json!({"role":"user","content":"hello"})],
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(conn.contains("[connection]"), "{conn}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dsh_compaction_preserves_provider_error_redacts_and_rejects_ineffective_summary() {
    let Some(scope) = dsh_scope() else {
        eprintln!("skipping real DSH provider-error test: set HARNESS_NODE_BRIDGE_ROOT to installed @deepseek-ai packages");
        return;
    };
    let configured_key = "sk-config-secret-987654";
    let body_secret = "sk-dsh-provider-secret-55555";
    let prompt_secret = "DSH_PRIVATE_MESSAGE_CONTENT";
    let huge_summary = "INEFFECTIVE_HUGE_SUMMARY ".repeat(1200);
    let server = start_mock(Arc::new(move |body, _| {
        let prompt = all_message_text(body);
        if prompt.contains("AUTH_SCENARIO") {
            json_response(
                401,
                json!({"error":{"message":format!("Incorrect API key provided: {body_secret} for {configured_key}; echoed {prompt_secret}"),"code":"invalid_api_key"}}),
            )
        } else if prompt.contains("CONTEXT CHECKPOINT COMPACTION") {
            sse_text(&huge_summary)
        } else {
            sse_text("normal reply")
        }
    }))
    .await;

    let build_context = |first: &str| {
        let mut context = ContextManager::default();
        let mut messages = Vec::new();
        for i in 0..18u64 {
            let content = if i == 0 {
                first.to_string()
            } else {
                format!("Priority goal {i}: preserve detail; constraint never delete data. Extra verbose context sentence {}", "x".repeat(70))
            };
            let msg = json!({
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": content
            });
            context.sync_message(msg.clone(), i, "turn");
            messages.push(msg);
        }
        (context, messages)
    };

    let mut cfg = harness_cfg(&server.base_url, "fixture");
    cfg.compaction_backend = Some("node-bridge".into());
    cfg.node_bridge_root = Some(scope.to_string_lossy().to_string());
    cfg.context_window_tokens = Some(4096);
    cfg.context_input_budget_tokens = Some(1400);
    cfg.context_output_reserve_tokens = Some(128);
    let harness = ModelGateway::new(cfg.clone()).unwrap();

    // Authentication/provider error is preserved and redacted; projection and
    // history are unchanged.
    let first = format!("AUTH_SCENARIO {prompt_secret} priority goal");
    let (mut context, mut messages) = build_context(&first);
    let before = messages.clone();
    let history_before = context.history.clone();
    let err = context::compact_projection(
        &mut context,
        &mut messages,
        &cfg,
        &harness,
        &CompactionOptions {
            request_id: "auth-scenario".into(),
            ..Default::default()
        },
        0,
        true,
    )
    .await
    .unwrap_err();
    assert!(!err.cancelled);
    assert!(err.message.contains("[authentication]"), "{}", err.message);
    assert!(
        err.message.contains("Incorrect API key provided"),
        "{}",
        err.message
    );
    assert!(err.message.contains("401"), "{}", err.message);
    assert!(
        !err.message
            .contains("manual compaction could not produce a smaller summary"),
        "{}",
        err.message
    );
    for secret in [configured_key, body_secret, prompt_secret] {
        assert!(
            !err.message.contains(secret),
            "secret leaked in DSH error: {}",
            err.message
        );
    }
    assert_eq!(messages, before);
    assert_eq!(context.history, history_before);
    assert!(context.compactions.is_empty());

    // A provider summary larger than the compacted input is an ineffective
    // summarization failure, not a crash or silent projection growth.
    let (mut context, mut messages) = build_context("Priority goal zero: preserve detail; constraint never delete data. Extra verbose context sentence");
    let before = messages.clone();
    let err = context::compact_projection(
        &mut context,
        &mut messages,
        &cfg,
        &harness,
        &CompactionOptions {
            request_id: "ineffective-summary".into(),
            ..Default::default()
        },
        0,
        true,
    )
    .await
    .unwrap_err();
    assert!(!err.cancelled);
    assert!(
        err.message.contains("[ineffective_summarization]"),
        "{}",
        err.message
    );
    assert_eq!(messages, before);
    assert!(context.compactions.is_empty());
    assert_eq!(context.last_backend, None);
    assert!(
        context.last_error.is_none(),
        "failed compaction must not record success"
    );
}

#[test]
fn privacy_classifier_unit_accepts_expected_labels() {
    use mcp_ide::tools::harness::{classify_provider_error, ProviderErrorKind};
    assert_eq!(
        classify_provider_error(Some(401), None, "unauthorized"),
        ProviderErrorKind::Authentication
    );
    assert_eq!(
        classify_provider_error(None, Some("TIMEOUT"), "deadline"),
        ProviderErrorKind::Timeout
    );
    assert_eq!(
        classify_provider_error(None, Some("ECONNREFUSED"), "connection refused"),
        ProviderErrorKind::Connection
    );
    assert_eq!(
        classify_provider_error(
            Some(400),
            Some("context_length_exceeded"),
            "maximum context length"
        ),
        ProviderErrorKind::ContextOverflow
    );
    assert_eq!(
        classify_provider_error(
            None,
            Some("summary"),
            "summary is not smaller than the shadowed content"
        ),
        ProviderErrorKind::IneffectiveSummarization
    );
}

#[test]
fn repeated_compaction_correction_projection_is_model_visible_after_restore() {
    // This test drives the shared Rust manager directly across three cycles and
    // checks the restored projection string the model sees, complementing the
    // CLI restart verification in scripts/e2e_remediation.py.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut cfg = harness_cfg("http://127.0.0.1:1/v1", "fixture");
        cfg.compaction_backend = Some("native".into());
        cfg.context_window_tokens = Some(4096);
        cfg.context_input_budget_tokens = Some(2400);
        cfg.context_output_reserve_tokens = Some(128);
        let harness = ModelGateway::new(cfg.clone()).unwrap();
        let mut context = ContextManager {
            requested_backend: CompactionBackend::Native,
            ..Default::default()
        };
        let mut messages = Vec::new();
        for (turn, (user, assistant)) in [
            (
                "Goal: migrate billing to PostgreSQL 16 before March 14.",
                "Understood.",
            ),
            ("Use pgloader for the bulk copy.", "I will use pgloader."),
            (
                "Correction: do not use pgloader; use tools/copy_tables.py instead.",
                "Switching.",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            for msg in [
                json!({"role":"user","content":user}),
                json!({"role":"assistant","content":assistant}),
            ] {
                context.sync_message(msg.clone(), turn as u64, "turn");
                messages.push(msg);
            }
        }
        for i in 0..20u64 {
            let user = format!(
                "filler {i} migration detail and verification checks {}",
                "x".repeat(60)
            );
            for msg in [
                json!({"role":"user","content":user}),
                json!({"role":"assistant","content":format!("noted {i}")}),
            ] {
                context.sync_message(msg.clone(), i + 3, "turn");
                messages.push(msg);
            }
        }
        context::compact_projection(
            &mut context,
            &mut messages,
            &cfg,
            &harness,
            &CompactionOptions::default(),
            0,
            true,
        )
        .await
        .unwrap()
        .expect("compaction");
        let visible = messages
            .iter()
            .filter_map(|m| m["content"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(visible.contains("tools/copy_tables.py"), "{visible}");
        assert!(
            !visible.contains("Use pgloader for the bulk copy"),
            "{visible}"
        );
        let mut restored = ChatSession::default();
        restored.restore_context(context, &[]);
        let restored_visible = restored
            .messages
            .iter()
            .filter_map(|m| m["content"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(restored_visible, visible);
        assert!(
            restored_visible.contains("do not use pgloader"),
            "{restored_visible}"
        );
    });
}
