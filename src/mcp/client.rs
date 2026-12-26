//! MCP client used to reach downstream servers (Freefall, other harnesses).

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};

use tokio_util::task::AbortOnDropHandle;

use super::protocol::{
    parse_incoming, CallToolResult, Implementation, Incoming, Request, Response, ToolDescriptor,
    LATEST_PROTOCOL_VERSION,
};

const INIT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);
const CALL_TIMEOUT: Duration = Duration::from_secs(3600);
const MAX_STDERR_LINES: usize = 40;

// Only short map operations run under this lock. A cancelled future cannot
// await a Tokio mutex in Drop, including when cancelled during a write.
type Pending = StdMutex<HashMap<u64, oneshot::Sender<Response>>>;

struct PendingRequest<'a> {
    pending: &'a Pending,
    id: u64,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.pending
            .lock()
            .expect("pending requests poisoned")
            .remove(&self.id);
    }
}

enum Transport {
    Stdio {
        stdin: ChildStdin,
        child: Child,
        _readers: Vec<AbortOnDropHandle<()>>,
    },
    Http {
        client: reqwest::Client,
        url: String,
        token: Option<String>,
        session_id: Option<String>,
        protocol_version: String,
    },
    Closed,
}

/// A connected downstream MCP server.
pub struct McpClient {
    name: String,
    transport: Mutex<Transport>,
    pending: Arc<Pending>,
    next_id: AtomicU64,
    stderr_tail: Arc<StdMutex<VecDeque<String>>>,
    tools: StdMutex<Vec<ToolDescriptor>>,
    closed: Arc<AtomicBool>,
    /// host:port for HTTP transports, used for cheap liveness probes.
    http_addr: StdMutex<Option<String>>,
}

impl McpClient {
    /// Spawn a downstream MCP server over stdio and complete the initialize handshake.
    pub async fn connect_stdio(
        name: &str,
        program: &str,
        args: &[String],
        envs: &[(String, String)],
    ) -> Result<Arc<Self>> {
        Self::connect_stdio_in(name, program, args, envs, None).await
    }

    /// Spawn a downstream MCP server over stdio in an optional working directory.
    pub async fn connect_stdio_in(
        name: &str,
        program: &str,
        args: &[String],
        envs: &[(String, String)],
        cwd: Option<&Path>,
    ) -> Result<Arc<Self>> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .envs(envs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn MCP server `{program}`"))?;
        let client = Self::from_child(name, child)?;
        if let Err(err) = client.initialize().await {
            client.close().await;
            return Err(err);
        }
        Ok(client)
    }

