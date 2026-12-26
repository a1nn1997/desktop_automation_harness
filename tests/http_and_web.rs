//! HTTP MCP transport + web tools tests against a local axum server.

use std::sync::Arc;

use axum::extract::Form;
use axum::response::Html;
use axum::routing::{get, post};
use mcp_ide::mcp::http;
use mcp_ide::mcp::{McpClient, McpServer, ServerInfo};
use mcp_ide::tools::fs::{self as fs_tools, Workspace};
use mcp_ide::tools::web_tools::{self, WebConfig};
use mcp_ide::tools::ToolRegistry;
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
    assert_eq!(h["server"], "mcp-ide");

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
