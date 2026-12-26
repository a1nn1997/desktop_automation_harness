//! End-to-end tests for the streaming, tool-calling chat agent against a fake
//! OpenAI-compatible HTTP server (SSE streaming + tool calls + history).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ann_harness::chat::{AgentEvent, ChatSession};
use ann_harness::tools::fs::Workspace;
use ann_harness::tools::harness::{HarnessConfig, ModelGateway};
use ann_harness::tools::ToolRegistry;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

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
    // Stream in a few separate writes so the client exercises chunk assembly.
    for chunk in body.as_bytes().chunks(23) {
        let _ = stream.write_all(chunk).await;
        let _ = stream.flush().await;
    }
    let _ = stream.shutdown().await;
}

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
                let Some((method, path, body)) = read_request(&mut stream).await else {
                    return;
                };
                if method == "GET" && path.ends_with("/models") {
                    send_json(
                        &mut stream,
                        json!({"object": "list", "data": [{"id": "fake-model"}, {"id": "qwen3.5:4b"}]}),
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
                requests.lock().unwrap().push(body.clone());
                let messages = body
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let last_user_idx = messages
                    .iter()
                    .rposition(|m| m.get("role").and_then(Value::as_str) == Some("user"))
                    .unwrap_or(0);
                let user_text = messages
                    .get(last_user_idx)
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let tool_after_user = messages[last_user_idx..]
                    .iter()
                    .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"));

                if user_text == "split-unicode" {
                    let line = "data: {\"choices\":[{\"delta\":{\"content\":\"hello 🌍 café 東京\"},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]";
                    let cut = line.find('🌍').unwrap() + 1;
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await.unwrap();
                    stream.write_all(&line.as_bytes()[..cut]).await.unwrap();
                    stream.flush().await.unwrap();
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    stream.write_all(&line.as_bytes()[cut..]).await.unwrap();
                    return;
                }

                if user_text.contains("cancel-me") {
                    // Send headers and one partial delta, then stall. A cancelled
                    // client must drop the stream promptly and ignore the late delta.
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(head.as_bytes()).await;
                    let first = json!({"choices": [{"delta": {"role": "assistant", "content": "partial "}}]});
                    let _ = stream
                        .write_all(format!("data: {}\n\n", first).as_bytes())
                        .await;
                    let _ = stream.flush().await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    let late = json!({"choices": [{"delta": {"content": "LATE_AFTER_CANCEL"}, "finish_reason": "stop"}]});
                    let _ = stream
                        .write_all(format!("data: {}\n\n", late).as_bytes())
                        .await;
                    let _ = stream.write_all(b"data: [DONE]\n\n").await;
                    let _ = stream.shutdown().await;
                    return;
                }
                if user_text.contains("cancel-two-tools") {
                    if !tool_after_user {
                        send_sse(
                            &mut stream,
                            &[
                                json!({"choices": [{"delta": {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_slow", "type": "function", "function": {"name": "slow_tool", "arguments": "{}"}}, {"index": 1, "id": "call_mutate", "type": "function", "function": {"name": "mutate_tool", "arguments": "{}"}}]}}]}),
                                json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
                            ],
                        )
                        .await;
                    } else {
                        send_sse(
                            &mut stream,
                            &[
                                json!({"choices": [{"delta": {"content": "unexpected completion"}, "finish_reason": "stop"}]}),
                            ],
                        )
                        .await;
                    }
                    return;
                }
                if user_text.contains("second") {
                    send_sse(
                        &mut stream,
                        &[
                            json!({"choices": [{"delta": {"role": "assistant", "content": "Second "}}]}),
                            json!({"choices": [{"delta": {"content": "answer."}, "finish_reason": "stop"}]}),
                        ],
                    )
                    .await;
                    return;
                }
                if !tool_after_user {
                    // Request a tool call to read_file("note.txt"), streamed in fragments.
                    send_sse(
                        &mut stream,
                        &[
                            json!({"choices": [{"delta": {"role": "assistant", "content": "Let me read it. "}}]}),
                            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":"}}]}}]}),
                            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"note.txt\"}"}}]}, "finish_reason": "tool_calls"}]}),
                        ],
                    )
                    .await;
                } else {
                    send_sse(
                        &mut stream,
                        &[
                            json!({"choices": [{"delta": {"content": "The file says: "}}]}),
                            json!({"choices": [{"delta": {"content": "hello harness."}, "finish_reason": "stop"}], "usage": {"total_tokens": 12}}),
                        ],
                    )
                    .await;
                }
            });
        }
    });
    (format!("http://{addr}/v1"), requests)
}