    /// Wrap an already spawned child process whose stdio speaks MCP.
    pub fn from_child(name: &str, mut child: Child) -> Result<Arc<Self>> {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("child stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("child stdout unavailable"))?;
        let stderr = child.stderr.take();

        let waiters = Arc::new(Pending::default());
        let stderr_tail = Arc::new(StdMutex::new(VecDeque::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let mut readers = Vec::with_capacity(2);
        let pending = waiters.clone();
        let closed_reader = closed.clone();
        let label = name.to_string();
        readers.push(AbortOnDropHandle::new(tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        let line = line.trim();
                        if line.is_empty() {
                            continue;
                        }
                        let value: Value = match serde_json::from_str(line) {
                            Ok(v) => v,
                            Err(e) => {
                                tracing::warn!(server = %label, error = %e, "non-JSON line from downstream server");
                                continue;
                            }
                        };
                        match parse_incoming(value) {
                            Incoming::Response(resp) => {
                                if let Some(id) = resp.id.as_u64() {
                                    let waiter = pending.lock().expect("pending requests poisoned").remove(&id);
                                    if let Some(tx) = waiter {
                                        let _ = tx.send(resp);
                                    }
                                }
                            }
                            Incoming::Notification(n) => {
                                tracing::debug!(server = %label, method = %n.method, "downstream notification");
                            }
                            Incoming::Request(r) => {
                                tracing::debug!(server = %label, method = %r.method, "ignoring downstream request");
                            }
                            Incoming::Invalid { message, .. } => {
                                tracing::warn!(server = %label, %message, "invalid message from downstream server");
                            }
                        }
                    }
                    Ok(None) => {
                        tracing::debug!(server = %label, "downstream stdout closed");
                        break;
                    }
                    Err(e) => {
                        tracing::warn!(server = %label, error = %e, "downstream stdout read error");
                        break;
                    }
                }
            }
            closed_reader.store(true, Ordering::SeqCst);
            // Fail all in-flight requests.
            pending.lock().expect("pending requests poisoned").clear();
        })));

        // stderr drain keeps the child from blocking and preserves a tail for diagnostics.
        if let Some(stderr) = stderr {
            let tail = stderr_tail.clone();
            let label = name.to_string();
            readers.push(AbortOnDropHandle::new(tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!(server = %label, "stderr: {line}");
                    let mut tail = tail.lock().expect("stderr tail poisoned");
                    if tail.len() >= MAX_STDERR_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(line);
                }
            })));
        }

        Ok(Arc::new(Self {
            name: name.to_string(),
            transport: Mutex::new(Transport::Stdio {
                stdin,
                child,
                _readers: readers,
            }),
            pending: waiters,
            next_id: AtomicU64::new(1),
            stderr_tail,
            tools: StdMutex::new(Vec::new()),
            closed,
            http_addr: StdMutex::new(None),
        }))
    }

    /// Create a client that talks to a streamable-HTTP MCP endpoint (Freefall `mcp --http`).
    pub async fn connect_http(
        name: &str,
        url: &str,
        bearer_token: Option<String>,
    ) -> Result<Arc<Self>> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("building HTTP client")?;
        let http_addr = UrlAddr::parse(url);
        let http = Arc::new(Self {
            name: name.to_string(),
            transport: Mutex::new(Transport::Http {
                client,
                url: url.to_string(),
                token: bearer_token,
                session_id: None,
                protocol_version: LATEST_PROTOCOL_VERSION.to_string(),
            }),
            pending: Arc::default(),
            next_id: AtomicU64::new(1),
            stderr_tail: Arc::new(StdMutex::new(VecDeque::new())),
            tools: StdMutex::new(Vec::new()),
            closed: Arc::new(AtomicBool::new(false)),
            http_addr: StdMutex::new(http_addr),
        });
        if let Err(err) = http.initialize().await {
            http.close().await;
            return Err(err);
        }
        Ok(http)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Cheap liveness check used by status tools/watchers. For stdio the reader
    /// task already flips `closed`; for HTTP a short TCP connect detects a dead
    /// server without sending an application request.
    pub async fn probe_alive(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        let addr = self
            .http_addr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(addr) = addr else {
            return true;
        };
        let ok = matches!(
            tokio::time::timeout(
                Duration::from_millis(350),
                tokio::net::TcpStream::connect(addr.as_str())
            )
            .await,
            Ok(Ok(_))
        );
        if !ok {
            self.closed.store(true, Ordering::SeqCst);
        }
        ok
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn stderr_tail(&self) -> Vec<String> {
        self.stderr_tail
            .lock()
            .map(|t| t.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }

    /// Perform the MCP initialize handshake and cache the server's tool list.
    pub async fn initialize(&self) -> Result<()> {
        let params = json!({
            "protocolVersion": LATEST_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": Implementation { name: "ann-harness".into(), version: env!("CARGO_PKG_VERSION").into() },
        });
        let result = self
            .request_with_timeout("initialize", params, INIT_TIMEOUT)
            .await
            .with_context(|| format!("initialize failed for downstream server `{}`", self.name))?;
        let protocol_version = result
            .get("protocolVersion")
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .to_string();
        tracing::info!(server = %self.name, protocol = %protocol_version, "connected to downstream MCP server");
        self.notify("notifications/initialized", json!({})).await?;
        // Populate the cache eagerly; failure here is not fatal for initialize.
        match self.list_tools().await {
            Ok(tools) => *self.tools.lock().expect("tools cache poisoned") = tools,
            Err(e) => {
                tracing::warn!(server = %self.name, error = %e, "tools/list failed after initialize")
            }
        }
        Ok(())
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<()> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        self.send(msg).await
    }

    async fn send(&self, msg: Value) -> Result<()> {
        let mut transport = self.transport.lock().await;
        match &mut *transport {
            Transport::Stdio { stdin, .. } => {
                let mut buf = serde_json::to_vec(&msg)?;
                buf.push(b'\n');
                stdin
                    .write_all(&buf)
                    .await
                    .context("writing to downstream stdin")?;
                stdin.flush().await.context("flushing downstream stdin")?;
                Ok(())
            }
            Transport::Http {
                client,
                url,
                token,
                session_id,
                protocol_version,
            } => {
                let mut req = client
                    .post(url.as_str())
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
                    .header("MCP-Protocol-Version", protocol_version.as_str())
                    .json(&msg);
                if let Some(t) = token {
                    req = req.bearer_auth(t);
                }
                if let Some(s) = session_id.as_deref() {
                    req = req.header("Mcp-Session-Id", s);
                }
                drop(transport);
                let resp = req
                    .send()
                    .await
                    .context("POST to downstream MCP HTTP endpoint")?;
                let status = resp.status();
                if !status.is_success() && status.as_u16() != 202 {
                    let body = resp.text().await.unwrap_or_default();
                    bail!(
                        "downstream HTTP MCP returned {status}: {}",
                        crate::tools::truncate_chars(&body, 400)
                    );
                }
                Ok(())
            }
            Transport::Closed => bail!("MCP client `{}` is closed", self.name),
        }
    }

    /// Send a JSON-RPC request and await the matching response.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        self.request_with_timeout(method, params, DEFAULT_TIMEOUT)
            .await
    }

    pub async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let id = self.next_id();
        let request = Request {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: method.to_string(),
            params,
        };
        let msg = serde_json::to_value(&request)?;

        // HTTP transport is request/response in one shot, no reader task.
        let is_http = matches!(&*self.transport.lock().await, Transport::Http { .. });
        if is_http {
            let mut retried = false;
            loop {
                let result = tokio::time::timeout(
                    timeout,
                    self.http_roundtrip(id, msg.clone(), method == "initialize"),
                )
                .await
                .map_err(|_| anyhow!("timed out waiting for `{method}` from `{}`", self.name))?;
                match result {
                    Ok(value) => return Ok(value),
                    Err(err)
                        if !retried
                            && method != "initialize"
                            && err.to_string().contains("session_expired") =>
                    {
                        retried = true;
                        if let Err(init_err) = Box::pin(self.initialize()).await {
                            tracing::warn!(server = %self.name, error = %init_err, "HTTP session re-initialize failed");
                            return Err(err);
                        }
                    }
                    Err(err) => return Err(err),
                }
            }
        }

        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .expect("pending requests poisoned")
            .insert(id, tx);
        let _registration = PendingRequest {
            pending: &self.pending,
            id,
        };
        self.send(msg).await?;
        let resp = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(resp)) => resp,
            Ok(Err(_)) => bail!(
                "downstream server `{}` closed while waiting for `{method}`",
                self.name
            ),
            Err(_) => {
                bail!("timed out waiting for `{method}` from `{}`", self.name);
            }
        };
        response_into_result(resp, &self.name)
    }

    async fn http_roundtrip(&self, id: u64, msg: Value, is_initialize: bool) -> Result<Value> {
        let (client, url, token, session_id, protocol_version) = {
            let transport = self.transport.lock().await;
            let Transport::Http {
                client,
                url,
                token,
                session_id,
                protocol_version,
            } = &*transport
            else {
                bail!("transport changed unexpectedly");
            };
            (
                client.clone(),
                url.clone(),
                token.clone(),
                session_id.clone(),
                protocol_version.clone(),
            )
        };
        let mut req = client
            .post(url.as_str())
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", protocol_version.as_str())
            .json(&msg);
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        if let Some(s) = session_id.as_deref() {
            req = req.header("Mcp-Session-Id", s);
        }
        let resp = match req.send().await {
            Ok(resp) => resp,
            Err(err) => {
                if err.is_connect() || err.is_timeout() {
                    self.closed.store(true, Ordering::SeqCst);
                }
                return Err(err).context("POST to downstream MCP HTTP endpoint");
            }
        };
        let status = resp.status();
        let response_session = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let body = resp
            .text()
            .await
            .context("reading downstream HTTP MCP response")?;
        if status.as_u16() == 404 && session_id.is_some() && !is_initialize {
            if let Transport::Http { session_id, .. } = &mut *self.transport.lock().await {
                *session_id = None;
            }
            bail!("session_expired: downstream HTTP MCP session was rejected (404)");
        }
        if !status.is_success() {
            bail!(
                "downstream HTTP MCP returned {status}: {}",
                crate::tools::truncate_chars(&body, 400)
            );
        }
        if let Some(session) = response_session {
            if let Transport::Http { session_id, .. } = &mut *self.transport.lock().await {
                *session_id = Some(session);
            }
        }
        // Streamable HTTP servers may answer with an SSE stream carrying
        // notifications/progress before the matching JSON-RPC response.
        let value = if content_type.contains("text/event-stream") {
            let mut found: Option<Value> = None;
            let mut data_lines: Vec<String> = Vec::new();
            let handle_event = |lines: &mut Vec<String>| -> Option<Value> {
                if lines.is_empty() {
                    return None;
                }
                let data = lines.join("\n");
                lines.clear();
                let Ok(v) = serde_json::from_str::<Value>(data.trim()) else {
                    return None;
                };
                let check = |item: &Value| -> bool {
                    item.get("id").and_then(Value::as_u64) == Some(id)
                        && (item.get("result").is_some() || item.get("error").is_some())
                };
                match &v {
                    Value::Array(items) => items.iter().find(|i| check(i)).cloned(),
                    other if check(other) => Some(other.clone()),
                    _ => None,
                }
            };
            for line in body.lines() {
                let trimmed = line.trim_end_matches('\r');
                if trimmed.is_empty() {
                    if let Some(v) = handle_event(&mut data_lines) {
                        found = Some(v);
                        break;
                    }
                    continue;
                }
                if let Some(rest) = trimmed.strip_prefix("data:") {
                    data_lines.push(rest.trim_start().to_string());
                }
            }
            if found.is_none() {
                found = handle_event(&mut data_lines);
            }
            found.ok_or_else(|| {
                anyhow!(
                    "no matching JSON-RPC response event in SSE response from `{}`",
                    self.name
                )
            })?
        } else {
            let parsed: Value =
                serde_json::from_str(&body).context("parsing downstream MCP response")?;
            match parsed {
                Value::Array(items) => items
                    .into_iter()
                    .find(|v| v.get("id").and_then(Value::as_u64) == Some(id))
                    .ok_or_else(|| anyhow!("response id {id} missing from downstream batch"))?,
                other => other,
            }
        };
        match parse_incoming(value) {
            Incoming::Response(resp) => response_into_result(resp, &self.name),
            Incoming::Notification(_) => {
                bail!(
                    "unexpected notification instead of response from downstream server `{}`",
                    self.name
                )
            }
            _ => bail!("unexpected message from downstream server `{}`", self.name),
        }
    }

    /// List the downstream server's tools (follows pagination cursors).
    pub async fn list_tools(&self) -> Result<Vec<ToolDescriptor>> {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = self.request("tools/list", params).await?;
            let tools: Vec<ToolDescriptor> =
                serde_json::from_value(result.get("tools").cloned().unwrap_or(json!([])))
                    .context("parsing downstream tools/list result")?;
            all.extend(tools);
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(all)
    }

    pub fn cached_tools(&self) -> Vec<ToolDescriptor> {
        self.tools.lock().map(|t| t.clone()).unwrap_or_default()
    }

    /// Request one page of the downstream server's resources.
    pub async fn list_resources(&self, cursor: Option<&str>) -> Result<Value> {
        let params = match cursor {
            Some(c) if !c.trim().is_empty() => json!({ "cursor": c }),
            _ => json!({}),
        };
        self.request("resources/list", params).await
    }

    /// Request one page of parameterized resource URI templates.
    pub async fn list_resource_templates(&self, cursor: Option<&str>) -> Result<Value> {
        let params = match cursor {
            Some(c) if !c.trim().is_empty() => json!({ "cursor": c }),
            _ => json!({}),
        };
        self.request("resources/templates/list", params).await
    }

    /// Read one resource by URI.
    pub async fn read_resource(&self, uri: &str) -> Result<Value> {
        self.request("resources/read", json!({ "uri": uri })).await
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<CallToolResult> {
        let result = self
            .request_with_timeout(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
                CALL_TIMEOUT,
            )
            .await?;
        serde_json::from_value(result).context("parsing downstream tools/call result")
    }

    /// Terminate the child process (stdio transport) and drop the connection.
    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let mut transport = self.transport.lock().await;
        if let Transport::Stdio { child, .. } = &mut *transport {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        if let Transport::Http {
            client,
            url,
            token,
            session_id,
            ..
        } = &*transport
        {
            if let Some(session) = session_id.as_deref() {
                let mut req = client
                    .delete(url.as_str())
                    .header("Mcp-Session-Id", session);
                if let Some(t) = token {
                    req = req.bearer_auth(t);
                }
                let _ = req.send().await;
            }
        }
        *transport = Transport::Closed;
        self.pending
            .lock()
            .expect("pending requests poisoned")
            .clear();
    }
}

