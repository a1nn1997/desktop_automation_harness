//! HTTP MCP transport + web tools tests against a local axum server.

use std::sync::Arc;

use ann_harness::mcp::http;
use ann_harness::mcp::{McpClient, McpServer, ServerInfo};
use ann_harness::tools::fs::{self as fs_tools, Workspace};
use ann_harness::tools::web_tools::{self, WebConfig};
use ann_harness::tools::ToolRegistry;
use axum::extract::Form;
use axum::response::Html;
use axum::routing::{get, post};
use serde_json::{json, Value};

const PAGE: &str = r#"<html><head><title>Local Page</title><style>.x{}</style></head>
<body><h1>Welcome</h1><script>steal()</script><p>Hello &amp; goodbye</p></body></html>"#;

const DDG: &str = r#"
<div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fdocs&amp;rut=x">Example Docs</a>
<a class="result__snippet">Docs for <b>examples</b></a></div>
<div class="result"><a rel="nofollow" class="result__a" href="https://rust-lang.org/">Rust</a>
<a class="result__snippet">Rust language</a></div>
"#;

async fn page() -> Html<&'static str> {
    Html(PAGE)
}

async fn search(Form(form): Form<std::collections::HashMap<String, String>>) -> Html<String> {
    let q = form.get("q").cloned().unwrap_or_default();
    Html(format!(
        "<html><body><div>query:{q}</div>{DDG}</body></html>"
    ))
}

#[tokio::test]
async fn http_mcp_requires_token_and_serves_json_rpc() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Arc::new(Workspace::new(dir.path()).unwrap());
    let registry = Arc::new(ToolRegistry::new());
    fs_tools::register(&registry, ws.clone());
    let server = McpServer::new(registry.clone(), ServerInfo::default());
    let app = http::router(server.clone(), Some("s3cret-token".into()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let client = reqwest::Client::new();

    // /health is open
    let h: Value = client
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(h["status"], "ok");
    assert_eq!(h["server"], "ann-harness");

    // /mcp without the bearer token is rejected
    let unauthorized = client
        .post(format!("{base}/mcp"))
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), 401);

    // Authorized single request
    let init: Value = client
        .post(format!("{base}/mcp"))
        .bearer_auth("s3cret-token")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");

    // Notification -> 202 Accepted with empty body
    let note = client
        .post(format!("{base}/mcp"))
        .bearer_auth("s3cret-token")
        .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .send()
        .await
        .unwrap();
    assert_eq!(note.status(), 202);

    // Batch request -> array response of the same length
    let batch: Value = client
        .post(format!("{base}/mcp"))
        .bearer_auth("s3cret-token")
        .json(&json!([
            {"jsonrpc":"2.0","id":10,"method":"ping"},
            {"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"write_file","arguments":{"path":"http.txt","content":"over http"}}},
            {"jsonrpc":"2.0","method":"notifications/initialized"}
        ]))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let arr = batch.as_array().unwrap();
    assert_eq!(
        arr.len(),
        2,
        "notification must not produce a response: {batch}"
    );
    assert_eq!(arr[0]["result"], json!({}));
    assert!(arr[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("http.txt"));
    assert_eq!(
        std::fs::read_to_string(ws.root().join("http.txt")).unwrap(),
        "over http"
    );

    // GET /mcp is not an SSE endpoint
    let get_resp = client.get(format!("{base}/mcp")).send().await.unwrap();
    assert_eq!(get_resp.status().as_u16(), 405);

    // The HTTP transport works through our own MCP client (and reject a bad token)
    let downstream = McpClient::connect_http(
        "local-ide",
        &format!("{base}/mcp"),
        Some("s3cret-token".into()),
    )
    .await
    .unwrap();
    assert!(downstream
        .cached_tools()
        .iter()
        .any(|t| t.name == "read_file"));
    let call = downstream
        .call_tool("read_file", json!({"path": "http.txt"}))
        .await
        .unwrap();
    assert_eq!(call.joined_text(), "over http");

    let bad = McpClient::connect_http("bad", &format!("{base}/mcp"), Some("wrong".into())).await;
    assert!(bad.is_err());
}

#[tokio::test]
async fn web_fetch_and_search_tools_work_against_local_server() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");

    let dir = tempfile::tempdir().unwrap();
    let ws = Arc::new(Workspace::new(dir.path()).unwrap());
    let registry = Arc::new(ToolRegistry::new());
    fs_tools::register(&registry, ws);
    let web_cfg = WebConfig {
        ddg_endpoint: format!("{base}/search"),
        allow_private_addresses: true,
        ..Default::default()
    };
    web_tools::register(&registry, web_cfg).unwrap();
    let server = McpServer::new(registry.clone(), ServerInfo::default());

    let app = http::router(server, None)
        .route("/page", get(page))
        .route("/search", post(search));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // web_fetch: HTML is stripped to readable text
    let fetched = registry
        .call("web_fetch", json!({"url": format!("{base}/page")}))
        .await
        .unwrap();
    assert!(!fetched.is_error, "{}", fetched.joined_text());
    let text = fetched.joined_text();
    assert!(text.contains("# Local Page"), "{text}");
    assert!(text.contains("Welcome"), "{text}");
    assert!(text.contains("Hello & goodbye"), "{text}");
    assert!(!text.contains("steal()"), "{text}");
    assert!(!text.contains("<h1>"), "{text}");

    // raw=true returns original markup
    let raw = registry
        .call(
            "web_fetch",
            json!({"url": format!("{base}/page"), "raw": true}),
        )
        .await
        .unwrap();
    assert!(raw.joined_text().contains("<h1>Welcome</h1>"));

    // max_chars truncation
    let short = registry
        .call(
            "web_fetch",
            json!({"url": format!("{base}/page"), "max_chars": 60}),
        )
        .await
        .unwrap();
    assert!(
        short.joined_text().contains("truncated at 60 chars"),
        "{}",
        short.joined_text()
    );

    // non-2xx and bad URLs are tool errors
    let missing = registry
        .call("web_fetch", json!({"url": format!("{base}/missing")}))
        .await
        .unwrap();
    assert!(missing.is_error);
    let bad = registry
        .call("web_fetch", json!({"url": "not a url"}))
        .await
        .unwrap();
    assert!(bad.is_error);

    // web_search parses the DuckDuckGo-style results page from the local endpoint
    let found = registry
        .call("web_search", json!({"query": "example docs", "count": 2}))
        .await
        .unwrap();
    assert!(!found.is_error, "{}", found.joined_text());
    let out = found.joined_text();
    assert!(out.contains("Example Docs"), "{out}");
    assert!(out.contains("https://example.org/docs"), "{out}");
    assert!(out.contains("Docs for examples"), "{out}");
    assert!(out.contains("https://rust-lang.org/"), "{out}");
}