#[tokio::test]
async fn streaming_agent_calls_tools_and_keeps_history() {
    let (base_url, requests) = start_fake_model().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "hello harness\n").unwrap();

    let ws = Arc::new(Workspace::new(dir.path()).unwrap());
    let registry = ToolRegistry::new();
    ann_harness::tools::fs::register(&registry, ws.clone());

    let harness = ModelGateway::new(HarnessConfig {
        base_url,
        model: "fake-model".into(),
        auto_discover_local: false,
        ..Default::default()
    })
    .unwrap();

    // Model listing works against the OpenAI-compatible endpoint.
    let models = harness.list_models().await.unwrap();
    assert_eq!(
        models,
        vec!["fake-model".to_string(), "qwen3.5:4b".to_string()]
    );
    harness.set_model("qwen3.5:4b");
    assert_eq!(harness.config().model, "qwen3.5:4b");

    let mut session = ChatSession::new(dir.path(), &registry.names());
    let mut events: Vec<AgentEvent> = Vec::new();
    let result = session
        .send(
            &harness,
            &registry,
            "read note.txt",
            None,
            None,
            &mut |ev| events.push(ev),
        )
        .await
        .unwrap();
    assert_eq!(result.stop_reason, "completed");
    assert_eq!(result.steps.len(), 1);
    assert_eq!(result.steps[0].tool, "read_file");
    assert!(!result.steps[0].is_error, "{:?}", result.steps[0]);
    assert!(
        result.steps[0].output.contains("hello harness"),
        "{:?}",
        result.steps[0]
    );
    assert_eq!(result.answer.trim(), "The file says: hello harness.");

    // Streaming text and visible tool-call events were emitted.
    let streamed: String = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(streamed.contains("Let me read it."), "{streamed}");
    assert!(streamed.contains("The file says:"), "{streamed}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolStart { tool, .. } if tool == "read_file")),
        "{events:?}"
    );
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolEnd { tool, is_error: false, .. } if tool == "read_file")), "{events:?}");

    // The conversation kept the user message, assistant tool call and tool result.
    assert!(session
        .messages
        .iter()
        .any(|m| m["role"] == "assistant" && m.get("tool_calls").is_some()));
    assert!(session.messages.iter().any(|m| m["role"] == "tool"
        && m["content"]
            .as_str()
            .unwrap_or("")
            .contains("hello harness")));

    // Second turn sends the full history back to the model.
    let mut sink = |_ev: AgentEvent| {};
    let second = session
        .send(
            &harness,
            &registry,
            "second question",
            None,
            None,
            &mut sink,
        )
        .await
        .unwrap();
    assert_eq!(second.answer, "Second answer.");
    let recorded = requests.lock().unwrap();
    let last = recorded.last().unwrap();
    assert_eq!(last["model"], "qwen3.5:4b");
    assert_eq!(last["stream"], true);
    // Local endpoints default to reasoning_effort=none for fast, tool-capable replies.
    assert_eq!(last["reasoning_effort"], "none");
    let msgs = last["messages"].as_array().unwrap();
    assert!(
        msgs.iter().any(|m| m["role"] == "tool"),
        "second request should include prior tool result: {last}"
    );
    assert!(
        msgs.iter()
            .any(|m| m["role"] == "user" && m["content"] == "read note.txt"),
        "{last}"
    );
    // Tools were offered to the model.
    assert!(
        last["tools"]
            .as_array()
            .map(|t| !t.is_empty())
            .unwrap_or(false),
        "{last}"
    );
    assert!(last["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "read_file"));
}

#[tokio::test]
async fn chat_errors_roll_back_the_user_turn() {
    // Point at a closed port: the request fails and history stays empty.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let harness = ModelGateway::new(HarnessConfig {
        base_url: format!("http://{addr}/v1"),
        model: "fake-model".into(),
        auto_discover_local: false,
        request_timeout_secs: 5,
        ..Default::default()
    })
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ws = Arc::new(Workspace::new(dir.path()).unwrap());
    let registry = ToolRegistry::new();
    ann_harness::tools::fs::register(&registry, ws);
    let mut session = ChatSession::new(dir.path(), &registry.names());
    let mut sink = |_ev: AgentEvent| {};
    let err = session
        .send(&harness, &registry, "hello", None, None, &mut sink)
        .await
        .unwrap_err();
    assert!(!format!("{err:#}").is_empty());
    assert!(
        session.messages.is_empty(),
        "failed turn should be rolled back"
    );
}