struct UrlAddr;

impl UrlAddr {
    fn parse(url: &str) -> Option<String> {
        let (scheme, rest) = url.split_once("://")?;
        let authority = rest.split(['/', '?', '#']).next()?;
        let host_port = authority
            .rsplit_once('@')
            .map(|(_, h)| h)
            .unwrap_or(authority);
        if host_port.is_empty() {
            return None;
        }
        let default_port = if scheme.eq_ignore_ascii_case("https") {
            443
        } else {
            80
        };
        if host_port.starts_with('[') {
            let (host, tail) = host_port.split_once(']')?;
            let port = tail
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(default_port);
            Some(format!("{host}]:{port}"))
        } else if let Some((host, port)) = host_port.rsplit_once(':') {
            if let Ok(port) = port.parse::<u16>() {
                Some(format!("{host}:{port}"))
            } else {
                Some(format!("{host_port}:{default_port}"))
            }
        } else {
            Some(format!("{host_port}:{default_port}"))
        }
    }
}

fn response_into_result(resp: Response, server: &str) -> Result<Value> {
    if let Some(err) = resp.error {
        bail!("downstream `{server}` error {}: {}", err.code, err.message);
    }
    resp.result
        .ok_or_else(|| anyhow!("downstream `{server}` returned neither result nor error"))
}

