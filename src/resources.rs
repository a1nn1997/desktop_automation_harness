//! Downstream MCP resource tools (`list_mcp_resources`,
//! `list_mcp_resource_templates`, `read_mcp_resource`) over a shared registry
//! of connected MCP clients (e.g. Freefall).

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::mcp::client::McpClient;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{object_schema, opt_str, req_str, ToolRegistry};

#[derive(Default)]
pub struct McpResourceHub {
    clients: RwLock<BTreeMap<String, Arc<McpClient>>>,
}

impl McpResourceHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn add_client(&self, name: &str, client: Arc<McpClient>) {
        self.clients
            .write()
            .expect("resource hub poisoned")
            .insert(name.to_string(), client);
    }

    pub fn remove_client(&self, name: &str) {
        self.clients
            .write()
            .expect("resource hub poisoned")
            .remove(name);
    }

    pub fn server_names(&self) -> Vec<String> {
        self.clients
            .read()
            .expect("resource hub poisoned")
            .keys()
            .cloned()
            .collect()
    }

    pub fn client(&self, name: &str) -> Result<Arc<McpClient>> {
        self.clients
            .read()
            .expect("resource hub poisoned")
            .get(name)
            .cloned()
            .ok_or_else(|| {
                let available = self.server_names();
                anyhow!(
                    "unknown MCP server `{name}`; connected servers: {}",
                    if available.is_empty() {
                        "(none)".to_string()
                    } else {
                        available.join(", ")
                    }
                )
            })
    }
}

pub fn register_tools(registry: &Arc<ToolRegistry>, hub: Arc<McpResourceHub>) {
    {
        let hub = hub.clone();
        registry.register_fn(
            "list_mcp_resources",
            "List resources available from an MCP server.",
            object_schema(
                json!({
                    "server": {"type": "string", "description": "Configured MCP server name."},
                    "cursor": {"type": "string", "description": "Continuation cursor returned by this server."}
                }),
                &["server"],
            ),
            move |args| {
                let hub = hub.clone();
                async move {
                    let server = req_str(&args, "server")?;
                    let cursor = opt_str(&args, "cursor");
                    let client = hub.client(server)?;
                    let result = client.list_resources(cursor).await?;
                    Ok(CallToolResult::json(&result))
                }
            },
        );
    }
    {
        let hub = hub.clone();
        registry.register_fn(
            "list_mcp_resource_templates",
            "List parameterized resource URI templates from an MCP server.",
            object_schema(
                json!({
                    "server": {"type": "string", "description": "Configured MCP server name."},
                    "cursor": {"type": "string", "description": "Continuation cursor returned by this server."}
                }),
                &["server"],
            ),
            move |args| {
                let hub = hub.clone();
                async move {
                    let server = req_str(&args, "server")?;
                    let cursor = opt_str(&args, "cursor");
                    let client = hub.client(server)?;
                    let result = client.list_resource_templates(cursor).await?;
                    Ok(CallToolResult::json(&result))
                }
            },
        );
    }
    {
        let hub = hub.clone();
        registry.register_fn(
            "read_mcp_resource",
            "Read an MCP resource by URI from the named server. Use a listed URI or an expanded resource template.",
            object_schema(
                json!({
                    "server": {"type": "string", "description": "Configured MCP server name."},
                    "uri": {"type": "string", "description": "Resource URI to read."}
                }),
                &["server", "uri"],
            ),
            move |args| {
                let hub = hub.clone();
                async move {
                    let server = req_str(&args, "server")?;
                    let uri = req_str(&args, "uri")?;
                    if uri.trim().is_empty() {
                        bail!("`uri` must not be empty");
                    }
                    let client = hub.client(server)?;
                    let result = client.read_resource(uri).await?;
                    Ok(CallToolResult::json(&result))
                }
            },
        );
    }
}

pub fn server_list(hub: &McpResourceHub) -> Value {
    json!(hub.server_names())
}

#[allow(dead_code)]
fn _unused(_: Value) {}
