//! ferridriver -- Rust-based browser automation library.
//!
//! Provides a Playwright-shaped API for browser automation across
//! multiple backends (CDP WebSocket, CDP Pipes, Playwright `WebKit`,
//! `WebDriver` `BiDi`).
//!
//! # Quick Start
//!
//! ```no_run
//! # use ferridriver::prelude::*;
//! # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
//! use ferridriver::chromium;
//!
//! let browser = chromium().launch().await?;
//! let page = browser.new_page_with_url("https://example.com").await?;
//!
//! // Playwright-style locators; options chain as builder setters
//! page.get_by_role("link").name("More").click().await?;
//! page.locator("#search").fill("rust").timeout(2_000).await?;
//!
//! // Content extraction
//! let title = page.title().await?;
//! let md = page.markdown().await?;
//! # Ok(())
//! # }
//! ```

#![cfg_attr(
  not(all(feature = "firefox", feature = "webkit", feature = "webdriver")),
  allow(
    dead_code,
    irrefutable_let_patterns,
    unreachable_code,
    unused_imports,
    unused_variables,
    unreachable_patterns,
    reason = "what the browsers share has parts only a browser left out uses; a build with all of them has none"
  )
)]

// ── Public API (Playwright-compatible) ──
pub mod abort;
pub mod accessibility;
pub mod action;
pub mod action_gate;
pub mod browser;
pub mod browser_resources;
pub mod browser_server;
pub mod browser_type;
mod callback;
pub mod canaries;
pub mod capture_api;
/// The Chrome `DevTools` Protocol by type, for [`CdpSession::execute`] and
/// [`CdpSession::listen`].
pub use ferridriver_cdp_proto as cdp;
pub mod cdp_session;
pub mod clock;
pub mod console_message;
pub mod context;
pub mod coverage;
pub mod credentials;
pub mod debugger;
pub use ferridriver_types::devices;
pub mod dialog;
pub use ferridriver_driver::disposable;
pub mod download;
pub mod element_handle;
pub use ferridriver_error as error;
pub mod evaluate;
pub mod event;
pub mod events;
pub mod expect;
pub mod extension;
pub mod file_chooser;
pub mod frame;
pub mod handler;
pub(crate) use ferridriver_driver::frame_cache;
pub mod har;
pub mod heal;
mod imaging;
pub mod js_handle;
pub mod locator;
pub mod locator_builder;
pub use ferridriver_trace::locator_generator;
pub mod locator_handler;
#[cfg(feature = "mock")]
pub mod mock;
pub mod navigation_policy;
pub mod network;
pub(crate) mod network_idle;
pub mod observed;
pub(crate) use ferridriver_driver::operation_budget;
pub mod options;
pub mod page;
pub mod page_tools;
pub mod pool;
pub use ferridriver_driver::pause;
pub(crate) use ferridriver_driver::permissions;
pub mod picker;
#[doc(hidden)]
pub mod private_world;
pub mod protocol;
pub mod response;
pub mod screencast;
pub mod secret_fill;
pub(crate) mod snapshotter;
pub use ferridriver_driver::totp;
pub use ferridriver_driver::url_matcher;
pub mod web_bot_auth;
pub mod web_error;
pub mod web_mcp;

pub use action::Action;
pub use browser::Browser;
pub use browser_resources::BrowserResources;
#[cfg(feature = "firefox")]
pub use browser_type::firefox;
#[cfg(feature = "webkit")]
pub use browser_type::webkit;
pub use browser_type::{BrowserType, chromium, lightpanda};
#[cfg(feature = "webdriver")]
pub use browser_type::{ladybird, safari};
pub use cdp_session::{CdpSendOptions, CdpSession};
pub use clock::Clock;
pub use context::BrowserContext;
pub use disposable::Disposable;
pub use element_handle::{BoundingBox, ElementHandle, ElementState};
pub use error::{FerriError, Result};
pub use events::{
  BindingReturn, BindingSource, ContextEvent, ContextEventEmitter, Emitter, EmitterEvent, EventEmitter,
  EventSubscription, ExposedBinding, ExposedFn, PageEvent,
};
pub use frame::Frame;
pub use js_handle::{HandleRemote, JSHandle};
pub use locator::{FrameLocator, Locator};
pub use locator_builder::LocatorBuilder;
pub use page::Page;
pub use url_matcher::{UrlMatcher, UrlPredicate};
pub use video::Video;

/// What an ordinary program names: the entry points, the handles they lead to
/// and the values its calls take.
pub mod prelude {
  pub use crate::backend::{CookieData, SameSite};
  pub use crate::browser::Browser;
  #[cfg(feature = "firefox")]
  pub use crate::browser_type::firefox;
  #[cfg(feature = "webkit")]
  pub use crate::browser_type::webkit;
  pub use crate::browser_type::{BrowserType, chromium};
  pub use crate::console_message::ConsoleMessage;
  pub use crate::context::BrowserContext;
  pub use crate::dialog::Dialog;
  pub use crate::disposable::Disposable;
  pub use crate::download::Download;
  pub use crate::element_handle::{ElementHandle, ElementState};
  pub use crate::error::{FerriError, Result};
  pub use crate::event;
  pub use crate::file_chooser::FileChooser;
  pub use crate::frame::Frame;
  pub use crate::http_client::{HttpClient, HttpResponse};
  pub use crate::js_handle::JSHandle;
  pub use crate::locator::{FrameLocator, Locator};
  pub use crate::network::{Request, Response, WebSocket, WebSocketPayload};
  pub use crate::options::{
    FilePayload, Geolocation, HttpCredentials, InitScriptSource, LoadState, MediaOverride, Modifier, MouseButton,
    NetworkConditions, NewPageOptions, ScreenshotFormat, SelectOptionValue, StorageState, StorageStateInput,
    ViewportOption, WaitState,
  };
  pub use crate::page::Page;
  pub use crate::route::{AbortReason, Route};
  pub use crate::url_matcher::UrlMatcher;
  pub use crate::web_error::WebError;
  pub use crate::web_socket_route::{WebSocketRoute, WsMessage};
  pub use crate::worker::Worker;
}

// ── Public lower-level modules (needed by MCP server and consumers) ──
pub mod backend;
mod proxy_relay;
pub mod route;
mod screenshotter;
pub mod snapshot;
#[doc(hidden)]
pub mod state;
mod timeout_settings;
pub mod trace;
pub use ferridriver_driver::trace_categories;
pub mod tracing;
pub mod web_socket_route;

// ── Browser installation ──
pub mod android;
pub mod device;
pub use ferridriver_install as install;
pub mod ios;

// ── Implementation modules (used by MCP server, will be internalized) ──
#[doc(hidden)]
pub mod actions;
#[doc(hidden)]
pub mod ffmpeg;
pub mod http_client;
pub mod selectors;
pub mod video;

// ── Backend sessions & workers ──
#[cfg(feature = "webkit")]
pub mod webkit_session;
pub mod worker;
mod x509;
