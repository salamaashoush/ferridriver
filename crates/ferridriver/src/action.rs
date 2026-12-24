//! Deferred action builders: every option-taking operation returns an
//! [`Action`] that runs when awaited, so the default path needs no option
//! arguments and options chain as setters:
//!
//! ```no_run
//! # use ferridriver::prelude::*;
//! # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame, url: &str) -> Result<()> {
//! page.goto("https://example.com").await?;
//! page.goto(url).wait_until(LoadState::NetworkIdle).timeout(10_000).await?;
//! locator.click().button(MouseButton::Right).position((10.0, 20.0)).await?;
//! # Ok(())
//! # }
//! ```
//!
//! An action is turned into a future by the `.await`, and is none itself: its
//! options would then be part of every future that awaits it. What wants a
//! [`Future`], as `tokio::spawn`, `join!` and `join_all` do, is given
//! [`into_future()`](IntoFuture::into_future):
//!
//! ```no_run
//! # use ferridriver::prelude::*;
//! # async fn example(page: Page, pages: Vec<Page>, locator: Locator) -> Result<()> {
//! let answer = tokio::spawn(page.goto("https://example.com").timeout(5_000).into_future());
//! let (first, second) = tokio::join!(
//!   locator.first().inner_text().into_future(),
//!   locator.nth(1).inner_text().into_future(),
//! );
//! let reloads = pages.iter().map(|page| page.reload().into_future());
//! let answers = futures::future::join_all(reloads).await;
//! # Ok(())
//! # }
//! ```
//!
//! Bindings that already hold a parsed option bag lower it wholesale via
//! [`Action::options`] / [`Action::maybe_options`].

use std::future::{Future, IntoFuture};
use std::pin::Pin;

use crate::error::Result;

/// Boxed future produced by an [`Action`].
pub type ActionFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// A deferred operation with option bag `O`, resolving to `T` when awaited.
#[must_use = "actions do nothing until awaited"]
pub struct Action<'a, O, T> {
  opts: O,
  run: Box<dyn FnOnce(O) -> ActionFuture<'a, T> + Send + 'a>,
  /// Where the caller wrote this action, for the trace and for
  /// `test --debug`. Every builder is `#[track_caller]`, so the location
  /// captured below is the user's line and not the builder's body.
  origin: crate::trace::CallOrigin,
  signal: Option<crate::abort::AbortSignal>,
}

impl<'a, O: Default, T> Action<'a, O, T> {
  /// An operation that runs `run` with the options set until it is awaited.
  #[track_caller]
  pub fn new(run: impl FnOnce(O) -> ActionFuture<'a, T> + Send + 'a) -> Self {
    Self {
      opts: O::default(),
      run: Box::new(run),
      origin: crate::trace::call_origin_here(),
      signal: None,
    }
  }
}

impl<O, T> Action<'_, O, T> {
  /// Change the option bag. Setters of options defined in other crates build on this.
  pub fn with(mut self, change: impl FnOnce(&mut O)) -> Self {
    change(&mut self.opts);
    self
  }

  /// Replace the whole option bag.
  pub fn options(mut self, opts: O) -> Self {
    self.opts = opts;
    self
  }

  /// Replace the option bag when `Some`; keep defaults when `None`.
  pub fn maybe_options(self, opts: Option<O>) -> Self {
    match opts {
      Some(o) => self.options(o),
      None => self,
    }
  }

  /// Playwright's `signal` option: stop the operation with `AbortError`
  /// when `signal` fires.
  pub fn signal(mut self, signal: crate::abort::AbortSignal) -> Self {
    self.signal = Some(signal);
    self
  }

  /// [`Action::signal`] when `Some`.
  pub fn maybe_signal(mut self, signal: Option<crate::abort::AbortSignal>) -> Self {
    self.signal = signal.or(self.signal);
    self
  }
}

impl<O: std::fmt::Debug, T> std::fmt::Debug for Action<'_, O, T> {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("Action")
      .field("options", &self.opts)
      .finish_non_exhaustive()
  }
}

