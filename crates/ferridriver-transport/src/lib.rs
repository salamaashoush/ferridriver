//! Protocol wire transports for ferridriver.
//!
//! - [`bidi`]: `WebDriver` `BiDi` WebSocket transport with command correlation
//!   and event fan-out.
//! - [`juggler`]: the pipe protocol of Playwright's Firefox build.
//! - [`notification`]: an event as it came, read by type once for everyone.
//! - [`pipe`]: the pipe browsers are driven over, and what is common to
//!   the protocols spoken on it.
//! - [`webkit`]: Playwright `WebKit` Inspector envelope schema and
//!   multi-level sessions.
//! - [`ws`]: Shared `ws://` / `wss://` WebSocket client connector backed by
//!   `rustls` with native OS roots and Mozilla's `webpki-roots`.

#[cfg(feature = "bidi")]
pub mod bidi;
#[cfg(feature = "juggler")]
pub mod juggler;
pub mod notification;
pub mod pipe;
#[cfg(feature = "webkit")]
pub mod webkit;
pub mod ws;
