//! Playwright's `WebKit` Inspector protocol: its messages, and the sessions
//! of the browser, a page proxy and a target.

pub mod connection;
pub mod protocol;

pub use connection::{Connection, RouteObserver, Session};
pub use protocol::{Envelope, ErrorPayload};
