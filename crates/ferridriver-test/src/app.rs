//! Framework-agnostic in-process server and harness builder for Rust E2E tests.
//!
//! [`AppServer`] binds an ephemeral loopback port (`127.0.0.1:0`) and spawns
//! any Rust web framework (Axum, Actix-web, Hyper, Warp, Rocket, Poem, etc.)
//! with a graceful [`ShutdownSignal`]. [`Harness`] wires a base URL and
//! programmatic [`FixtureScope::Global`](crate::fixture::FixtureScope::Global)
//! fixtures into `ferridriver_test::main!(|harness| async move { ... })`.

use std::any::Any;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use rustc_hash::FxHashMap;

use crate::config::{CliOverrides, ListFormat, TestConfig};
use crate::exit;
use crate::model::{TestFailure, TestHooks};
use crate::runner::TestRunner;

/// Starts one of the harness's app servers.
pub(crate) type StartServer = Box<dyn FnOnce() -> BoxFuture<'static, std::result::Result<AppServer, String>> + Send>;

type SharedShutdown = Shared<BoxFuture<'static, ()>>;

/// Cloneable, awaitable graceful shutdown signal handed to [`AppServer`]
/// server tasks.
///
/// Implements [`Future<Output = ()>`] directly so it plugs straight into
/// framework graceful-shutdown hooks (such as
/// `axum::serve(listener, app).with_graceful_shutdown(shutdown)`).
#[derive(Clone)]
pub struct ShutdownSignal {
  triggered: Arc<AtomicBool>,
  fut: SharedShutdown,
}

impl ShutdownSignal {
  /// Returns `true` once shutdown has been triggered.
  #[must_use]
  pub fn is_triggered(&self) -> bool {
    self.triggered.load(Ordering::Acquire)
  }
}

impl Future for ShutdownSignal {
  type Output = ();

  fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
    Pin::new(&mut self.fut).poll(cx)
  }
}

struct ShutdownTrigger {
  triggered: Arc<AtomicBool>,
  tx: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl ShutdownTrigger {
  fn pair() -> (Self, ShutdownSignal) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let triggered = Arc::new(AtomicBool::new(false));
    let fut = async move {
      let _ = rx.await;
    }
    .boxed()
    .shared();
    (
      Self {
        triggered: Arc::clone(&triggered),
        tx: std::sync::Mutex::new(Some(tx)),
      },
      ShutdownSignal { triggered, fut },
    )
  }

  fn fire(&self) {
    self.triggered.store(true, Ordering::Release);
    let tx = self.tx.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    if let Some(tx) = tx {
      let _ = tx.send(());
    }
  }
}

enum ShutdownAction {
  Task(tokio::task::JoinHandle<()>),
  Custom(Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send + 'static>),
}

/// An in-process HTTP server bound to an ephemeral loopback port for E2E tests.
///
/// Triggers graceful shutdown automatically on [`Drop`], or awaits clean
/// completion via [`AppServer::shutdown`].
pub struct AppServer {
  addr: SocketAddr,
  base_url: String,
  trigger: Option<ShutdownTrigger>,
  action: tokio::sync::Mutex<Option<ShutdownAction>>,
  /// Why the server stopped, once it has without being asked to.
  failure: tokio::sync::watch::Receiver<Option<String>>,
}

impl AppServer {
  /// Bind a `tokio::net::TcpListener` on `127.0.0.1:0` and spawn `serve` on the
  /// active Tokio runtime, passing `(listener, shutdown_signal)`.
  ///
  /// Works out of the box with Axum, Hyper, Tonic, Warp, Poem, and any other
  /// Tokio-listener server.
  ///
  /// # Errors
  ///
  /// Returns a [`TestFailure`] if binding the loopback listener fails.
  pub async fn spawn_tcp<F, Fut, E>(serve: F) -> crate::Result<Self>
  where
    F: FnOnce(tokio::net::TcpListener, ShutdownSignal) -> Fut + Send + 'static,
    Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
  {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
      .await
      .map_err(|err| TestFailure::msg(format!("AppServer::spawn_tcp failed to bind 127.0.0.1:0: {err}")))?;
    let addr = listener
      .local_addr()
      .map_err(|err| TestFailure::msg(format!("AppServer::spawn_tcp failed to read local_addr: {err}")))?;
    Ok(Self::spawn(addr, |shutdown| serve(listener, shutdown)).await)
  }