// `T: 'a` because scoping the call origin wraps the boxed future in a new
// type, which the `+ 'a` object bound then has to hold for.
impl<'a, O, T: 'a> IntoFuture for Action<'a, O, T> {
  type Output = Result<T>;
  type IntoFuture = ActionFuture<'a, T>;

  fn into_future(self) -> Self::IntoFuture {
    let origin = self.origin;
    let mut fut = (self.run)(self.opts);
    if let Some(signal) = self.signal {
      fut = Box::pin(crate::abort::scope(Some(signal), crate::abort::guard(fut)));
    } else if crate::abort::current().is_some() {
      fut = Box::pin(crate::abort::guard(fut));
    }
    // Nothing captured a site (nothing is tracing, observing or gating), so
    // there is nothing to scope and no reason to box a second time.
    if origin.location.is_none() {
      return fut;
    }
    Box::pin(crate::trace::with_call_origin(origin, fut))
  }
}

/// Generates one chainable setter on `Action<'_, $opts, T>`.
///
/// - `opt` fields are `Option<U>` on the bag: the setter takes `impl Into<U>`.
/// - `vec` fields are `Vec<U>`: the setter takes any `IntoIterator<Item = U>`.
/// - `raw` fields are assigned directly through `Into`.
macro_rules! action_setter {
  ($opts:path, opt $name:ident, $ty:ty) => {
    impl<T> Action<'_, $opts, T> {
      #[doc = concat!("Set the `", stringify!($name), "` option.")]
      pub fn $name(mut self, value: impl Into<$ty>) -> Self {
        self.opts.$name = Some(value.into());
        self
      }
    }
  };
  // Whole numbers are taken as they are: through `Into`, a bare literal is
  // an `i32` and does not convert.
  ($opts:path, num $name:ident, $ty:ty) => {
    impl<T> Action<'_, $opts, T> {
      #[doc = concat!("Set the `", stringify!($name), "` option.")]
      pub fn $name(mut self, value: $ty) -> Self {
        self.opts.$name = Some(value);
        self
      }
    }
  };
  ($opts:path, vec $name:ident, $ty:ty) => {
    impl<T> Action<'_, $opts, T> {
      #[doc = concat!("Set the `", stringify!($name), "` option.")]
      pub fn $name(mut self, value: impl IntoIterator<Item = $ty>) -> Self {
        self.opts.$name = value.into_iter().collect();
        self
      }
    }
  };
  ($opts:path, raw $name:ident, $ty:ty) => {
    impl<T> Action<'_, $opts, T> {
      #[doc = concat!("Set the `", stringify!($name), "` option.")]
      pub fn $name(mut self, value: impl Into<$ty>) -> Self {
        self.opts.$name = value.into();
        self
      }
    }
  };
  // Millisecond fields (timeouts, delays): accept `u64` ms or `Duration`.
  ($opts:path, ms $name:ident, $ty:ty) => {
    impl<T> Action<'_, $opts, T> {
      #[doc = concat!("Set the `", stringify!($name), "` option (milliseconds or `Duration`).")]
      pub fn $name(mut self, value: impl Into<crate::options::TimeoutMs>) -> Self {
        self.opts.$name = Some(value.into().0);
        self
      }
    }
  };
  // `Vec<String>` fields: accept any iterator of string-likes.
  ($opts:path, strs $name:ident, $ty:ty) => {
    impl<T> Action<'_, $opts, T> {
      #[doc = concat!("Set the `", stringify!($name), "` option.")]
      pub fn $name(mut self, value: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.opts.$name = value.into_iter().map(Into::into).collect();
        self
      }
    }
  };
  // `Option<Vec<String>>` fields: likewise.
  ($opts:path, names $name:ident, $ty:ty) => {
    impl<T> Action<'_, $opts, T> {
      #[doc = concat!("Set the `", stringify!($name), "` option.")]
      pub fn $name(mut self, value: impl IntoIterator<Item = impl Into<$ty>>) -> Self {
        self.opts.$name = Some(value.into_iter().map(Into::into).collect());
        self
      }
    }
  };
  // Maps of text to text: accept any iterator of pairs, a map or an array.
  ($opts:path, pairs $name:ident, $ty:ty) => {
    impl<T> Action<'_, $opts, T> {
      #[doc = concat!("Set the `", stringify!($name), "` option.")]
      pub fn $name(mut self, value: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>) -> Self {
        self.opts.$name = Some(
          value
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect(),
        );
        self
      }
    }
  };
  // For fields whose name would collide with a Rust method-naming
  // convention (`is_*` setters taking `self` by value trip
  // `clippy::wrong_self_convention`).
  ($opts:path, named $method:ident $name:ident, $ty:ty) => {
    impl<T> Action<'_, $opts, T> {
      #[doc = concat!("Set the `", stringify!($name), "` option.")]
      pub fn $method(mut self, value: impl Into<$ty>) -> Self {
        self.opts.$name = Some(value.into());
        self
      }
    }
  };
}

