//! MCP protocol, server and client implementations.

pub mod client;
pub mod protocol;
pub mod server;

pub use client::{McpClient, ProxyTool};
pub use protocol::{
    CallToolResult, Content, Implementation, InitializeResult, Request, Response, RpcError,
    ToolDescriptor,
};
pub use server::{http, serve_stdio, McpServer, ServerInfo};
