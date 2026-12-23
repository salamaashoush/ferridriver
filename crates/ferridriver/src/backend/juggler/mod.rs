//! Playwright's Firefox build, driven over Juggler.
//!
//! Playwright patches the protocol into Firefox and has no other way to
//! drive this build, which is what its `firefox` means
//! (`packages/playwright-core/src/server/firefox/`). A stock Firefox does
//! not have it and is driven by [`super::bidi`].

pub mod documents;
pub mod launcher;

pub use ferridriver_transport::juggler::{Connection, Event, JugglerError, Session};
pub use launcher::{LaunchConfig, Launched, launch, locate_binary};
