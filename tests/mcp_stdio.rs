//! End-to-end tests: the compiled `mcp-ide` binary speaking MCP over stdio.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

struct StdioHarness {
    child: Child,
    stdin: ChildStdin,
    lines: tokio::io::Lines<BufReader<ChildStdout>>,
}

impl StdioHarness {
    async fn start(workspace: &Path, config: &Path) -> Self {
        Self::start_with_args(workspace, config, &[]).await
    }

    async fn start_with_args(workspace: &Path, config: &Path, extra: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-ide"))
            .arg("--config")
            .arg(config)
            .arg("--workspace")
            .arg(workspace)
            .arg("serve-stdio")
            .args(extra)
            .env_remove("DEEPSEEK_API_KEY")
            .env("RUST_LOG", "error")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn mcp-ide");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        Self {
            child,
            stdin,
            lines: BufReader::new(stdout).lines(),
        }
    }

    async fn send(&mut self, msg: &Value) {
        let mut line = serde_json::to_string(msg).unwrap();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn send_raw(&mut self, raw: &str) {
        self.stdin.write_all(raw.as_bytes()).await.unwrap();
        self.stdin.write_all(b"\n").await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn recv(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(30), self.lines.next_line())
            .await
            .expect("timed out waiting for server response")
            .expect("read stdout")
            .expect("server closed stdout unexpectedly");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("non-JSON response `{line}`: {e}"))
    }

    async fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let resp = self.recv().await;
        assert_eq!(resp["id"], json!(id), "unexpected response id: {resp}");
        resp
    }

    async fn shutdown(mut self) {
        drop(self.stdin);
        let status = tokio::time::timeout(Duration::from_secs(10), self.child.wait())
            .await
            .expect("server did not exit after stdin closed")
            .unwrap();
        assert!(status.success(), "server exited with {status}");
    }
}

async fn call_tool(server: &mut StdioHarness, id: u64, name: &str, args: Value) -> Value {
    server
        .request(id, "tools/call", json!({"name": name, "arguments": args}))
        .await
}

fn write_config(dir: &Path) -> std::path::PathBuf {
    let cfg = dir.join("mcp-ide.json");
    std::fs::write(
        &cfg,
        serde_json::to_string_pretty(&json!({
            "data_dir": dir.join("data"),
            "freefall": {"enabled": false, "auto_discover": false},
            "harness": {"auto_discover_local": false},
            "agents": {"program": "true", "use_opencode_flags": false},
            "shell_enabled": true
        }))
        .unwrap(),
    )
    .unwrap();
    cfg
}

