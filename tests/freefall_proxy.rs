//! Freefall integration tests using a fake downstream MCP server (Python)
//! that mimics `freefall mcp`'s tool surface.

use std::sync::Arc;

use ann_harness::mcp::McpClient;
use ann_harness::tools::freefall::{self, FreefallConfig};
use ann_harness::tools::ToolRegistry;
use serde_json::{json, Value};

const FAKE_FREEFALL: &str = r#"
import sys, json
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if "id" not in msg:
        continue
    method = msg.get("method")
    params = msg.get("params") or {}
    if method == "initialize":
        res = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake-freefall", "version": "0.0.1"}}
    elif method == "tools/list":
        res = {"tools": [
            {"name": "freefall_observe", "description": "Return the latest frame", "inputSchema": {"type": "object", "properties": {}}},
            {"name": "freefall_run_task", "description": "Start a task", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}},
        ]}
    elif method == "tools/call":
        res = {"content": [{"type": "text", "text": json.dumps({"tool": params.get("name"), "args": params.get("arguments") or {}})}], "isError": False}
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601, "message": "Method not found"}}), flush=True)
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": res}), flush=True)
"#;

fn write_fake(dir: &std::path::Path) -> String {
    let script = dir.join("fake_freefall.py");
    std::fs::write(&script, FAKE_FREEFALL).unwrap();
    script.display().to_string()
}

#[tokio::test]
async fn mcp_client_lists_and_calls_downstream_tools() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_fake(dir.path());

    let client = McpClient::connect_stdio("freefall", "python3", &[script], &[])
        .await
        .unwrap();
    let tools = client.cached_tools();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["freefall_observe", "freefall_run_task"]);

    let result = client
        .call_tool("freefall_run_task", json!({"text": "open the browser"}))
        .await
        .unwrap();
    let payload: Value = serde_json::from_str(&result.joined_text()).unwrap();
    assert_eq!(payload["tool"], "freefall_run_task");
    assert_eq!(payload["args"]["text"], "open the browser");

    // A JSON-RPC error from downstream becomes a client error mentioning the message.
    let err = client.request("nope/nope", json!({})).await.unwrap_err();
    assert!(err.to_string().contains("Method not found"), "{err:#}");
    client.close().await;
}

#[tokio::test]
async fn freefall_register_proxies_tools_and_reports_status() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_fake(dir.path());
    let registry = ToolRegistry::new();
    let cfg = FreefallConfig {
        command: "python3".into(),
        args: vec![script],
        ..Default::default()
    };

    let status = freefall::register(&registry, cfg).await;
    assert!(status.connected, "{status:?}");
    assert_eq!(status.tool_count, 2);

    for name in ["freefall_observe", "freefall_run_task", "freefall_status"] {
        assert!(registry.contains(name), "missing proxied tool {name}");
    }
    let result = registry
        .call("freefall_run_task", json!({"text": "click Apply"}))
        .await
        .unwrap();
    assert!(!result.is_error, "{}", result.joined_text());
    let payload: Value = serde_json::from_str(&result.joined_text()).unwrap();
    assert_eq!(payload["tool"], "freefall_run_task");
    assert_eq!(payload["args"]["text"], "click Apply");

    let status_tool = registry.call("freefall_status", json!({})).await.unwrap();
    let status_json: Value = serde_json::from_str(&status_tool.joined_text()).unwrap();
    assert_eq!(status_json["connected"], true);
    assert_eq!(status_json["tool_count"], 2);
}

#[tokio::test]
async fn missing_freefall_binary_degrades_gracefully() {
    let registry = Arc::new(ToolRegistry::new());
    let cfg = FreefallConfig {
        command: "definitely-not-a-real-freefall-binary".into(),
        auto_discover: false,
        ..Default::default()
    };
    let status = freefall::register(&registry, cfg).await;
    assert!(!status.connected);
    let err = status.error.as_deref().unwrap_or("");
    assert!(
        err.contains("Freefall MCP server not found") || err.contains("failed to spawn"),
        "{status:?}"
    );
    // The status tool still exists and explains the failure.
    let result = registry.call("freefall_status", json!({})).await.unwrap();
    assert!(!result.is_error);
    let payload: Value = serde_json::from_str(&result.joined_text()).unwrap();
    assert_eq!(payload["connected"], false);
}
