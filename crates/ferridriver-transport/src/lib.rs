//! Protocol wire transports for ferridriver.
//!
//! - [`bidi`]: `WebDriver` `BiDi` WebSocket transport with command correlation
//!   and event fan-out.
//! - [`webkit`]: Playwright `WebKit` Inspector NUL-delimited JSON pipe
//!   transport, envelope schema, and multi-level JSON-RPC connection router.
//! - [`ws`]: Shared `ws://` / `wss://` WebSocket client connector backed by
//!   `rustls` with native OS roots and Mozilla's `webpki-roots`.

pub mod bidi;
pub mod webkit;
pub mod ws;