macro_rules! action_options {
  ($opts:path { $( $kind:ident $($name:ident)+ : $ty:ty ),* $(,)? }) => {
    $( action_setter!($opts, $kind $($name)+, $ty); )*
  };
}

action_options!(crate::options::LaunchOptions {
  opt headless: bool,
  opt executable_path: String,
  strs args: String,
  vec extensions: std::path::PathBuf,
  opt channel: String,
  pairs env: String,
  ms slow_mo: u64,
  ms timeout: u64,
  opt downloads_path: std::path::PathBuf,
  opt ignore_default_args: crate::options::IgnoreDefaultArgs,
  opt chromium_sandbox: bool,
  opt firefox_user_prefs: rustc_hash::FxHashMap<String, serde_json::Value>,
  opt proxy: crate::options::ProxyConfig,
  opt traces_dir: std::path::PathBuf,
  opt handle_sighup: bool,
  opt handle_sigint: bool,
  opt handle_sigterm: bool,
});

action_options!(crate::options::ConnectOptions {
  pairs headers: String,
  ms slow_mo: u64,
  ms timeout: u64,
  opt expose_network: String,
  opt capabilities: serde_json::Value,
});

action_options!(crate::options::ConnectOverCdpOptions {
  pairs headers: String,
  ms slow_mo: u64,
  ms timeout: u64,
  opt artifacts_dir: std::path::PathBuf,
  raw no_defaults: bool,
  named local is_local: bool,
});

action_options!(crate::options::LaunchPersistentContextOptions {
  raw launch: crate::options::LaunchOptions,
  raw context: crate::options::BrowserContextOptions,
});

action_options!(crate::options::NewPageOptions {
  raw background: bool,
  raw window: bool,
});

action_options!(crate::options::RouteOptions {
  num times: u32,
});

action_options!(crate::options::AddLocatorHandlerOptions {
  num times: u32,
  opt no_wait_after: bool,
});

action_options!(crate::route::RouteFetchOptions {
  opt url: String,
  opt method: String,
  pairs headers: String,
  opt post_data: Vec<u8>,
  num max_redirects: u32,
  num max_retries: u32,
  ms timeout: u64,
});

action_options!(crate::route::ContinueOverrides {
  opt url: String,
  opt method: String,
  pairs headers: String,
  opt post_data: Vec<u8>,
});

action_options!(crate::route::AbortOptions {
  raw reason: crate::route::AbortReason,
});

action_options!(crate::route::FulfillOptions {
  opt body: Vec<u8>,
  opt content_type: String,
  opt path: std::path::PathBuf,
});