  /// Bind a `std::net::TcpListener` on `127.0.0.1:0` and spawn `serve` on the
  /// active Tokio runtime, passing `(listener, shutdown_signal)`.
  ///
  /// Useful for frameworks such as Actix-web that accept a
  /// [`std::net::TcpListener`].
  ///
  /// # Errors
  ///
  /// Returns a [`TestFailure`] if binding the loopback listener fails.
  pub async fn spawn_std_tcp<F, Fut, E>(serve: F) -> crate::Result<Self>
  where
    F: FnOnce(std::net::TcpListener, ShutdownSignal) -> Fut + Send + 'static,
    Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
  {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
      .map_err(|err| TestFailure::msg(format!("AppServer::spawn_std_tcp failed to bind 127.0.0.1:0: {err}")))?;
    let addr = listener
      .local_addr()
      .map_err(|err| TestFailure::msg(format!("AppServer::spawn_std_tcp failed to read local_addr: {err}")))?;
    Ok(Self::spawn(addr, |shutdown| serve(listener, shutdown)).await)
  }

  async fn spawn<Fut, E>(addr: SocketAddr, serve: impl FnOnce(ShutdownSignal) -> Fut + Send + 'static) -> Self
  where
    Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
  {
    let base_url = format!("http://{addr}");
    let (trigger, signal) = ShutdownTrigger::pair();
    let (report, failure) = tokio::sync::watch::channel(None);
    let url = base_url.clone();
    let handle = tokio::spawn(async move {
      let stopping = signal.clone();
      let served = std::panic::AssertUnwindSafe(async move { serve(signal).await })
        .catch_unwind()
        .await;
      let why = match served {
        Ok(Ok(())) => "it returned".to_string(),
        Ok(Err(err)) => err.to_string(),
        Err(payload) => format!("it panicked: {}", crate::worker::panic_message(payload.as_ref())),
      };
      if stopping.is_triggered() {
        tracing::debug!(target: "ferridriver::app", "AppServer at {url} stopped: {why}");
      } else {
        report.send_replace(Some(format!(
          "the app server at {url} stopped before the run did: {why}"
        )));
      }
    });
    tokio::task::yield_now().await;
    Self {
      addr,
      base_url,
      trigger: Some(trigger),
      action: tokio::sync::Mutex::new(Some(ShutdownAction::Task(handle))),
      failure,
    }
  }

  /// Why the server stopped, when it did so before [`Self::shutdown`]: its
  /// error, a panic, or a plain return. Always `None` for
  /// [`Self::from_addr`], whose server is not watched.
  #[must_use]
  pub fn failure(&self) -> Option<String> {
    self.failure.borrow().clone()
  }

  /// Resolves with [`Self::failure`] when it happens, or with `None` once
  /// it no longer can.
  pub(crate) fn died(&self) -> impl Future<Output = Option<String>> + Send + 'static {
    let mut failure = self.failure.clone();
    async move { failure.wait_for(Option::is_some).await.ok().and_then(|why| why.clone()) }
  }

  /// Wrap an already-running server at `addr` with a custom async shutdown
  /// callback.
  #[must_use]
  pub fn from_addr(addr: SocketAddr, shutdown: impl FnOnce() -> BoxFuture<'static, ()> + Send + 'static) -> Self {
    Self {
      addr,
      base_url: format!("http://{addr}"),
      trigger: None,
      action: tokio::sync::Mutex::new(Some(ShutdownAction::Custom(Box::new(shutdown)))),
      failure: tokio::sync::watch::channel(None).1,
    }
  }

