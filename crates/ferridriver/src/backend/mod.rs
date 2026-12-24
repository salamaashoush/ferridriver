//! Backend abstraction layer for browser automation.
//!
//! Provides a unified API across multiple browser protocols:
//! - `cdp` (`CdpPipe` / `CdpWs`): Chrome `DevTools` Protocol over Unix pipes (fd 3/4) or WebSocket
//! - `bidi`: `WebDriver` `BiDi` over WebSocket (Firefox, Ladybird, Chromium, Safari)
//! - `juggler`: Playwright's Firefox build over its pipe
//! - `webkit`: Playwright's `WebKit` build over `pw_run.sh` (NUL-delimited JSON inspector pipe)
//! - `webdriver`: W3C Classic `WebDriver` over HTTP
//!
//! Uses enum dispatch (not trait objects) for zero-cost abstraction and `Clone` support.

mod any_browser;
mod any_element;
mod any_page;
pub(crate) mod ax;
#[cfg(feature = "webdriver")]
pub mod bidi;
mod binding;
pub mod cdp;
#[cfg(any(feature = "firefox", feature = "webdriver"))]
pub(crate) mod firefox_profile;
mod hold;
pub(crate) mod http;
#[cfg(feature = "firefox")]
pub mod juggler;
mod media;
pub(crate) mod navigation;
pub(crate) mod pdf;
pub(crate) mod pipe_child;
#[cfg(any(feature = "firefox", feature = "webkit"))]
pub(crate) mod piped_owner;
mod popups;
pub(crate) mod refusal;
pub(crate) mod remote_value;
pub(crate) mod requests;
mod scroll;
pub(crate) mod shared_page;
mod types;
#[cfg(feature = "webdriver")]
pub mod w3c_input;
#[cfg(feature = "webdriver")]
pub mod webdriver;
#[cfg(feature = "webkit")]
pub mod webkit;

pub use ferridriver_driver::common;
pub(crate) use ferridriver_driver::json_scan;
pub(crate) use ferridriver_driver::keyboard;
pub(crate) use ferridriver_driver::screencast;
pub(crate) use ferridriver_driver::transport_tasks;
pub(crate) use ferridriver_process::async_tempdir;
pub use ferridriver_process::process;
#[cfg(unix)]
pub use ferridriver_process::reaper;
#[cfg(windows)]
pub use ferridriver_process::windows_spawn;

pub use common::js_escape;
pub use hold::HeldHover;
pub(crate) use shared_page::ErasedWeakPage;
#[doc(hidden)]
pub use shared_page::SharedPageState;
pub(crate) use types::PageBackref;

pub use any_browser::AnyBrowser;
pub use any_element::AnyElement;
#[doc(hidden)]
pub use any_page::{AnyPage, element_from_remote, element_handle_remote};
pub(crate) use binding::{BindingCalls, ExposedBindings, PageBinding, answer_binding};
pub(crate) use media::{DEFAULT_COLOR_SCHEME, SharedMediaEmulation};
pub(crate) use popups::{
  BarrierPasses, CreateLedger, PopupClaim, PopupTaps, PopupWatch, PopupsInFlight, push_opened, push_popup,
};
pub use popups::{Opened, PopupInfo};
pub(crate) use scroll::SCROLL_INTO_VIEW_IF_NEEDED;
pub use types::{
  AxNodeData, AxProperty, BackendClickArgs, BackendHoverArgs, BackendKind, BackgroundColor, ClearCookieOptions,
  CompiledCookieFilter, CookieData, FrameInfo, ImageFormat, MetricData, NavLifecycle, Protocol, SameSite,
  ScreenshotCapture, ScreenshotScale, SetCookieParams, WebDriverProtocol,
};
pub(crate) use types::{deadline_for, ensure_user_data_dir};
