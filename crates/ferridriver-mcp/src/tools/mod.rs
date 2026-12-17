//! MCP tool definitions -- split by category, each with its own `tool_router`.
//!
//! Each submodule defines tools in a separate `#[tool_router]` impl block.
//! Routers are combined via `+` in `McpServer::tool_router()`.
//!
//! # Surface by category
//!
//! - **navigation** — session bootstrap: `connect`, `navigate`, `page`
//! - **content** — observation + light JS: `snapshot`, `screenshot`,
//!   `evaluate`, `search_page`, `extract_structured`
//! - **network** — session diagnostics: `diagnostics`
//! - **script** — imperative scripting: `run_script` (the action path)
//! - **bdd** — `run_bdd`: Gherkin features (inline or files) through the
//!   same engine as the `ferridriver bdd` CLI (JS/TS steps included)
//! - **extensions** — `ferridriver_extensions`: introspect loaded extensions
//! - **webmcp** — `webmcp_tools`, `webmcp_call`: the tools a page registers
//!   for agents through `WebMCP`
//!
//! Browser interaction flows through `run_script`, which exposes `page`,
//! `context`, and `request` globals over the ferridriver core.

pub mod bdd;
pub mod content;
mod diagnostics;
pub mod extensions;
pub mod mock;
pub mod navigation;
pub mod network;
pub mod script;
pub mod webmcp;

use crate::server::McpServer;
use rmcp::handler::server::router::tool::ToolRouter;

impl McpServer {
  /// Build the base tool router by combining all category routers.
  ///
  /// Stored in a field on construction so consumers can merge extra tools
  /// via `with_extra_tools()`. The `#[tool_handler]` macro dispatches
  /// through the field (`self.tool_router`) rather than calling this method.
  #[must_use]
  pub fn tool_router() -> ToolRouter<Self> {
    Self::navigation_router()
      + Self::content_router()
      + Self::network_router()
      + Self::mock_router()
      + Self::script_router()
      + Self::bdd_router()
      + Self::extensions_router()
      + Self::webmcp_router()
  }
}