impl<T> Action<'_, crate::route::FulfillOptions, T> {
  /// Playwright's `status` option.
  pub fn status(self, status: u16) -> Self {
    self.with(|options| options.status = Some(status.into()))
  }

  /// One more header of the response.
  pub fn header(self, name: impl Into<String>, value: impl Into<String>) -> Self {
    self.headers([(name, value)])
  }

  /// Playwright's `headers` option. They add to those set before.
  pub fn headers(self, headers: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>) -> Self {
    let headers = headers.into_iter().map(|(name, value)| (name.into(), value.into()));
    self.with(|options| options.headers.get_or_insert_default().extend(headers))
  }

  /// Playwright's `json` option: `value` as the body, and the content type
  /// that goes with it.
  pub fn json(self, value: &(impl serde::Serialize + ?Sized)) -> Self {
    self.with(|options| match serde_json::to_value(value) {
      Ok(value) => options.json = Some(value),
      Err(error) => options.refused = Some(error.into()),
    })
  }

  /// Playwright's `response` option: what `route.fetch()` or a request of
  /// one's own was answered with, for all that is not set here.
  pub fn response(self, response: &crate::http_client::HttpResponse) -> Self {
    self.with(|options| {
      options.response = Some(response.clone());
      options.layered = true;
    })
  }
}

action_options!(crate::options::CookiesOptions {
  strs urls: String,
});

action_options!(crate::options::GrantPermissionsOptions {
  opt origin: String,
});

action_options!(crate::options::GotoOptions {
  opt wait_until: crate::options::LoadState,
  ms timeout: u64,
  opt referer: String,
});

action_options!(crate::options::NavigationOptions {
  opt wait_until: crate::options::LoadState,
  ms timeout: u64,
});

action_options!(crate::options::SetContentOptions {
  opt wait_until: crate::options::LoadState,
  ms timeout: u64,
});

action_options!(crate::options::WaitForNavigationOptions {
  opt url: crate::url_matcher::UrlMatcher,
  opt wait_until: crate::options::LoadState,
  ms timeout: u64,
});

action_options!(crate::options::ContentOptions {
  opt include_shadow: bool,
});

action_options!(crate::options::ClickOptions {
  opt button: crate::options::MouseButton,
  num click_count: u32,
  ms delay: u64,
  opt force: bool,
  vec modifiers: crate::options::Modifier,
  opt no_wait_after: bool,
  opt position: crate::options::Point,
  num steps: u32,
  ms timeout: u64,
  opt trial: bool,
  opt scroll: crate::options::ActionScroll,
});

action_options!(crate::options::DblClickOptions {
  opt button: crate::options::MouseButton,
  ms delay: u64,
  opt force: bool,
  vec modifiers: crate::options::Modifier,
  opt no_wait_after: bool,
  opt position: crate::options::Point,
  num steps: u32,
  ms timeout: u64,
  opt trial: bool,
  opt scroll: crate::options::ActionScroll,
});

action_options!(crate::options::FillOptions {
  opt force: bool,
  opt no_wait_after: bool,
  ms timeout: u64,
});

action_options!(crate::options::PressOptions {
  ms delay: u64,
  opt no_wait_after: bool,
  ms timeout: u64,
});

action_options!(crate::options::TypeOptions {
  ms delay: u64,
  opt no_wait_after: bool,
  ms timeout: u64,
});

action_options!(crate::options::CheckOptions {
  opt force: bool,
  opt no_wait_after: bool,
  opt position: crate::options::Point,
  ms timeout: u64,
  opt trial: bool,
  opt scroll: crate::options::ActionScroll,
});

action_options!(crate::options::SelectOptionOptions {
  opt force: bool,
  opt no_wait_after: bool,
  ms timeout: u64,
});

action_options!(crate::options::SetInputFilesOptions {
  opt no_wait_after: bool,
  ms timeout: u64,
});

action_options!(crate::options::DispatchEventOptions {
  ms timeout: u64,
  raw event_init: crate::protocol::SerializedArgument,
});

action_options!(crate::options::HoverOptions {
  opt force: bool,
  vec modifiers: crate::options::Modifier,
  opt no_wait_after: bool,
  opt position: crate::options::Point,
  ms timeout: u64,
  opt trial: bool,
  opt scroll: crate::options::ActionScroll,
});

action_options!(crate::options::TapOptions {
  opt force: bool,
  vec modifiers: crate::options::Modifier,
  opt no_wait_after: bool,
  opt position: crate::options::Point,
  ms timeout: u64,
  opt trial: bool,
  opt scroll: crate::options::ActionScroll,
});