/// Adapt one tool from a downstream MCP server into a local `Tool`.
pub struct ProxyTool {
    name: String,
    remote_name: String,
    description: String,
    schema: Value,
    client: Arc<McpClient>,
}

impl ProxyTool {
    pub fn new(
        name: impl Into<String>,
        descriptor: &ToolDescriptor,
        client: Arc<McpClient>,
    ) -> Self {
        Self {
            name: name.into(),
            remote_name: descriptor.name.clone(),
            description: descriptor.description.clone(),
            schema: descriptor.input_schema.clone(),
            client,
        }
    }
}

#[async_trait]
impl crate::tools::Tool for ProxyTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        self.schema.clone()
    }

    async fn call(&self, args: Value) -> Result<CallToolResult> {
        self.client.call_tool(&self.remote_name, args).await
    }
}

/// Minimal helper for HTTP health checks used by `doctor` and the UI.
pub async fn http_health(url: &str) -> Result<Value> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    let resp = client.get(url).send().await?;
    let status = resp.status();
    let text = resp.text().await?;
    let text = crate::tools::truncate_chars(&text, 4000);
    Ok(json!({ "status": status.as_u16(), "body": text }))
}

#[cfg(all(test, unix))]
mod lifecycle_tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_stdio_requests_release_waiters() {
        let child = Command::new("sh")
            .args(["-c", "while read -r line; do :; done"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let client = McpClient::from_child("silent", child).unwrap();
        let task = tokio::spawn({
            let c = client.clone();
            async move { c.request("pending", Value::Null).await }
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while client.pending.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(client.pending.lock().unwrap().is_empty());
        client.close().await;
    }
}
