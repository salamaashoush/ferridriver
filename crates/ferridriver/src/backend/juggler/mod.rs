//! Playwright's Firefox build, driven over Juggler.
//!
//! Playwright patches the protocol into Firefox and has no other way to
//! drive this build, which is what its `firefox` means
//! (`packages/playwright-core/src/server/firefox/`). A stock Firefox does
//! not have it and is driven by [`super::bidi`].

pub mod browser;
pub mod capture;
pub mod context;
pub mod documents;
pub mod element;
pub mod events;
pub mod input;
pub mod launcher;
pub mod network;
pub mod page;
pub mod scripts;
pub mod settings;
pub mod worker;
mod world;

pub use browser::JugglerBrowser;
pub use context::JugglerContext;
pub use element::JugglerElement;
pub use ferridriver_juggler_proto as protocol;
pub use ferridriver_transport::juggler::{Connection, Session, WorkerSession};
pub use launcher::{LaunchConfig, Launched, launch, locate_binary};
pub use page::{JugglerPage, Remote};