#[tokio::test]
async fn skill_catalog_and_explicit_invocation_reach_the_model() {
    let (base_url, requests) = start_fake_model().await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let skill_dir = ws.join(".harness/skills/demo-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Demo skill for the e2e chat test\n---\nFollow the demo steps.",
    )
    .unwrap();

    let skills = ann_harness::skills::SkillRegistry::new(
        &ws,
        ann_harness::skills::SkillsConfig {
            skills_home: Some(dir.path().join("dsh-home")),
            agents_home: Some(dir.path().join("agents-home")),
            ..Default::default()
        },
    );
    let plugins = ann_harness::plugins::PluginManager::load(
        &ws,
        &dir.path().join("data"),
        &ann_harness::plugins::PluginsConfig::default(),
    )
    .unwrap();
    let registry = ToolRegistry::new();
    let workspace = Arc::new(Workspace::new(&ws).unwrap());
    ann_harness::tools::fs::register(&registry, workspace);
    ann_harness::skills::register_tools(&registry, skills.clone());
    plugins.apply(&registry, &skills);

    let harness = ModelGateway::new(HarnessConfig {
        base_url,
        model: "fake-model".into(),
        auto_discover_local: false,
        ..Default::default()
    })
    .unwrap();
    let mut session = ChatSession::new(&ws, &registry.names()).with_integrations(skills, plugins);
    let mut sink = |_ev: AgentEvent| {};
    // The fake model answers any message containing "second" immediately.
    let result = session
        .send(
            &harness,
            &registry,
            "second use /demo-skill",
            None,
            None,
            &mut sink,
        )
        .await
        .unwrap();
    assert_eq!(result.answer, "Second answer.");

    let recorded = requests.lock().unwrap();
    let last = recorded.last().unwrap();
    let msgs = last["messages"].as_array().unwrap();
    let system = msgs[0]["content"].as_str().unwrap();
    assert!(system.contains("<available_skills>"), "{system}");
    assert!(
        system.contains("- `demo-skill`: Demo skill for the e2e chat test"),
        "{system}"
    );
    let user = msgs
        .iter()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .unwrap_or("");
    assert!(
        user.contains("<skill_content name=\"demo-skill\">"),
        "{user}"
    );
    assert!(user.contains("Follow the demo steps."), "{user}");
    assert!(user.ends_with("second use /demo-skill"), "{user}");
}

