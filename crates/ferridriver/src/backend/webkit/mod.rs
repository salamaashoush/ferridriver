//! Playwright `WebKit` backend.
//!
//! Speaks Playwright's `WebKit` Inspector protocol over a NUL-byte-delimited
//! JSON pipe to a `pw_run.sh` child process. Same transport / message
//! envelope on every platform.

/// What a page calls itself unless its context says otherwise, as in
/// Playwright (`wkBrowser.ts`): the engine's own name for itself leaves out
/// the `Version` and `Safari` parts that sites look for.
pub(crate) const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.2 Safari/605.1.15";

pub mod browser;
pub use ferridriver_transport::webkit::connection;
pub mod element;
pub mod events;
pub mod input;
pub mod launcher;
pub(crate) mod owner;
pub mod page;
pub use ferridriver_transport::webkit::protocol;
pub use ferridriver_transport::webkit::transport;
pub(crate) mod worker;

pub use browser::{BrowserError, WebKitBrowser};
pub use connection::{Connection, ConnectionError, Session};
pub use element::WebKitElement;
pub use launcher::{LaunchConfig, LaunchError, locate_binary};
pub use page::WebKitPage;
pub use transport::{Transport, TransportError};
pub use worker::WebKitWorker;
