//! MCP server core: request dispatch plus stdio transport.

use std::sync::Arc;

use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use super::protocol::{
    error_codes, negotiate_protocol_version, parse_incoming, tools_capability, CallToolResult,
    Implementation, Incoming, InitializeResult, Request, Response,
};
use crate::tools::{truncate_chars, ToolRegistry};

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub instructions: Option<String>,
}

impl Default for ServerInfo {
    fn default() -> Self {
        Self {
            name: "ann-harness".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            instructions: Some(
                "Ann Harness tool gateway: filesystem, web, shell, universal model gateway, \
                 subagents, optional desktop-control connectors, scheduled tasks and plans."
                    .into(),
            ),
        }
    }
}

#[derive(Clone)]
pub struct McpServer {
    registry: Arc<ToolRegistry>,
    info: ServerInfo,
    gateway: Option<Arc<crate::tools::harness::ModelGateway>>,
}

impl McpServer {
    pub fn new(registry: Arc<ToolRegistry>, info: ServerInfo) -> Self {
        Self {
            registry,
            info,
            gateway: None,
        }
    }

    /// Attach the vendor-neutral model gateway so the HTTP transport can also
    /// expose standard `/v1/models` and `/v1/chat/completions` endpoints.
    pub fn with_gateway(mut self, gateway: Arc<crate::tools::harness::ModelGateway>) -> Self {
        self.gateway = Some(gateway);
        self
    }

    pub fn gateway(&self) -> Option<&Arc<crate::tools::harness::ModelGateway>> {
        self.gateway.as_ref()
    }

    pub fn registry(&self) -> &Arc<ToolRegistry> {
        &self.registry
    }

    pub fn info(&self) -> &ServerInfo {
        &self.info
    }

    /// Handle one parsed JSON-RPC value. Returns `None` for notifications.
    pub async fn handle_value(&self, value: Value) -> Option<Value> {
        match parse_incoming(value) {
            Incoming::Request(req) => Some(serde_json::to_value(self.handle_request(req).await).unwrap_or_else(|e| {
                json!({"jsonrpc":"2.0","id":null,"error":{"code":error_codes::INTERNAL_ERROR,"message":e.to_string()}})
            })),
            Incoming::Notification(n) => {
                self.handle_notification(&n.method, &n.params);
                None
            }
            Incoming::Response(_) => None,
            Incoming::Invalid { id, message } => Some(
                serde_json::to_value(Response::error(id, error_codes::INVALID_REQUEST, message)).unwrap(),
            ),
        }
    }

    /// Handle a single raw JSON text line; `None` means nothing should be written.
    pub async fn handle_raw_line(&self, line: &str) -> Option<String> {
        let value: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let resp = Response::error(
                    Value::Null,
                    error_codes::PARSE_ERROR,
                    format!("invalid JSON: {e}"),
                );
                return serde_json::to_string(&resp).ok();
            }
        };
        self.handle_value(value).await.map(|v| v.to_string())
    }

    fn handle_notification(&self, method: &str, _params: &Value) {
        tracing::debug!(method, "notification received");
    }

    async fn handle_request(&self, req: Request) -> Response {
        let id = req.id.clone().unwrap_or(Value::Null);
        match req.method.as_str() {
            "initialize" => {
                let requested = req.params.get("protocolVersion").and_then(Value::as_str);
                let result = InitializeResult {
                    protocol_version: negotiate_protocol_version(requested),
                    capabilities: tools_capability(),
                    server_info: Implementation {
                        name: self.info.name.clone(),
                        version: self.info.version.clone(),
                    },
                    instructions: self.info.instructions.clone(),
                };
                Response::from_result(id, &result)
            }
            "ping" => Response::ok(id, json!({})),
            "tools/list" => Response::ok(id, json!({ "tools": self.registry.descriptors() })),
            "resources/list" => Response::ok(id, json!({ "resources": [] })),
            "resources/templates/list" => Response::ok(id, json!({ "resourceTemplates": [] })),
            "prompts/list" => Response::ok(id, json!({ "prompts": [] })),
            "tools/call" => {
                let Some(name) = req.params.get("name").and_then(Value::as_str) else {
                    return Response::invalid_params(id, "tools/call requires a string `name`");
                };
                let args = req
                    .params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match self.registry.get(name) {
                    None => Response::invalid_params(id, format!("Unknown tool: {name}")),
                    Some(_) => match self.registry.call(name, args).await {
                        Ok(result) => Response::from_result(id, &result),
                        Err(e) => Response::from_result(id, &CallToolResult::error(e.to_string())),
                    },
                }
            }
            other => Response::error(
                id,
                error_codes::METHOD_NOT_FOUND,
                format!("Method not found: {other}"),
            ),
        }
    }
}

