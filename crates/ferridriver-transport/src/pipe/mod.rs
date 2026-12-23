//! JSON messages, each ended by a NUL byte, over a pipe to a browser: how
//! Chromium and Playwright's `WebKit` and Firefox builds are driven.
//!
//! Each speaks a protocol of its own. What they have in common is here:
//! the pipe in [`transport`], and, for the two of Playwright, an
//! [`Exchange`] of commands, answers and events over it. Chromium's
//! commands are matched to their answers where its WebSocket's are too.

pub mod exchange;
pub mod transport;

pub use exchange::{ConnectionError, Exchange, Observer, Waiting};
pub use transport::{Transport, TransportError, WriterHandle, read_frames, write_frames};
