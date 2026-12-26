//! JSON-RPC 2.0 / MCP wire types shared by the server and client.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const JSONRPC_VERSION: &str = "2.0";
pub const LATEST_PROTOCOL_VERSION: &str = "2025-06-18";
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

pub mod error_codes {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.into(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn from_result<T: Serialize>(id: Value, result: &T) -> Self {
        match serde_json::to_value(result) {
            Ok(v) => Self::ok(id, v),
            Err(e) => Self::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("serialization failed: {e}"),
            ),
        }
    }

    pub fn error(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.into(),
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }

    pub fn invalid_params(id: Value, message: impl Into<String>) -> Self {
        Self::error(id, error_codes::INVALID_PARAMS, message)
    }
}

/// A message received from a peer (server or client).
#[derive(Debug, Clone)]
pub enum Incoming {
    Request(Request),
    Notification(Notification),
    Response(Response),
    Invalid { id: Value, message: String },
}

/// Classify a raw JSON value as a request, notification, response or garbage.
pub fn parse_incoming(value: Value) -> Incoming {
    let Some(obj) = value.as_object() else {
        return Incoming::Invalid {
            id: Value::Null,
            message: "message must be a JSON object".into(),
        };
    };
    let id = obj.get("id").cloned();
    // Responses carry result or error and no method.
    if !obj.contains_key("method") && (obj.contains_key("result") || obj.contains_key("error")) {
        match serde_json::from_value::<Response>(value) {
            Ok(resp) => return Incoming::Response(resp),
            Err(e) => {
                return Incoming::Invalid {
                    id: id.unwrap_or(Value::Null),
                    message: format!("malformed response: {e}"),
                }
            }
        }
    }
    if obj.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
        return Incoming::Invalid {
            id: id.unwrap_or(Value::Null),
            message: "jsonrpc must be \"2.0\"".into(),
        };
    }
    let Some(method) = obj.get("method").and_then(Value::as_str).map(str::to_owned) else {
        return Incoming::Invalid {
            id: id.unwrap_or(Value::Null),
            message: "missing method".into(),
        };
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    match id {
        Some(id) => Incoming::Request(Request {
            jsonrpc: JSONRPC_VERSION.into(),
            id: Some(id),
            method,
            params,
        }),
        None => Incoming::Notification(Notification {
            jsonrpc: JSONRPC_VERSION.into(),
            method,
            params,
        }),
    }
}

/// MCP `tools/list` entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolDescriptor {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

/// A single block of tool output.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum Content {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image")]
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
}

impl Content {
    pub fn text(text: impl Into<String>) -> Self {
        Content::Text { text: text.into() }
    }

    pub fn image_base64(data: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Content::Image {
            data: data.into(),
            mime_type: mime_type.into(),
        }
    }
}

/// MCP `tools/call` result.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CallToolResult {
    pub content: Vec<Content>,
    #[serde(rename = "isError", default, skip_serializing_if = "is_false")]
    pub is_error: bool,
}

impl CallToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![Content::text(text)],
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            content: vec![Content::text(text)],
            is_error: true,
        }
    }

    pub fn json<T: Serialize>(value: &T) -> Self {
        match serde_json::to_string_pretty(value) {
            Ok(s) => Self::text(s),
            Err(e) => Self::error(format!("serialization failed: {e}")),
        }
    }

    /// Flatten all text blocks into one string (used by the UI and tests).
    pub fn joined_text(&self) -> String {
        self.content
            .iter()
            .filter_map(|c| match c {
                Content::Text { text } => Some(text.as_str()),
                Content::Image { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Implementation {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitializeResult {
    #[serde(rename = "protocolVersion")]
    pub protocol_version: String,
    pub capabilities: Value,
    #[serde(rename = "serverInfo")]
    pub server_info: Implementation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// Negotiate the protocol version: echo the client's if we know it, else offer ours.
pub fn negotiate_protocol_version(requested: Option<&str>) -> String {
    match requested {
        Some(v) if SUPPORTED_PROTOCOL_VERSIONS.contains(&v) => v.to_string(),
        _ => LATEST_PROTOCOL_VERSION.to_string(),
    }
}

pub fn tools_capability() -> Value {
    json!({ "tools": { "listChanged": false }, "resources": { "listChanged": false } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_messages() {
        assert!(matches!(
            parse_incoming(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
            Incoming::Request(_)
        ));
        assert!(matches!(
            parse_incoming(json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
            Incoming::Notification(_)
        ));
        assert!(matches!(
            parse_incoming(json!({"jsonrpc":"2.0","id":1,"result":{}})),
            Incoming::Response(_)
        ));
        assert!(matches!(
            parse_incoming(json!([])),
            Incoming::Invalid { .. }
        ));
    }

    #[test]
    fn content_serializes_with_mcp_field_names() {
        let r = CallToolResult {
            content: vec![Content::image_base64("abc", "image/png")],
            is_error: false,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["content"][0]["mimeType"], "image/png");
        assert!(v.get("isError").is_none());
    }

    #[test]
    fn tool_descriptor_round_trips() {
        let d = ToolDescriptor {
            name: "x".into(),
            description: "d".into(),
            input_schema: json!({"type":"object"}),
        };
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["inputSchema"]["type"], "object");
        let back: ToolDescriptor = serde_json::from_value(v).unwrap();
        assert_eq!(d, back);
    }
}