action_options!(crate::options::DragAndDropOptions {
  opt force: bool,
  opt no_wait_after: bool,
  opt source_position: crate::options::Point,
  opt target_position: crate::options::Point,
  num steps: u32,
  opt strict: bool,
  ms timeout: u64,
  opt trial: bool,
  opt scroll: crate::options::ActionScroll,
});

action_options!(crate::options::DropOptions {
  vec modifiers: crate::options::Modifier,
  opt position: crate::options::Point,
  ms timeout: u64,
});

action_options!(crate::options::EvaluateOptions {
  ms timeout: u64,
});

action_options!(crate::options::TimeoutOptions {
  ms timeout: u64,
});

action_options!(crate::options::SelectorReadOptions {
  opt strict: bool,
  ms timeout: u64,
});

action_options!(crate::options::WaitOptions {
  opt state: crate::options::WaitState,
  opt strict: bool,
  ms timeout: u64,
});

action_options!(crate::options::WaitForUrlOptions {
  opt wait_until: crate::options::LoadState,
  ms timeout: u64,
});

action_options!(crate::backend::ClearCookieOptions {
  opt name: crate::options::StringOrRegex,
  opt domain: crate::options::StringOrRegex,
  opt path: crate::options::StringOrRegex,
});

action_options!(crate::coverage::JsCoverageOptions {
  opt reset_on_navigation: bool,
  opt report_anonymous_scripts: bool,
});

action_options!(crate::coverage::CssCoverageOptions {
  opt reset_on_navigation: bool,
});

action_options!(crate::trace::TracingStartOptions {
  opt name: String,
  opt title: String,
  raw screenshots: bool,
  raw snapshots: bool,
  raw sources: bool,
  raw attachments: bool,
  raw streaming: crate::trace::TraceStreaming,
  opt scoped_secrets: std::sync::Arc<crate::secret_fill::ScopedSecretStore>,
  opt secrets: crate::response::Secrets,
});

action_options!(crate::trace::TracingChunkOptions {
  opt name: String,
  opt title: String,
});

action_options!(crate::trace::TracingStopOptions {
  opt path: std::path::PathBuf,
});

action_options!(crate::accessibility::AccessibilityOptions {
  strs include: String,
  strs exclude: String,
  strs tags: String,
  strs disable_rules: String,
  opt min_impact: crate::accessibility::AccessibilityImpact,
});

action_options!(crate::options::AddScriptTagOptions {
  opt content: String,
  opt path: std::path::PathBuf,
  opt script_type: String,
  opt url: String,
});

action_options!(crate::options::AddStyleTagOptions {
  opt content: String,
  opt path: std::path::PathBuf,
  opt url: String,
});

action_options!(crate::options::QuerySelectorOptions {
  opt strict: bool,
});

action_options!(crate::options::AddInitScriptOptions {
  opt arg: serde_json::Value,
});

action_options!(crate::options::UnrouteAllOptions {
  opt behavior: crate::options::UnrouteBehavior,
});

action_options!(crate::options::HighlightOptions {
  opt style: crate::options::HighlightStyle,
});

action_options!(crate::options::DeleteCookieOptions {
  opt domain: String,
});

action_options!(crate::options::PageTracingOptions {
  names categories: String,
});

action_options!(crate::browser::BrowserTracingOptions {
  opt page: crate::page::Page,
  opt path: std::path::PathBuf,
  raw screenshots: bool,
  names categories: String,
});

action_options!(crate::clock::ClockInstallOptions {
  opt time: crate::clock::ClockTime,
});

action_options!(crate::tracing::TracingGroupOptions {
  opt location: crate::trace::StackFrame,
});

action_options!(crate::screencast::ShowActionsOptions {
  opt position: crate::screencast::ActionPosition,
  ms duration: u64,
  num font_size: u32,
  opt style: crate::screencast::ActionDecorationStyle,
  opt cursor: bool,
});

action_options!(crate::screencast::ShowOverlayOptions {
  ms duration: u64,
});