  /// Base URL of this server (e.g. `"http://127.0.0.1:54321"`).
  #[must_use]
  pub fn base_url(&self) -> &str {
    &self.base_url
  }

  /// Socket address this server is bound to.
  #[must_use]
  pub fn addr(&self) -> SocketAddr {
    self.addr
  }

  /// Resolve `path` against this server's base URL.
  #[must_use]
  pub fn url(&self, path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
      path.to_string()
    } else if path.is_empty() {
      self.base_url.clone()
    } else if path.starts_with('/') {
      format!("{}{path}", self.base_url)
    } else {
      format!("{}/{path}", self.base_url)
    }
  }

  /// Build an [`ferridriver::http_client::HttpClient`] pre-configured with
  /// this server's base URL.
  #[must_use]
  pub fn request(&self) -> ferridriver::http_client::HttpClient {
    ferridriver::http_client::HttpClient::new(ferridriver::http_client::HttpClientOptions {
      base_url: Some(self.base_url.clone()),
      ..Default::default()
    })
  }

  /// Publish this server's base URL as the process-wide default run `baseURL`
  /// so tests and fixtures that resolve relative URLs pick it up automatically.
  pub fn publish_as_base_url(&self) {
    crate::config::publish_run_base_url(&self.base_url);
  }

  /// Trigger graceful shutdown and wait for the server to stop (idempotent).
  pub async fn shutdown(&self) {
    if let Some(trigger) = &self.trigger {
      trigger.fire();
    }
    let action = self.action.lock().await.take();
    match action {
      Some(ShutdownAction::Task(mut handle)) => {
        if tokio::time::timeout(Duration::from_secs(5), &mut handle).await.is_err() {
          handle.abort();
          let _ = handle.await;
        }
      },
      Some(ShutdownAction::Custom(shutdown_fn)) => {
        let _ = tokio::time::timeout(Duration::from_secs(5), shutdown_fn()).await;
      },
      None => {},
    }
  }
}

impl Drop for AppServer {
  fn drop(&mut self) {
    if let Some(trigger) = &self.trigger {
      trigger.fire();
    }
  }
}

/// Programmatic test harness builder for Rust E2E binaries.
///
/// Allows serving an [`AppServer`], setting a default `base_url`, and seeding
/// [`FixtureScope::Global`](crate::fixture::FixtureScope::Global) fixtures
/// before discovering and running all `#[ferritest]` tests in the binary:
///
/// ```ignore
/// ferridriver_test::main!(|harness| {
///     harness
///         .serve(|| AppServer::spawn_tcp(|listener, shutdown| async move {
///             axum::serve(listener, my_router())
///                 .with_graceful_shutdown(shutdown)
///                 .await
///         }))
///         .fixture("api_token", "secret-token".to_string())
///         .run()
/// });
/// ```
pub struct Harness {
  base_url: Option<String>,
  seeded_fixtures: FxHashMap<String, Arc<dyn Any + Send + Sync>>,
  servers: Vec<StartServer>,
  suite: Suite,
}

/// Plans and runs the tests a harness binary holds; answers the exit status.
type Suite = Box<dyn FnOnce(Box<HarnessRun>) -> BoxFuture<'static, i32> + Send>;

/// What a harness binary's command line and config resolved to.
pub struct HarnessRun {
  pub config: TestConfig,
  pub overrides: CliOverrides,
  pub list_format: ListFormat,
  /// `--ignored`.
  pub ignored_only: bool,
  /// `--include-ignored`.
  pub include_ignored: bool,
  seeded_fixtures: FxHashMap<String, Arc<dyn Any + Send + Sync>>,
  servers: Vec<StartServer>,
}

impl HarnessRun {
  /// A run of everything `config` and `overrides` select.
  #[must_use]
  pub fn new(config: TestConfig, overrides: CliOverrides) -> Self {
    Self {
      list_format: if overrides.list_json {
        ListFormat::Json
      } else {
        ListFormat::Default
      },
      config,
      overrides,
      ignored_only: false,
      include_ignored: false,
      seeded_fixtures: FxHashMap::default(),
      servers: Vec::new(),
    }
  }