#[tokio::test]
async fn stdio_server_lifecycle_and_tools() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path());
    let mut server = StdioHarness::start(&ws, &cfg).await;

    // initialize
    let init = server
        .request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}),
        )
        .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "ann-harness");
    assert_eq!(
        init["result"]["capabilities"]["tools"]["listChanged"],
        false
    );

    // initialized notification produces no response; ping must still answer with id 2
    server
        .send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await;
    let ping = server.request(2, "ping", json!({})).await;
    assert_eq!(ping["result"], json!({}));

    // protocol negotiation falls back to our latest version
    let old = server
        .request(3, "initialize", json!({"protocolVersion": "1999-01-01"}))
        .await;
    assert_eq!(old["result"]["protocolVersion"], "2025-06-18");

    // tools/list
    let list = server.request(4, "tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "read_file",
        "write_file",
        "edit_file",
        "list_dir",
        "grep",
        "run_command",
        "web_fetch",
        "web_search",
        "gateway_chat",
        "gateway_agent",
        "agent_fork",
        "agent_status",
        "agent_list",
        "agent_wait",
        "agent_cancel",
        "freefall_status",
        "open_code_plan",
        "code_plan_get",
        "code_plan_list",
        "schedule_create",
        "schedule_list",
        "schedule_delete",
        "schedule_toggle",
        "schedule_run_now",
    ] {
        assert!(
            names.contains(&expected),
            "missing tool {expected}; have {names:?}"
        );
    }
    for t in tools {
        assert_eq!(
            t["inputSchema"]["type"], "object",
            "schema for {}",
            t["name"]
        );
        assert!(t["description"]
            .as_str()
            .map(|d| !d.is_empty())
            .unwrap_or(false));
    }
    // Freefall disabled -> status tool reports it
    let status = server
        .request(
            5,
            "tools/call",
            json!({"name": "freefall_status", "arguments": {}}),
        )
        .await;
    let status_text = status["result"]["content"][0]["text"].as_str().unwrap();
    let status_json: Value = serde_json::from_str(status_text).unwrap();
    assert_eq!(status_json["connected"], false);
    assert_eq!(status_json["enabled"], false);

    // tools/call write_file -> read_file round trip in the workspace
    let w = server
        .request(6, "tools/call", json!({"name": "write_file", "arguments": {"path": "hello.txt", "content": "hi from mcp"}}))
        .await;
    assert_eq!(w["result"]["isError"], Value::Null);
    assert!(w["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("hello.txt"));

    let r = server
        .request(
            7,
            "tools/call",
            json!({"name": "read_file", "arguments": {"path": "hello.txt"}}),
        )
        .await;
    assert_eq!(r["result"]["content"][0]["text"], "hi from mcp");
    assert_eq!(
        std::fs::read_to_string(ws.join("hello.txt")).unwrap(),
        "hi from mcp"
    );

    // Tool-level failure is a result with isError=true, not a protocol error
    let bad = server
        .request(
            8,
            "tools/call",
            json!({"name": "read_file", "arguments": {"path": "missing.txt"}}),
        )
        .await;
    assert_eq!(bad["result"]["isError"], true);
    assert!(bad.get("error").is_none());

    // Unknown tool / unknown method / malformed JSON are JSON-RPC errors
    let unknown_tool = server
        .request(
            9,
            "tools/call",
            json!({"name": "does_not_exist", "arguments": {}}),
        )
        .await;
    assert_eq!(unknown_tool["error"]["code"], -32602);
    let unknown_method = server.request(10, "no/such/method", json!({})).await;
    assert_eq!(unknown_method["error"]["code"], -32601);
    server.send_raw("{not json").await;
    let parse_err = server.recv().await;
    assert_eq!(parse_err["error"]["code"], -32700);
    assert_eq!(parse_err["id"], Value::Null);

    // Sandbox escape is rejected at the tool level
    let escape = server
        .request(
            11,
            "tools/call",
            json!({"name": "read_file", "arguments": {"path": "../../etc/passwd"}}),
        )
        .await;
    assert_eq!(escape["result"]["isError"], true);

    // open_code_plan through MCP
    let plan = server
        .request(
            12,
            "tools/call",
            json!({"name": "open_code_plan", "arguments": {"topic": "Ship v1"}}),
        )
        .await;
    let plan_json: Value =
        serde_json::from_str(plan["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(plan_json["plan"]["title"], "Ship v1");
    assert!(ws
        .join(plan_json["plan"]["path"].as_str().unwrap())
        .is_file());

    server.shutdown().await;
}

#[tokio::test]
async fn cli_call_and_open_code_plan() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let cfg = write_config(dir.path());

    let out = Command::new(env!("CARGO_BIN_EXE_mcp-ide"))
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
            "call",
            "write_file",
            "--args",
        ])
        .arg(r#"{"path":"cli.txt","content":"from cli"}"#)
        .env("RUST_LOG", "error")
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("cli.txt")).unwrap(),
        "from cli"
    );

    let out = Command::new(env!("CARGO_BIN_EXE_mcp-ide"))
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
            "open-code-plan",
            "Refactor",
            "the",
            "parser",
            "--print",
            "--json",
        ])
        .env("RUST_LOG", "error")
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let plan: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(plan["title"], "Refactor the parser");
    assert!(plan["content"].as_str().unwrap().contains("## Steps"));
    assert!(ws.join(".harness/current-plan.json").is_file());

    let out = Command::new(env!("CARGO_BIN_EXE_mcp-ide"))
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
            "doctor",
            "--json",
        ])
        .env("RUST_LOG", "error")
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["hotkeys"]["open_code_plan"], "Ctrl+Alt+P");
    assert_eq!(report["freefall"]["status"]["enabled"], false);
    assert!(report["tools"].as_u64().unwrap() >= 20);
}