/// Serve MCP over newline-delimited JSON on stdin/stdout until stdin closes.
/// Logs go to stderr only, so stdout stays a clean protocol stream.
pub async fn serve_stdio(server: McpServer) -> Result<()> {
    let (line_tx, mut line_rx) = mpsc::channel::<String>(8);
    let (out_tx, mut out_rx) = mpsc::channel::<String>(256);

    // Blocking stdin reader thread: works for pipes, files and terminals.
    let stdin_handle = tokio::task::spawn_blocking(move || {
        use std::io::BufRead;
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if line_tx.blocking_send(l).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    tracing::error!(error = %e, "failed reading stdin");
                    break;
                }
            }
        }
    });

    let writer_handle = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = out_rx.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err()
                || stdout.write_all(b"\n").await.is_err()
            {
                break;
            }
            if stdout.flush().await.is_err() {
                break;
            }
        }
    });

    while let Some(line) = line_rx.recv().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let server = server.clone();
        let out_tx = out_tx.clone();
        let text = trimmed.to_string();
        tokio::spawn(async move {
            if let Some(resp) = server.handle_raw_line(&text).await {
                let _ = out_tx.send(resp).await;
            }
        });
    }

    // All request handlers held a clone of out_tx; once they finish the writer ends.
    drop(out_tx);
    let _ = writer_handle.await;
    let _ = stdin_handle.await;
    Ok(())
}

/// Serve MCP over streamable HTTP (stateless JSON responses, no SSE stream).
pub mod http {
    use super::*;
    use axum::extract::{DefaultBodyLimit, State};
    use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
    use axum::response::{IntoResponse, Response as AxumResponse};
    use axum::routing::{get, post};
    use axum::{Json, Router};

    #[derive(Clone)]
    struct AppState {
        server: McpServer,
        token: Option<String>,
        allowed_hosts: Vec<String>,
    }

    pub fn router(server: McpServer, bearer_token: Option<String>) -> Router {
        router_with_hosts(server, bearer_token, Vec::new())
    }

    pub fn router_with_hosts(
        server: McpServer,
        bearer_token: Option<String>,
        allowed_hosts: Vec<String>,
    ) -> Router {
        let state = AppState {
            server,
            token: bearer_token,
            allowed_hosts,
        };
        Router::new()
            .route("/health", get(health))
            .route("/mcp", post(mcp_post).get(mcp_get))
            .route("/v1/models", get(gateway_models))
            .route("/v1/chat/completions", post(gateway_chat))
            .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
            .with_state(state)
    }

    /// Run the HTTP MCP endpoint until the future is dropped / Ctrl-C.
    pub async fn serve(server: McpServer, addr: &str, bearer_token: Option<String>) -> Result<()> {
        let host = addr
            .rsplit_once(':')
            .map(|(h, _)| h.trim_matches(['[', ']']).to_string())
            .unwrap_or_default();
        if !is_loopback_host(&host) && bearer_token.is_none() {
            anyhow::bail!(
                "refusing to expose the MCP HTTP server on non-loopback address `{addr}` without `http_token` (set HARNESS_HTTP_TOKEN or http_token in config)"
            );
        }
        let listener = tokio::net::TcpListener::bind(addr).await?;
        tracing::info!(%addr, "Harness HTTP server listening (POST /mcp, GET /health, GET /v1/models, POST /v1/chat/completions)");
        let mut allowed = Vec::new();
        if !host.is_empty() && !matches!(host.as_str(), "0.0.0.0" | "::") {
            allowed.push(host);
        }
        axum::serve(listener, router_with_hosts(server, bearer_token, allowed)).await?;
        Ok(())
    }