  /// Run without the harness's app servers, for a run that opens no page.
  pub fn drop_servers(&mut self) {
    self.servers.clear();
  }

  /// The runner for this run, with the suite's own global `hooks`.
  #[must_use]
  pub fn into_runner(self, hooks: TestHooks) -> TestRunner {
    let mut runner =
      TestRunner::with_hooks(self.config, hooks, self.overrides).with_global_fixtures(self.seeded_fixtures);
    runner.set_app_servers(self.servers);
    runner.set_list_format(self.list_format);
    runner.set_ignored_filter(self.ignored_only, self.include_ignored);
    runner
  }
}

impl Default for Harness {
  fn default() -> Self {
    Self::for_suite(|run| Box::pin(run_registered_tests(run)))
  }
}

/// Run every `#[ferritest]` in this binary.
async fn run_registered_tests(run: Box<HarnessRun>) -> i32 {
  // Spawned by `ferridriver test --ui`: stream the plan + reporter
  // events back to the CLI's UI server over its unix socket.
  if let Some(sock_path) = std::env::var_os(crate::ui_wire::UI_SOCK_ENV).filter(|v| !v.is_empty()) {
    return Box::pin(crate::ui_wire::run_harness_ui(sock_path.into(), run)).await;
  }
  let plan = crate::discovery::collect_rust_tests(&run.config);
  let mut runner = run.into_runner(TestHooks::default());
  Box::pin(runner.run_with_signals(plan)).await
}

impl Harness {
  /// Create a new harness builder with no overrides.
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  /// A harness for tests other than the binary's `#[ferritest]` functions,
  /// as `bdd_main!` has for feature files.
  #[must_use]
  pub fn for_suite(suite: impl FnOnce(Box<HarnessRun>) -> BoxFuture<'static, i32> + Send + 'static) -> Self {
    Self {
      base_url: None,
      seeded_fixtures: FxHashMap::default(),
      servers: Vec::new(),
      suite: Box::new(suite),
    }
  }

  /// Serve an app for the run: `start` is called once there are tests to
  /// run, never for `--list`, and its server is shut down after the last
  /// one. The first server's URL becomes the run's base URL, unless
  /// [`Self::base_url`] or `--base-url` names another.
  ///
  /// A server that fails to start fails the run before any test. One that
  /// stops while tests run is reported as an error of the run, with the
  /// error it stopped on.
  #[must_use]
  pub fn serve<F, Fut, E>(mut self, start: F) -> Self
  where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = std::result::Result<AppServer, E>> + Send + 'static,
    E: std::fmt::Display,
  {
    self.servers.push(Box::new(|| {
      Box::pin(async move { start().await.map_err(|err| err.to_string()) })
    }));
    self
  }

  /// Set the default `base_url` for all tests in this run (CLI `--base-url`
  /// still wins if explicitly provided).
  #[must_use]
  pub fn base_url(mut self, url: impl Into<String>) -> Self {
    self.base_url = Some(url.into());
    self
  }