#[tokio::test]
async fn stdio_read_only_mode_denies_mutations_but_allows_reads() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("existing.txt"), "ORIGINAL").unwrap();
    let cfg = write_config(dir.path());
    let mut server =
        StdioHarness::start_with_args(&ws, &cfg, &["--permission-mode", "readOnly"]).await;
    let init = server
        .request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}),
        )
        .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    server
        .send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await;

    let denied = server
        .request(
            2,
            "tools/call",
            json!({"name": "write_file", "arguments": {"path": "probe.txt", "content": "nope"}}),
        )
        .await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    let text = denied["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("permission denied") && text.contains("readOnly"),
        "{text}"
    );
    assert!(!ws.join("probe.txt").exists());

    let read = server
        .request(
            3,
            "tools/call",
            json!({"name": "read_file", "arguments": {"path": "existing.txt"}}),
        )
        .await;
    assert!(read["result"]["isError"].is_null(), "{read}");
    assert_eq!(read["result"]["content"][0]["text"], "ORIGINAL");
    assert_eq!(
        std::fs::read_to_string(ws.join("existing.txt")).unwrap(),
        "ORIGINAL"
    );
    let audit = std::fs::read_to_string(dir.path().join("data/audit.jsonl")).unwrap();
    assert!(audit.contains("\"event\":\"permission_denied\""), "{audit}");
    assert!(audit.contains("\"tool\":\"write_file\""), "{audit}");
    server.shutdown().await;
}

#[tokio::test]
async fn stdio_async_agent_fork_launch_envelopes_and_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let script = dir.path().join("worker.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nif [ \"$1\" = \"gamma\" ]; then sleep 30; fi\necho \"worker:$1\"\nsleep 0.4\necho done\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let cfg = dir.path().join("agent-config.json");
    std::fs::write(
        &cfg,
        serde_json::to_string_pretty(&json!({
            "data_dir": dir.path().join("data"),
            "freefall": {"enabled": false, "auto_discover": false},
            "harness": {"auto_discover_local": false},
            "agents": {"program": script.display().to_string(), "use_opencode_flags": false, "args": [], "timeout_secs": 30},
            "shell_enabled": true
        }))
        .unwrap(),
    )
    .unwrap();
    let mut server = StdioHarness::start(&ws, &cfg).await;
    server
        .request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}),
        )
        .await;
    server
        .send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await;

    let a = call_tool(
        &mut server,
        2,
        "agent_fork",
        json!({"prompt": "alpha", "wait": false}),
    )
    .await;
    assert!(
        a["result"]["isError"].is_null(),
        "async launch must not set isError: {a}"
    );
    let va: Value =
        serde_json::from_str(a["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(va["run"]["state"], "running");
    let id_a = va["run"]["id"].as_str().unwrap().to_string();

    let b = call_tool(
        &mut server,
        3,
        "agent_fork",
        json!({"prompt": "beta", "wait": false}),
    )
    .await;
    assert!(b["result"]["isError"].is_null(), "{b}");
    let vb: Value =
        serde_json::from_str(b["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let id_b = vb["run"]["id"].as_str().unwrap().to_string();
    assert_ne!(id_a, id_b);

    let c = call_tool(
        &mut server,
        4,
        "agent_fork",
        json!({"prompt": "gamma", "wait": false}),
    )
    .await;
    assert!(c["result"]["isError"].is_null(), "{c}");
    let vc: Value =
        serde_json::from_str(c["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let id_c = vc["run"]["id"].as_str().unwrap().to_string();

    let wa = call_tool(
        &mut server,
        5,
        "agent_wait",
        json!({"id": id_a, "timeout_secs": 10}),
    )
    .await;
    let wb = call_tool(
        &mut server,
        6,
        "agent_wait",
        json!({"id": id_b, "timeout_secs": 10}),
    )
    .await;
    assert!(
        wa["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("worker:alpha"),
        "{wa}"
    );
    assert!(
        wb["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("worker:beta"),
        "{wb}"
    );

    let cancelled = call_tool(&mut server, 7, "agent_cancel", json!({"id": id_c})).await;
    let vcancel: Value =
        serde_json::from_str(cancelled["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(vcancel["state"], "cancelled");

    let unknown = call_tool(&mut server, 8, "agent_cancel", json!({"id": "nope"})).await;
    assert_eq!(unknown["result"]["isError"], true, "{unknown}");
    let dup = call_tool(&mut server, 9, "agent_cancel", json!({"id": id_a})).await;
    assert_eq!(dup["result"]["isError"], true, "{dup}");
    server.shutdown().await;
}