    fn is_loopback_host(host: &str) -> bool {
        let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
        if host == "localhost" || host == "::1" {
            return true;
        }
        host.parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
    }

    fn host_header_allowed(state: &AppState, host: &str) -> bool {
        let host_only = if host.starts_with('[') {
            host.trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or("")
                .to_string()
        } else {
            host.rsplit_once(':')
                .map(|(h, _)| h.to_string())
                .unwrap_or_else(|| host.to_string())
        };
        let host_only = host_only.trim_matches(['[', ']']).to_ascii_lowercase();
        is_loopback_host(&host_only)
            || state
                .allowed_hosts
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(&host_only))
    }

    fn request_origin_allowed(state: &AppState, headers: &HeaderMap) -> bool {
        let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
            return false;
        };
        if !host_header_allowed(state, host) {
            return false;
        }
        if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
            if origin.eq_ignore_ascii_case("null") {
                return false;
            }
            if let Ok(uri) = origin.parse::<axum::http::Uri>() {
                let Some(authority) = uri.authority() else {
                    return false;
                };
                if !host_header_allowed(state, authority.as_str()) {
                    return false;
                }
            } else {
                return false;
            }
        }
        true
    }

    fn authorized(state: &AppState, headers: &HeaderMap) -> bool {
        match &state.token {
            None => true,
            Some(expected) => headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .map(|v| {
                    v.strip_prefix("Bearer ")
                        .map(|t| {
                            let a = t.as_bytes();
                            let b = expected.as_bytes();
                            let mut diff = a.len() ^ b.len();
                            let n = a.len().max(b.len());
                            for i in 0..n {
                                let x = a.get(i).copied().unwrap_or(0);
                                let y = b.get(i).copied().unwrap_or(0);
                                diff |= usize::from(x ^ y);
                            }
                            diff == 0
                        })
                        .unwrap_or(false)
                })
                .unwrap_or(false),
        }
    }

    async fn health(State(state): State<AppState>) -> Json<Value> {
        let gateway = state.server.gateway().map(|g| {
            let cfg = g.config();
            json!({
                "provider": g.provider_label(),
                "model": cfg.model,
                "local": g.is_local(),
            })
        });
        Json(json!({
            "status": "ok",
            "server": state.server.info().name,
            "version": state.server.info().version,
            "gateway": gateway,
        }))
    }

    fn gateway_error(status: StatusCode, kind: &str, message: impl Into<String>) -> AxumResponse {
        (
            status,
            Json(json!({
                "error": {
                    "message": message.into(),
                    "type": kind,
                    "param": null,
                    "code": null,
                }
            })),
        )
            .into_response()
    }

    fn gateway_guard(state: &AppState, headers: &HeaderMap) -> Option<AxumResponse> {
        if !request_origin_allowed(state, headers) {
            return Some(gateway_error(
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                "forbidden: untrusted Host or Origin header",
            ));
        }
        if !authorized(state, headers) {
            return Some(
                (
                    StatusCode::UNAUTHORIZED,
                    [(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))],
                    Json(json!({
                        "error": {
                            "message": "unauthorized",
                            "type": "authentication_error",
                            "param": null,
                            "code": null,
                        }
                    })),
                )
                    .into_response(),
            );
        }
        None
    }

    async fn gateway_models(State(state): State<AppState>, headers: HeaderMap) -> AxumResponse {
        if let Some(resp) = gateway_guard(&state, &headers) {
            return resp;
        }
        let Some(gateway) = state.server.gateway() else {
            return gateway_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "server_error",
                "model gateway is not attached to this server",
            );
        };
        let cfg = gateway.config();
        let mut models = match gateway.list_models().await {
            Ok(list) => list,
            Err(_) if !cfg.model.trim().is_empty() => vec![cfg.model.clone()],
            Err(e) => return gateway_error(StatusCode::BAD_GATEWAY, "api_error", format!("{e:#}")),
        };
        if !cfg.model.trim().is_empty() && !models.iter().any(|m| m == &cfg.model) {
            models.insert(0, cfg.model.clone());
        }
        let data: Vec<Value> = models
            .into_iter()
            .map(|id| json!({"id": id, "object": "model", "created": 0, "owned_by": "ann-harness"}))
            .collect();
        (
            StatusCode::OK,
            Json(json!({"object": "list", "data": data})),
        )
            .into_response()
    }

    async fn gateway_chat(
        State(state): State<AppState>,
        headers: HeaderMap,
        body: String,
    ) -> AxumResponse {
        if let Some(resp) = gateway_guard(&state, &headers) {
            return resp;
        }
        let Some(gateway) = state.server.gateway() else {
            return gateway_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "server_error",
                "model gateway is not attached to this server",
            );
        };
        let body: Value = match serde_json::from_str(&body) {
            Ok(v) => v,
            Err(e) => {
                return gateway_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    format!("invalid JSON body: {e}"),
                )
            }
        };
        let Some(object) = body.as_object() else {
            return gateway_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "request body must be a JSON object",
            );
        };
        if object
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return gateway_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "stream=true is not supported by this gateway endpoint; send stream=false or omit it",
            );
        }
        let Some(messages) = object.get("messages").and_then(Value::as_array) else {
            return gateway_error(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "`messages` must be an array",
            );
        };
        let tools = object.get("tools").and_then(Value::as_array).cloned();
        let model = object.get("model").and_then(Value::as_str);
        let temperature = object.get("temperature").and_then(Value::as_f64);
        let max_tokens = object
            .get("max_tokens")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        let cfg = gateway.config();
        match gateway
            .chat(messages.clone(), tools, model, temperature, max_tokens)
            .await
        {
            Ok(resp) => {
                let effective_model = model
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .map(str::to_string)
                    .or_else(|| (!cfg.model.trim().is_empty()).then(|| cfg.model.clone()))
                    .unwrap_or_default();
                let finish_reason = resp
                    .finish_reason
                    .clone()
                    .unwrap_or_else(|| resp.termination.as_str().to_string());
                let message = if resp.raw_message.is_object() {
                    resp.raw_message.clone()
                } else {
                    json!({"role": "assistant", "content": resp.content.clone().unwrap_or_default()})
                };
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": format!("chatcmpl-{}", uuid::Uuid::new_v4().simple()),
                        "object": "chat.completion",
                        "created": chrono::Utc::now().timestamp(),
                        "model": effective_model,
                        "choices": [{
                            "index": 0,
                            "message": message,
                            "finish_reason": finish_reason,
                        }],
                        "usage": resp.usage,
                    })),
                )
                    .into_response()
            }
            Err(e) => gateway_error(StatusCode::BAD_GATEWAY, "api_error", format!("{e:#}")),
        }
    }

    async fn mcp_get() -> AxumResponse {
        (
            StatusCode::METHOD_NOT_ALLOWED,
            Json(json!({"error": "SSE streams are not offered; POST JSON-RPC messages to /mcp"})),
        )
            .into_response()
    }

    async fn mcp_post(
        State(state): State<AppState>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> AxumResponse {
        if !request_origin_allowed(&state, &headers) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error": "forbidden: untrusted Host or Origin header"})),
            )
                .into_response();
        }
        if !authorized(&state, &headers) {
            return (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))],
                Json(json!({"error": "unauthorized"})),
            )
                .into_response();
        }

        if let Some(batch) = body.as_array() {
            if batch.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": "empty batch"})),
                )
                    .into_response();
            }
            let mut responses = Vec::new();
            for item in batch {
                if let Some(resp) = state.server.handle_value(item.clone()).await {
                    responses.push(resp);
                }
            }
            if responses.is_empty() {
                return StatusCode::ACCEPTED.into_response();
            }
            return (StatusCode::OK, Json(Value::Array(responses))).into_response();
        }

        if !body.is_object() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"expected a JSON-RPC object or batch"}})),
            )
                .into_response();
        }

        match state.server.handle_value(body).await {
            Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        }
    }
}

/// Convenience helper: keep the longest line/summary for diagnostics.
pub fn short(text: &str) -> String {
    truncate_chars(text, 200)
}
