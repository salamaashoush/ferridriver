//! `WebDriver` `BiDi` backend for cross-browser automation.
//!
//! Implements the full ferridriver API over the W3C `WebDriver` `BiDi` protocol.
//! Supports Chrome, Firefox, and future Safari via the standardized protocol.
//!
//! Architecture:
//! - `ferridriver_bidi_proto`: every command, answer and event by its type
//! - `BidiTransport`: WebSocket I/O, answers and events left as text for whoever wants them
//! - `BidiSession`: HTTP session creation + capability negotiation
//! - `BidiBrowser`: Browser lifecycle, context management
//! - `BidiPage`: Full page API (~50 methods) mapped to `BiDi` commands
//! - `BidiElement`: Element interactions via `SharedReferences`
//! - `input`: Action builders for mouse, keyboard, wheel input

pub mod browser;
pub mod element;
mod frames;
pub use crate::backend::w3c_input as input;
pub mod page;
pub(crate) mod relay;
mod remote;
mod scope;
pub(crate) mod session;
#[cfg(test)]
mod session_tests;
pub(crate) use ferridriver_transport::bidi as transport;
mod webdriver;
pub(crate) mod worker;

pub use browser::BidiBrowser;
pub use element::BidiElement;
pub use page::BidiPage;
pub use worker::BidiWorker;
