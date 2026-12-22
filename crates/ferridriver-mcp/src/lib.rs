//! ferridriver-mcp -- Browser automation MCP server library.
//!
//! Provides a fully-functional MCP server for browser automation that
//! consumers can customize and extend:
//!
//! - Implement [`McpServerConfig`] to control chrome args (base + per-instance),
//!   instance resolution, and server metadata.
//! - Use [`McpServer::with_extra_tools`] to compose additional tool routers.
//! - Use [`McpServer::with_extension`] to attach custom state accessible
//!   from tool handlers via [`McpServer::extension`].

pub mod bdd_engine;
pub mod config;
pub mod extension;
pub mod mcp;
pub mod params;
pub mod server;
pub mod tools;

use rmcp::model::Tool;

// Re-export key types at crate root for ergonomic imports.
pub use config::FileConfig;
pub use server::{AnnotationMode, DefaultConfig, McpServer, McpServerConfig, SharedState, State};

/// Browser tool definitions (no live `BrowserState` required). Sorted by name.
#[must_use]
pub fn list_browser_tools() -> Vec<Tool> {
  McpServer::tool_router().list_all()
}