#[tokio::test]
async fn cancellation_aborts_delayed_stream_quickly_and_rolls_back_turn() {
    let (base_url, _requests) = start_fake_model().await;
    let dir = tempfile::tempdir().unwrap();
    let ws = Arc::new(Workspace::new(dir.path()).unwrap());
    let registry = ToolRegistry::new();
    ann_harness::tools::fs::register(&registry, ws);
    let harness = ModelGateway::new(HarnessConfig {
        base_url,
        model: "fake-model".into(),
        auto_discover_local: false,
        ..Default::default()
    })
    .unwrap();
    let mut session = ChatSession::new(dir.path(), &registry.names());
    let flag = session.cancel_flag.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        flag.store(true, Ordering::SeqCst);
    });
    let mut events: Vec<AgentEvent> = Vec::new();
    let started = Instant::now();
    let result = session
        .send(&harness, &registry, "cancel-me", None, None, &mut |ev| {
            events.push(ev)
        })
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(result.stop_reason, "cancelled");
    assert!(
        elapsed < Duration::from_secs(2),
        "cancel did not interrupt delayed stream promptly: {elapsed:?}"
    );
    assert!(
        session.messages.is_empty(),
        "cancelled turn must roll back partial conversation state: {:?}",
        session.messages
    );
    let streamed: String = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        !streamed.contains("LATE_AFTER_CANCEL"),
        "late delta emitted after cancellation: {streamed}"
    );
}

#[tokio::test]
async fn cancellation_between_tool_calls_prevents_subsequent_mutation() {
    let (base_url, _requests) = start_fake_model().await;
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let registry = ToolRegistry::new();
    let slow_calls = Arc::new(AtomicUsize::new(0));
    let slow_calls_reg = slow_calls.clone();
    registry.register_fn(
        "slow_tool",
        "Sleep briefly to simulate a long-running tool.",
        json!({"type": "object", "properties": {}}),
        move |_| {
            let calls = slow_calls_reg.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(250)).await;
                Ok(ann_harness::mcp::protocol::CallToolResult::text(
                    "slow done",
                ))
            }
        },
    );
    let mutate_calls = Arc::new(AtomicUsize::new(0));
    let mutate_calls_reg = mutate_calls.clone();
    let marker = ws.join("mutated.txt");
    let marker_reg = marker.clone();
    registry.register_fn(
        "mutate_tool",
        "Write a marker file (must not run after cancellation).",
        json!({"type": "object", "properties": {}}),
        move |_| {
            let calls = mutate_calls_reg.clone();
            let marker = marker_reg.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                std::fs::write(&marker, "mutated").unwrap();
                Ok(ann_harness::mcp::protocol::CallToolResult::text("mutated"))
            }
        },
    );
    let harness = ModelGateway::new(HarnessConfig {
        base_url,
        model: "fake-model".into(),
        auto_discover_local: false,
        ..Default::default()
    })
    .unwrap();
    let mut session = ChatSession::new(&ws, &registry.names());
    let cancel_flag = session.cancel_flag.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        cancel_flag.store(true, Ordering::SeqCst);
    });
    let mut sink = |_ev: AgentEvent| {};
    let result = session
        .send(
            &harness,
            &registry,
            "cancel-two-tools",
            None,
            None,
            &mut sink,
        )
        .await
        .unwrap();
    assert_eq!(result.stop_reason, "cancelled");
    assert_eq!(slow_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        mutate_calls.load(Ordering::SeqCst),
        0,
        "second tool call must not run after cancellation"
    );
    assert!(
        !marker.exists(),
        "cancellation allowed a subsequent mutation"
    );
    assert!(
        session.messages.is_empty(),
        "cancelled turn must be rolled back: {:?}",
        session.messages
    );
}

#[tokio::test]
async fn fragmented_utf8_survives_streaming_and_final_response() {
    let (base_url, _) = start_fake_model().await;
    let harness = ModelGateway::new(HarnessConfig {
        base_url,
        model: "fake-model".into(),
        auto_discover_local: false,
        ..Default::default()
    })
    .unwrap();
    let mut session = ChatSession::default();
    let mut text = String::new();
    let result = session
        .send(
            &harness,
            &ToolRegistry::new(),
            "split-unicode",
            None,
            None,
            &mut |event| {
                if let AgentEvent::TextDelta(s) = event {
                    text.push_str(&s);
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(text, "hello 🌍 café 東京");
    assert_eq!(result.answer, text);
}