action_options!(crate::screencast::ShowChapterOptions {
  opt description: String,
  ms duration: u64,
});

action_options!(crate::options::WaitForLoadStateOptions {
  opt state: crate::options::LoadState,
  ms timeout: u64,
});

action_options!(crate::options::AriaSnapshotOptions {
  opt mode: crate::options::AriaSnapshotMode,
  num depth: i32,
  opt boxes: bool,
  ms timeout: u64,
});

action_options!(crate::snapshot::SnapshotOptions {
  num depth: i32,
  opt track: String,
  raw strip_hidden_text: bool,
});

action_options!(crate::options::ScreenshotOptions {
  opt animations: crate::options::AnimationsMode,
  opt caret: crate::options::CaretMode,
  opt clip: crate::options::ClipRect,
  opt full_page: bool,
  opt format: crate::options::ScreenshotFormat,
  vec mask: crate::locator::Locator,
  opt mask_color: String,
  opt omit_background: bool,
  opt path: std::path::PathBuf,
  num quality: i64,
  opt scale: crate::options::ScreenshotScale,
  opt style: String,
  ms timeout: u64,
  opt auto_mask_secrets: bool,
});

action_options!(crate::options::PdfOptions {
  opt format: String,
  opt path: std::path::PathBuf,
  opt scale: f64,
  opt display_header_footer: bool,
  opt header_template: String,
  opt footer_template: String,
  opt print_background: bool,
  opt landscape: bool,
  opt page_ranges: String,
  opt width: crate::options::PdfSize,
  opt height: crate::options::PdfSize,
  opt margin: crate::options::PdfMargin,
  opt prefer_css_page_size: bool,
  opt outline: bool,
  opt tagged: bool,
});

action_options!(crate::options::ElementScreenshotOptions {
  opt animations: crate::options::AnimationsMode,
  opt caret: crate::options::CaretMode,
  opt format: crate::options::ScreenshotFormat,
  vec mask: crate::locator::Locator,
  opt mask_color: String,
  opt omit_background: bool,
  opt path: std::path::PathBuf,
  num quality: i64,
  opt scale: crate::options::ScreenshotScale,
  opt style: String,
  ms timeout: u64,
  opt auto_mask_secrets: bool,
});

action_options!(crate::options::ContextCloseOptions {
  opt reason: String,
});

action_options!(crate::page::MouseMoveOptions {
  num steps: u32,
});

action_options!(crate::options::PageCloseOptions {
  opt run_before_unload: bool,
  opt reason: String,
});

action_options!(crate::options::BrowserCloseOptions {
  opt reason: String,
});

action_options!(crate::page::KeyboardPressOptions {
  ms delay: u64,
});

action_options!(crate::page::KeyboardTypeOptions {
  ms delay: u64,
  opt named_keys: bool,
});

action_options!(crate::page::MouseClickOptions {
  opt button: crate::options::MouseButton,
  num click_count: u32,
  ms delay: u64,
});

action_options!(crate::page::MouseDownOptions {
  opt button: crate::options::MouseButton,
  num click_count: u32,
});

action_options!(crate::page::MouseUpOptions {
  opt button: crate::options::MouseButton,
  num click_count: u32,
});

action_options!(crate::options::EmulateMediaOptions {
  raw media: crate::options::MediaOverride,
  raw color_scheme: crate::options::MediaOverride,
  raw reduced_motion: crate::options::MediaOverride,
  raw forced_colors: crate::options::MediaOverride,
  raw contrast: crate::options::MediaOverride,
});

action_options!(crate::har::RouteFromHarOptions {
  opt url: crate::url_matcher::UrlMatcher,
  raw not_found: crate::har::HarNotFound,
  raw update: bool,
  opt update_content: crate::tracing::HarContentPolicy,
  opt update_mode: crate::tracing::HarMode,
});

action_options!(crate::options::StorageStateOptions {
  opt path: std::path::PathBuf,
  opt indexed_db: bool,
  opt opfs: bool,
  opt credentials: bool,
});