  /// Seed a pre-constructed value into the run's shared `Global` fixture pool
  /// so any `#[ferritest]` or `#[fixture]` can inject it by `name`.
  #[must_use]
  pub fn fixture<T: Send + Sync + 'static>(self, name: impl Into<String>, value: T) -> Self {
    self.fixture_arc(name, Arc::new(value))
  }

  /// Seed an already-`Arc`-wrapped value into the run's shared `Global`
  /// fixture pool.
  #[must_use]
  pub fn fixture_arc<T: Send + Sync + 'static>(mut self, name: impl Into<String>, value: Arc<T>) -> Self {
    self.seeded_fixtures.insert(name.into(), crate::fixture::erase(value));
    self
  }

  /// Parse CLI arguments, resolve configuration, discover this binary's
  /// tests, and execute them.
  pub async fn run(self) -> std::process::ExitCode {
    crate::logging::init_from_env();

    let parsed = match crate::config::parse_cli_args() {
      Ok(parsed) => parsed,
      Err(err) => {
        eprintln!("Error: {err}");
        return to_exit_code(exit::USAGE);
      },
    };

    if parsed.show_help {
      use std::io::Write as _;
      let mut out = std::io::stdout().lock();
      let _ = writeln!(out, "{}", crate::config::harness_usage_text());
      let _ = out.flush();
      return std::process::ExitCode::SUCCESS;
    }

    let mut overrides = parsed.overrides;
    let debug_mode = match crate::config::parse_debug_mode() {
      Ok(mode) => mode,
      Err(e) => {
        eprintln!("--debug: {e}");
        return to_exit_code(exit::USAGE);
      },
    };
    if let Some(mode) = debug_mode
      && let Err(message) = crate::install_harness_debug(mode, &mut overrides)
    {
      eprintln!("{message}");
      return to_exit_code(exit::USAGE);
    }

    let mut config = match crate::config::resolve_config(&overrides) {
      Ok(config) => config,
      Err(e) => {
        eprintln!("config error: {e}");
        return to_exit_code(exit::USAGE);
      },
    };

    if overrides.base_url.is_none() {
      if let Some(url) = self.base_url {
        crate::config::publish_run_base_url(&url);
        config.base_url = Some(url);
      } else if !self.servers.is_empty() {
        // The served URL is known, and published, once the server is up.
        config.base_url = None;
      }
    }

    let run = Box::new(HarnessRun {
      config,
      overrides,
      list_format: parsed.list_format,
      ignored_only: parsed.ignored_only,
      include_ignored: parsed.include_ignored,
      seeded_fixtures: self.seeded_fixtures,
      servers: self.servers,
    });
    to_exit_code((self.suite)(run).await)
  }
}

/// Why a harness binary built with the default test harness fails.
pub struct DefaultHarness {
  message: String,
}

impl DefaultHarness {
  /// `entry` is the macro, used in the target `crate_name` whose root is
  /// `file`.
  #[must_use]
  pub fn new(entry: &str, file: &str, crate_name: &str) -> Self {
    // The crate name has `_` for every `-` of the target's name, which the
    // file or its directory still has.
    let name = std::path::Path::new(file)
      .with_extension("")
      .iter()
      .rev()
      .filter_map(std::ffi::OsStr::to_str)
      .find(|part| part.replace('-', "_") == crate_name)
      .unwrap_or(crate_name)
      .to_string();
    Self {
      message: format!(
        "none of this binary's tests ran: `{entry}` brings its own test harness, \
         and the default one is still on. Turn it off in Cargo.toml:\n\n\
         [[test]]\nname = \"{name}\"\nharness = false\n"
      ),
    }
  }
}

impl DefaultHarness {
  /// For a `#[ferritest]` in the target `crate_name` whose file has no
  /// harness of its own.
  ///
  /// # Errors
  ///
  /// Unless the file said that it means to be without one.
  pub fn without_main(test: &str, file: &str, crate_name: &str) -> Result<(), Self> {
    if inventory::iter::<WithoutHarness>.into_iter().next().is_some() {
      return Ok(());
    }
    let root = crate_name.split("::").next().unwrap_or(crate_name);
    Err(Self {
      message: format!(
        "`{test}` did not run: a #[ferritest] runs in the harness of `ferridriver_test::main!();`, which belongs at \
         the end of the test target's root file. {}",
        Self::new("ferridriver_test::main!", file, root).message
      ),
    })
  }
}

/// What a file says that looks at its `#[ferritest]` functions rather than
/// running them.
#[doc(hidden)]
pub struct WithoutHarness;

inventory::collect!(WithoutHarness);

/// The message as it is: the default harness prints a test's error with
/// `Debug`.
impl std::fmt::Debug for DefaultHarness {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.message)
  }
}