#[tokio::test]
async fn http_universal_gateway_exposes_openai_compatible_models_and_chat() {
    use ann_harness::tools::harness::{HarnessConfig, ModelGateway};
    use axum::routing::get as axum_get;

    // Loopback upstream implementing the standard OpenAI-compatible surface.
    let upstream = axum::Router::new()
        .route(
            "/v1/models",
            axum_get(|| async { axum::Json(json!({"object": "list", "data": [{"id": "demo-model"}]})) }),
        )
        .route(
            "/v1/chat/completions",
            post(|axum::Json(body): axum::Json<Value>| async move {
                let model = body["model"].as_str().unwrap_or("demo-model").to_string();
                axum::Json(json!({
                    "id": "upstream-1",
                    "object": "chat.completion",
                    "model": model,
                    "choices": [{
                        "index": 0,
                        "finish_reason": "stop",
                        "message": {"role": "assistant", "content": format!("echo: {}", body["messages"][0]["content"].as_str().unwrap_or(""))}
                    }],
                    "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}
                }))
            }),
        );
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let ws = Arc::new(Workspace::new(dir.path()).unwrap());
    let registry = Arc::new(ToolRegistry::new());
    fs_tools::register(&registry, ws);
    let gateway = ModelGateway::new(HarnessConfig {
        api_key: Some("test-key".into()),
        base_url: format!("http://{upstream_addr}/v1"),
        model: "demo-model".into(),
        auto_discover_local: false,
        ..Default::default()
    })
    .unwrap();
    let server = McpServer::new(registry, ServerInfo::default()).with_gateway(Arc::new(gateway));
    let app = http::router(server, Some("s3cret-token".into()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let client = reqwest::Client::new();
    // Gateway endpoints share the HTTP bearer-token guard.
    assert_eq!(
        client
            .get(format!("{base}/v1/models"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        401
    );
    let models: Value = client
        .get(format!("{base}/v1/models"))
        .bearer_auth("s3cret-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(models["object"], "list");
    assert!(models["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "demo-model"));

    let completion: Value = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth("s3cret-token")
        .json(&json!({
            "model": "demo-model",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(completion["object"], "chat.completion");
    assert_eq!(
        completion["choices"][0]["message"]["content"],
        "echo: hello"
    );
    assert_eq!(completion["usage"]["total_tokens"], 5);

    let stream_rejected = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth("s3cret-token")
        .json(&json!({
            "model": "demo-model",
            "stream": true,
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stream_rejected.status().as_u16(), 400);

    let health: Value = client
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["gateway"]["model"], "demo-model");
    assert_eq!(health["gateway"]["provider"], "OpenAI-compatible (local)");
}