action_options!(crate::options::BrowserContextOptions {
  opt accept_downloads: bool,
  opt test_id_attribute: String,
  opt base_url: String,
  opt bypass_csp: bool,
  strs ca_certs: String,
  names client_certificates: crate::options::ClientCertificate,
  raw color_scheme: crate::options::MediaOverride,
  raw contrast: crate::options::MediaOverride,
  opt device_scale_factor: f64,
  pairs extra_http_headers: String,
  raw forced_colors: crate::options::MediaOverride,
  opt geolocation: crate::options::Geolocation,
  opt has_touch: bool,
  opt http_credentials: Vec<crate::options::HttpCredentials>,
  opt ignore_https_errors: bool,
  named mobile is_mobile: bool,
  opt java_script_enabled: bool,
  opt locale: String,
  opt offline: bool,
  opt network_conditions: crate::options::NetworkConditions,
  opt cpu_throttling_rate: f64,
  names permissions: String,
  opt proxy: crate::options::ProxyConfig,
  opt record_har: crate::options::RecordHarOptions,
  opt record_video: crate::options::RecordVideoOptions,
  raw reduced_motion: crate::options::MediaOverride,
  opt screen: crate::options::ViewportSize,
  opt service_workers: crate::options::ServiceWorkerPolicy,
  opt storage_state: crate::options::StorageStateInput,
  opt strict_selectors: bool,
  opt locate_only_visible: bool,
  opt timezone_id: String,
  opt user_agent: String,
  raw viewport: crate::options::ViewportOption,
  opt web_bot_auth: Box<crate::web_bot_auth::WebBotAuthConfig>,
  opt navigation_policy: crate::navigation_policy::NavigationPolicy,
  opt scoped_secrets: std::sync::Arc<crate::secret_fill::ScopedSecretStore>,
  opt auto_mask_secrets: bool,
  opt action_gate: std::sync::Arc<dyn crate::action_gate::ActionGate>,
  opt heal_hook: std::sync::Arc<dyn crate::heal::HealHook>,
});

/// Playwright's `APIRequestContext` per-request options as setters.
impl<T> Action<'_, crate::http_client::RequestOptions, T> {
  /// Playwright's `method` option.
  pub fn method(mut self, method: impl Into<String>) -> Self {
    self.opts.method = Some(method.into());
    self
  }

  /// Add one header (Playwright's `headers` option, one entry at a time).
  pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
    self
      .opts
      .headers
      .get_or_insert_with(Vec::new)
      .push((name.into(), value.into()));
    self
  }

  /// Playwright's `headers` option: replaces any headers set so far.
  pub fn headers<K: Into<String>, V: Into<String>>(mut self, headers: impl IntoIterator<Item = (K, V)>) -> Self {
    self.opts.headers = Some(headers.into_iter().map(|(k, v)| (k.into(), v.into())).collect());
    self
  }

  /// Playwright's `data` option as a string or bytes, sent verbatim.
  pub fn data(mut self, body: impl Into<Vec<u8>>) -> Self {
    self.opts.data = Some(body.into());
    self
  }

  /// Playwright's `data` option as a serializable value: sent as JSON
  /// with `content-type: application/json`.
  pub fn json(mut self, body: impl Into<serde_json::Value>) -> Self {
    self.opts.json_data = Some(body.into());
    self
  }

  /// Serialize any [`serde::Serialize`] value as the JSON request body
  /// (`content-type: application/json`).
  ///
  /// # Errors
  ///
  /// Returns [`crate::error::FerriError`] if `body` fails to serialize to JSON.
  pub fn json_body<B: serde::Serialize>(mut self, body: &B) -> Result<Self> {
    self.opts.json_data = Some(serde_json::to_value(body)?);
    Ok(self)
  }

  /// Playwright's `form` option: an `application/x-www-form-urlencoded`
  /// body.
  pub fn form<K: Into<String>, V: Into<String>>(mut self, fields: impl IntoIterator<Item = (K, V)>) -> Self {
    self.opts.form = Some(fields.into_iter().map(|(k, v)| (k.into(), v.into())).collect());
    self
  }

  /// Playwright's `multipart` option: a `multipart/form-data` body.
  pub fn multipart(mut self, fields: impl IntoIterator<Item = crate::http_client::MultipartField>) -> Self {
    self.opts.multipart = Some(fields.into_iter().collect());
    self
  }

  /// Add one query parameter.
  pub fn param(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
    self
      .opts
      .params
      .get_or_insert_with(Vec::new)
      .push((name.into(), value.into()));
    self
  }

  /// Playwright's `params` option: replaces any parameters set so far.
  pub fn params<K: Into<String>, V: Into<String>>(mut self, params: impl IntoIterator<Item = (K, V)>) -> Self {
    self.opts.params = Some(params.into_iter().map(|(k, v)| (k.into(), v.into())).collect());
    self
  }

  /// Playwright's `timeout` option (milliseconds or `Duration`).
  pub fn timeout(mut self, timeout: impl Into<crate::options::TimeoutMs>) -> Self {
    self.opts.timeout = Some(std::time::Duration::from_millis(timeout.into().0));
    self
  }

  /// Playwright's `failOnStatusCode` option.
  pub fn fail_on_status_code(mut self, fail: bool) -> Self {
    self.opts.fail_on_status_code = Some(fail);
    self
  }

  /// Playwright's `maxRedirects` option.
  pub fn max_redirects(mut self, max: u32) -> Self {
    self.opts.max_redirects = Some(max);
    self
  }

  /// Playwright's `maxRetries` option.
  pub fn max_retries(mut self, max: u32) -> Self {
    self.opts.max_retries = Some(max);
    self
  }

  /// Playwright's `ignoreHTTPSErrors` option.
  pub fn ignore_https_errors(mut self, ignore: bool) -> Self {
    self.opts.ignore_https_errors = Some(ignore);
    self
  }
}