fn to_exit_code(code: i32) -> std::process::ExitCode {
  u8::try_from(code).map_or(std::process::ExitCode::FAILURE, std::process::ExitCode::from)
}

#[cfg(test)]
mod tests {
  use super::*;
  use axum::{Router, routing};

  #[test]
  fn a_binary_on_the_default_harness_is_told_the_cargo_toml_fix() {
    let shown = |file, krate| format!("{:?}", DefaultHarness::new("ferridriver_test::main!", file, krate));
    let text = shown("tests/web-e2e.rs", "web_e2e");
    assert!(text.contains("`ferridriver_test::main!`"), "{text}");
    assert!(text.contains("[[test]]\nname = \"web-e2e\"\nharness = false"), "{text}");
    assert!(shown("tests/web-e2e/main.rs", "web_e2e").contains("name = \"web-e2e\""));
    assert!(shown("elsewhere/suite.rs", "web_e2e").contains("name = \"web_e2e\""));
  }

  #[tokio::test]
  async fn spawn_tcp_serves_requests_and_shuts_down_gracefully() {
    let app = Router::new().route("/ping", routing::get(|| async { "pong" }));
    let server = AppServer::spawn_tcp(|listener, shutdown| async move {
      axum::serve(listener, app).with_graceful_shutdown(shutdown).await
    })
    .await
    .expect("spawn_tcp");

    assert!(server.base_url().starts_with("http://127.0.0.1:"));
    assert_eq!(server.url("/ping"), format!("{}/ping", server.base_url()));
    assert_eq!(server.url("ping"), format!("{}/ping", server.base_url()));

    let resp = server.request().get("/ping").await.expect("GET /ping");
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().expect("body"), "pong");

    server.shutdown().await;
    // Idempotent second shutdown.
    server.shutdown().await;
  }

  #[tokio::test]
  async fn spawn_std_tcp_binds_ephemeral_port_and_triggers_shutdown() {
    let seen = Arc::new(AtomicBool::new(false));
    let seen_task = Arc::clone(&seen);
    let server = AppServer::spawn_std_tcp(move |listener, shutdown| async move {
      let _local = listener.local_addr().expect("local_addr");
      shutdown.await;
      seen_task.store(true, Ordering::SeqCst);
      Ok::<(), std::io::Error>(())
    })
    .await
    .expect("spawn_std_tcp");

    assert_ne!(server.addr().port(), 0);
    server.shutdown().await;
    assert!(seen.load(Ordering::SeqCst));
  }

  #[tokio::test]
  async fn from_addr_invokes_custom_shutdown() {
    let stopped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stopped);
    let addr: SocketAddr = "127.0.0.1:45678".parse().expect("addr");
    let server = AppServer::from_addr(addr, move || {
      async move {
        flag.store(true, Ordering::SeqCst);
      }
      .boxed()
    });
    assert_eq!(server.base_url(), "http://127.0.0.1:45678");
    server.shutdown().await;
    assert!(stopped.load(Ordering::SeqCst));
  }

  #[tokio::test]
  async fn harness_seeds_global_fixtures_into_runner() {
    let harness = Harness::new()
      .base_url("http://127.0.0.1:9999")
      .fixture("greeting", "hello".to_string())
      .fixture_arc("count", Arc::new(42_u32));

    assert_eq!(harness.base_url.as_deref(), Some("http://127.0.0.1:9999"));
    assert!(harness.seeded_fixtures.contains_key("greeting"));
    assert!(harness.seeded_fixtures.contains_key("count"));
  }

  #[test]
  fn a_test_file_without_main_says_so() {
    let refused = DefaultHarness::without_main("adds", "tests/shop-cart.rs", "shop_cart::cart").unwrap_err();
    let message = format!("{refused:?}");
    for part in [
      "`adds` did not run",
      "ferridriver_test::main!();",
      "name = \"shop-cart\"\nharness = false",
    ] {
      assert!(message.contains(part), "{message}");
    }
  }
}