#[cfg(test)]
mod tests {
  use super::Action;
  use crate::http_client::RequestOptions;
  use crate::options::{BrowserContextOptions, ClientCertificate, LaunchOptions};

  #[tokio::test]
  async fn request_action_json_body_serializes_typed_struct() {
    #[derive(serde::Serialize)]
    struct CreateUser<'a> {
      name: &'a str,
      active: bool,
    }

    let action: Action<'_, RequestOptions, Option<serde_json::Value>> =
      Action::new(|opts: RequestOptions| Box::pin(async move { Ok(opts.json_data) }));
    let payload = CreateUser {
      name: "ada",
      active: true,
    };
    let captured = action.json_body(&payload).unwrap().timeout(1_500).await.unwrap();
    assert_eq!(captured, Some(serde_json::json!({ "name": "ada", "active": true })));
  }

  fn bag<O: Default + Send + 'static>() -> Action<'static, O, O> {
    Action::new(|options| Box::pin(async { Ok(options) }))
  }

  #[tokio::test]
  async fn options_only_a_browser_reads_reach_the_bag() {
    let launch = bag::<LaunchOptions>()
      .handle_sigint(false)
      .handle_sigterm(false)
      .handle_sighup(true);
    let launch = launch.await.unwrap();
    assert_eq!(
      (launch.handle_sigint, launch.handle_sigterm, launch.handle_sighup),
      (Some(false), Some(false), Some(true))
    );

    let context = bag::<BrowserContextOptions>()
      .ca_certs(["root.pem"])
      .client_certificates([ClientCertificate::default()])
      .web_bot_auth(crate::web_bot_auth::WebBotAuthConfig::default());
    let context = context.await.unwrap();
    assert_eq!(context.ca_certs, ["root.pem"]);
    assert_eq!(
      context.client_certificates.map(|certificates| certificates.len()),
      Some(1)
    );
    assert!(context.web_bot_auth.is_some());

    let tracing = bag::<crate::trace::TracingStartOptions>()
      .attachments(true)
      .streaming(crate::trace::TraceStreaming::Live);
    let tracing = tracing.await.unwrap();
    assert!(tracing.attachments && matches!(tracing.streaming, crate::trace::TraceStreaming::Live));
  }
}
