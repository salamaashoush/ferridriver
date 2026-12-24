//! The runner-side HTTP client — the Playwright `request` adapter over
//! the `ferrijs_fetch` engine, separate from the browser/page network.
//! Backs both the `fetch` global and the Playwright-style `request`
//! binding, which lower into the same [`fetch::Request`] and go through
//! the same [`fetch::send`] path.
//!
//! [`HttpClient`] provides `get`, `post`, `put`, `delete`, `patch`,
//! `head`, and generic `fetch` (buffered), plus [`HttpClient::send_whatwg`]
//! for streaming WHATWG `fetch` backends.
//! Each buffered call returns an [`HttpResponse`] with `status()`,
//! `text()`, `json()`, `headers()`, `ok()`, and `body()`.
//!
//! ```no_run
//! # use ferridriver::prelude::*;
//! # use ferridriver::http_client::HttpClientOptions;
//! # #[derive(serde::Deserialize)] struct User { name: String }
//! # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
//! let api = HttpClient::new(HttpClientOptions {
//!     base_url: Some("https://api.example.com".into()),
//!     ..Default::default()
//! });
//! let response = api.get("/users").param("page", "2").await?;
//! assert!(response.ok());
//! let users: Vec<User> = response.json()?;
//! # Ok(())
//! # }
//! ```

use std::sync::Arc;
use std::time::Duration;

use ferrijs_fetch as fetch;

use crate::options::{ClientCertificate, HttpCredentials, HttpCredentialsSend, ProxyConfig};

pub use ferrijs_fetch::{
  BridgeFuture, ContextDefaults, Credentials, FetchError, MultipartField, MultipartValue, NetGuard, NetPolicy,
  RedirectMode, RemoteAddr, ResponseType, multipart_boundary, multipart_boundary_of, parse_multipart,
  serialize_multipart,
};

/// Browser-context bridge for a context-bound [`HttpClient`]. Kept in
/// `ferridriver` so cookie reads/writes carry full [`crate::backend::CookieData`]
/// including CHIPS `partition_key`.
pub trait ContextBridge: Send + Sync {
  fn defaults(&self) -> BridgeFuture<'_, ContextDefaults>;
  fn cookies(&self) -> BridgeFuture<'_, Vec<crate::backend::CookieData>>;
  fn add_cookies(&self, cookies: Vec<crate::backend::CookieData>) -> BridgeFuture<'_, ()>;
}

#[path = "tracing.rs"]
mod client_tracing;
pub mod cookie;
mod response;
#[cfg(test)]
mod tests;
mod tls_client;

pub(crate) use client_tracing::HttpClientTracing;
pub use response::HttpResponse;

/// Options for creating an `HttpClient`.
#[derive(Debug, Clone, Default)]
pub struct HttpClientOptions {
  /// Base URL prepended to relative paths (e.g., `"https://api.example.com"`).
  pub base_url: Option<String>,
  /// Default headers sent with every request.
  pub extra_http_headers: Vec<(String, String)>,
  /// Default timeout per request.
  pub timeout: Option<Duration>,
  /// Ignore HTTPS certificate errors.
  pub ignore_https_errors: bool,
  /// Playwright `httpCredentials`: what answers a Basic challenge, the
  /// first entry bound to no origin or to the request's.
  pub http_credentials: Vec<HttpCredentials>,
  /// `userAgent` every request sends unless it names its own.
  pub user_agent: Option<String>,
  /// Fail a request answered 4xx or 5xx unless the request says otherwise.
  pub fail_on_status_code: Option<bool>,
  /// Redirects a request follows unless it says otherwise.
  pub max_redirects: Option<u32>,
  /// Playwright `proxy`: an HTTP(S) or SOCKS proxy every request goes
  /// through, credentials included.
  pub proxy: Option<ProxyConfig>,
  /// Playwright `clientCertificates`: per-origin mTLS client certificates.
  pub client_certificates: Vec<ClientCertificate>,
  /// Custom root CA certificates (inline PEM strings or paths to PEM files)
  /// trusted in addition to the platform trust store.
  pub ca_certs: Vec<String>,
  /// Optional RFC 9421 Web Bot Auth signer configuration. When set, outbound
  /// requests whose origin matches [`crate::web_bot_auth::WebBotAuthConfig::origins`]
  /// automatically carry `Signature-Agent`, `Signature-Input`, and `Signature`
  /// headers. Requests to non-allowlisted origins never receive signatures.
  pub web_bot_auth: Option<crate::web_bot_auth::WebBotAuthConfig>,
}

/// Live TLS settings (`client_certificates`, `ca_certs`) resolved from a
/// browser context for a context-bound [`HttpClient`].
pub type LiveTls =
  Arc<dyn Fn() -> futures::future::BoxFuture<'static, (Vec<ClientCertificate>, Vec<String>)> + Send + Sync>;

/// The credentials a context-bound client answers challenges with, read
/// when one is needed so `setHTTPCredentials` after the client was made
/// still counts.
pub type LiveHttpCredentials = Arc<dyn Fn() -> futures::future::BoxFuture<'static, Vec<HttpCredentials>> + Send + Sync>;

/// The proxy a context-bound client sends through: the context's own, or
/// the browser's launch proxy. Read once, on the first request, since a
/// context's proxy is fixed when the context is made.
pub type LiveProxy = Arc<dyn Fn() -> futures::future::BoxFuture<'static, Option<ProxyConfig>> + Send + Sync>;

/// Live [`crate::navigation_policy::NavigationPolicy`] resolved from a browser
/// context for a context-bound [`HttpClient`] (`context.request`, `page.request`,
/// and `route.fetch`).
pub type LiveNavigationPolicy = Arc<
  dyn Fn() -> futures::future::BoxFuture<'static, Option<crate::navigation_policy::NavigationPolicy>> + Send + Sync,
>;

/// Type-erases `fetch::ClientPool` so proving `HttpClient: Send + Sync` stops
/// here instead of walking ~80 layers of `reqwest`/`tower`/`hyper`/`rustls`
/// types across every downstream future that holds `Page` or `RegisteredRoute`.
trait DynClientPool: Send + Sync {
  fn as_pool(&self) -> &fetch::ClientPool;
}

impl DynClientPool for fetch::ClientPool {
  fn as_pool(&self) -> &fetch::ClientPool {
    self
  }
}

#[derive(Clone)]
struct ErasedClientPool(Arc<dyn DynClientPool>);

impl ErasedClientPool {
  fn new(pool: fetch::ClientPool) -> Self {
    Self(Arc::new(pool))
  }

  fn as_pool(&self) -> &fetch::ClientPool {
    self.0.as_pool()
  }
}

/// Type-erases [`crate::context::BrowserContext`] inside [`HttpClient`] so
/// proving `HttpClient: Send + Sync` stops here instead of walking the
/// `BrowserContext -> BrowserState -> Browser -> Emitter<BrowserEvent>` cycle
/// in downstream crates like `ferridriver-mcp`.
trait ContextHandle: Send + Sync {
  fn storage_state(&self) -> futures::future::BoxFuture<'_, crate::error::Result<crate::options::StorageState>>;
  fn cookies(&self) -> futures::future::BoxFuture<'_, crate::error::Result<Vec<crate::backend::CookieData>>>;
  fn add_cookies(
    &self,
    cookies: Vec<crate::backend::CookieData>,
  ) -> futures::future::BoxFuture<'_, crate::error::Result<()>>;
  fn clear_cookies<'a>(
    &'a self,
    options: &'a crate::backend::ClearCookieOptions,
  ) -> futures::future::BoxFuture<'a, crate::error::Result<()>>;
}

impl ContextHandle for crate::context::BrowserContext {
  fn storage_state(&self) -> futures::future::BoxFuture<'_, crate::error::Result<crate::options::StorageState>> {
    Box::pin(self.storage_state_impl(None))
  }

  fn cookies(&self) -> futures::future::BoxFuture<'_, crate::error::Result<Vec<crate::backend::CookieData>>> {
    Box::pin(self.cookies())
  }

  fn add_cookies(
    &self,
    cookies: Vec<crate::backend::CookieData>,
  ) -> futures::future::BoxFuture<'_, crate::error::Result<()>> {
    Box::pin(self.add_cookies(cookies))
  }

  fn clear_cookies<'a>(
    &'a self,
    options: &'a crate::backend::ClearCookieOptions,
  ) -> futures::future::BoxFuture<'a, crate::error::Result<()>> {
    Box::pin(self.clear_cookies_impl(options))
  }
}

#[derive(Clone)]
struct ContextProxy {
  resolve: LiveProxy,
  pool: Arc<tokio::sync::OnceCell<ErasedClientPool>>,
}

pub(crate) fn basic_authorization(credentials: &HttpCredentials) -> String {
  use base64::Engine as _;
  let pair = format!("{}:{}", credentials.username, credentials.password);
  format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair))
}

/// Refuse a proxy that `guard` would not let a request reach. The proxy is a
/// host the client connects to like any other, and a sandboxed caller must
/// not reach through one what its policy keeps it from reaching directly.
///
/// # Errors
///
/// The settings name no proxy, or the policy refuses the proxy's host.
pub fn check_proxy(proxy: &ProxyConfig, guard: &NetGuard) -> crate::error::Result<()> {
  proxy.validate()?;
  let server = proxy.server.trim();
  let written = if server.contains("://") {
    server.to_string()
  } else {
    format!("http://{server}")
  };
  let parsed = reqwest::Url::parse(&written)
    .map_err(|e| crate::error::FerriError::invalid_argument("proxy", format!("{server:?}: {e}")))?;
  let host = parsed.host_str().unwrap_or_default();
  let port = parsed.port().unwrap_or_else(|| match parsed.scheme() {
    "https" => 443,
    "http" => 80,
    _ => 1080,
  });
  let probe = reqwest::Url::parse(&format!("http://{host}:{port}/"))
    .map_err(|e| crate::error::FerriError::invalid_argument("proxy", format!("{server:?}: {e}")))?;
  fetch::check_url(&probe, guard).map_err(|e| crate::error::FerriError::backend(fetch::FetchError::from(e).to_string()))
}

/// Per-request options (overrides context defaults). This is the
/// Playwright `request` option bag; it is lowered into a
/// [`fetch::Request`] before the engine sees it.
#[derive(Debug, Clone, Default)]
pub struct RequestOptions {
  /// Override HTTP method (normally set by the convenience method).
  pub method: Option<String>,
  /// Extra headers for this request.
  pub headers: Option<Vec<(String, String)>>,
  /// Raw binary request body (always sent verbatim without JSON encoding).
  pub data: Option<Vec<u8>>,
  /// String request body (`data: string` from JS / callers). Sent verbatim
  /// unless `Content-Type` has media type `application/json` (case-insensitive,
  /// ignoring parameters) and the string is not already valid JSON, in which
  /// case it is JSON-encoded per Playwright 1.65.
  pub text_data: Option<String>,
  /// JSON request body (serialized automatically, sets Content-Type).
  pub json_data: Option<serde_json::Value>,
  /// URL-encoded form data.
  pub form: Option<Vec<(String, String)>>,
  /// `multipart/form-data` body (files + text fields). Mutually
  /// exclusive with `data`/`json_data`/`form`; serialized to a body +
  /// boundary content-type before send.
  pub multipart: Option<Vec<MultipartField>>,
  /// Query string parameters.
  pub params: Option<Vec<(String, String)>>,
  /// Per-request timeout override.
  pub timeout: Option<Duration>,
  /// Fail with error on 4xx/5xx status codes.
  pub fail_on_status_code: Option<bool>,
  /// WHATWG redirect handling. `Follow` (default) uses `max_redirects`
  /// as the cap; `Manual` returns the 3xx unfollowed; `Error` treats a
  /// redirect as a network error.
  pub redirect: RedirectMode,
  /// Per-request redirect cap for `RedirectMode::Follow`: `Some(0)` does
  /// not follow, `Some(n)` follows up to `n` then errors, `None` uses
  /// the engine default (20).
  pub max_redirects: Option<u32>,
  /// Retry the request on a connection reset up to this many times
  /// (exponential backoff), mirroring Playwright's `maxRetries`. `None`
  /// or `Some(0)` = no retry.
  pub max_retries: Option<u32>,
  /// Per-request override of the client-level `ignore_https_errors`.
  /// `None` = inherit the client (or context) default.
  pub ignore_https_errors: Option<bool>,
  /// WHATWG `credentials` mode. `None` = the default (`SameOrigin` —
  /// send stored cookies); `Some(Omit)` sends no cookies and bypasses
  /// the cookie jar entirely.
  pub credentials: Option<Credentials>,
  /// Sandbox network policy. `None`/inert ⇒ the unguarded fast path.
  /// `Some(active)` enforces the allow-list + metadata/private/scheme
  /// rules on the initial URL, every redirect hop, and every resolved
  /// address.
  pub net_guard: Option<NetGuard>,
}

/// The headers of a captured request that may be sent again: those that
/// describe the connection rather than the request go, since the client
/// recomputes them. `content-length` in particular must: a replay whose
/// body the capture did not carry would otherwise announce a length the
/// server then waits forever to receive.
#[must_use]
pub fn replayable_headers(headers: Vec<(String, String)>) -> Vec<(String, String)> {
  headers
    .into_iter()
    .filter(|(name, _)| {
      !matches!(
        name.to_ascii_lowercase().as_str(),
        "content-length" | "host" | "connection" | "transfer-encoding"
      )
    })
    .collect()
}

/// A request assembled by the WHATWG `fetch` layer, for
/// [`HttpClient::send_whatwg`].
///
/// Unlike [`RequestOptions`] this carries no body *forms* — the spec's
/// "extract a body" step has already run, so `body` is final and
/// `headers` already state its `content-type` (or deliberately state
/// none).
pub struct WhatwgRequest {
  /// Absolute, or relative to the client's `baseURL`.
  pub url: String,
  pub method: String,
  /// Fully assembled request headers, applied over the client/context
  /// defaults.
  pub headers: Vec<(String, String)>,
  pub body: fetch::Body,
  pub redirect: RedirectMode,
  pub credentials: Credentials,
  /// Sandbox network policy (`allow.net`, metadata blocking).
  pub net_guard: Option<NetGuard>,
  /// `None` uses the client default.
  pub timeout: Option<Duration>,
}

/// Per-request defaults resolved from the browser context (when bound)
/// or the client options.
struct ResolvedDefaults {
  base_url: Option<String>,
  extra_headers: Vec<(String, String)>,
  user_agent: Option<String>,
  ignore_https_errors: bool,
  /// Whether to seed Playwright's context-style `user-agent` + `accept`
  /// base headers.
  ctx_style: bool,
}

#[derive(Clone, Default)]
enum ConfiguredSigner {
  #[default]
  None,
  Ready(Arc<crate::web_bot_auth::WebBotAuthSigner>),
  Invalid(String),
}

/// State owned by a standalone [`HttpClient`] (`request.newContext()` /
/// `HttpClient::new`). Holds its own reqwest cookie jar, fixed options,
/// credentials, and initial `storageState` origins.
#[derive(Clone)]
struct StandaloneState {
  pool: ErasedClientPool,
  jar: Arc<cookie::CookieStore>,
  base_url: Option<String>,
  extra_headers: Vec<(String, String)>,
  ignore_https_errors: bool,
  credentials: Vec<HttpCredentials>,
  user_agent: Option<String>,
  fail_on_status_code: Option<bool>,
  max_redirects: Option<u32>,
  /// The `origins` of the `storageState` a standalone client was made
  /// with, handed back by [`HttpClient::storage_state`].
  origins: Vec<crate::options::OriginState>,
  proxy: Option<ProxyConfig>,
  tls: tls_client::TlsConfig,
  web_bot_auth: ConfiguredSigner,
  navigation_policy: Option<crate::navigation_policy::NavigationPolicy>,
}

/// State owned by a browser-context-bound [`HttpClient`] (`page.request` /
/// `context.request`). Cookies live in the browser via `bridge` and
/// `context`; defaults, credentials and proxy are read live from the
/// context rather than copied at construction time.
#[derive(Clone)]
struct ContextBoundState {
  base_pool: ErasedClientPool,
  bridge: Arc<dyn ContextBridge>,
  context: Option<Arc<dyn ContextHandle>>,
  credentials: Option<LiveHttpCredentials>,
  proxy: Option<ContextProxy>,
  tls: Option<LiveTls>,
  web_bot_auth: Option<Arc<crate::web_bot_auth::WebBotAuthSigner>>,
  navigation_policy: Option<LiveNavigationPolicy>,
}

/// Discriminates standalone clients (own jar + fixed options) from
/// browser-context-bound clients (browser jar + live context bridge) so
/// mode-specific invariants are enforced by the type system.
#[derive(Clone)]
enum ClientMode {
  Standalone(Box<StandaloneState>),
  ContextBound(ContextBoundState),
}

/// A general HTTP client: all methods, JSON/form/multipart bodies,
/// query params, custom headers, timeouts, and cookie persistence. The
/// one stack `fetch` and `request` share.
#[derive(Clone)]
pub struct HttpClient {
  mode: ClientMode,
  default_timeout: Duration,
  tracing: HttpClientTracing,
}

impl std::fmt::Debug for HttpClient {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("HttpClient")
      .field("timeout", &self.default_timeout)
      .finish_non_exhaustive()
  }
}

/// Playwright's `rewriteCookies` (`server/network.ts`): a cookie given
/// by `url` becomes the domain, the directory of the path and the
/// `secure` that URL stands for, before any jar sees it. A browser asked
/// to resolve the URL itself picks a different path, or drops the cookie.
///
/// # Errors
///
/// Returns an error for a cookie with neither a `url` nor a domain and
/// path, with both, or with an `expires` that is not `-1` or positive.
pub(crate) fn rewrite_cookie(
  mut cookie: crate::backend::CookieData,
) -> crate::error::Result<crate::backend::CookieData> {
  let invalid = |message: String| crate::error::FerriError::invalid_argument("cookies", message);
  match cookie.url.take() {
    Some(url) => {
      // The conversion from `SetCookieParams` fills an absent path in,
      // so only a domain beside the url can be told apart.
      if !cookie.domain.is_empty() {
        return Err(invalid("Cookie should have either url or domain".into()));
      }
      if url == "about:blank" {
        return Err(invalid(format!("Blank page can not have cookie \"{}\"", cookie.name)));
      }
      if url.starts_with("data:") {
        return Err(invalid(format!(
          "Data URL page can not have cookie \"{}\"",
          cookie.name
        )));
      }
      let parsed = reqwest::Url::parse(&url).map_err(|e| invalid(format!("Invalid cookie url {url:?}: {e}")))?;
      cookie.domain = parsed.host_str().unwrap_or_default().to_string();
      cookie.path = cookie::default_cookie_path(parsed.path());
      cookie.secure = parsed.scheme() == "https";
    },
    None if cookie.domain.is_empty() || cookie.path.is_empty() => {
      return Err(invalid("Cookie should have a url or a domain/path pair".into()));
    },
    None => {},
  }
  if cookie
    .expires
    .is_some_and(|expires| expires < 0.0 && (expires + 1.0).abs() > f64::EPSILON)
  {
    return Err(invalid(
      "Cookie should have a valid expires, only -1 or a positive number for the unix timestamp in seconds is allowed"
        .into(),
    ));
  }
  Ok(cookie)
}

/// A cookie as Playwright's request context stores it
/// (`GlobalAPIRequestContext.addCookies`): rewritten, a session cookie
/// unless it says when it expires, `Lax` unless it says otherwise.
fn stored_cookie(cookie: crate::backend::CookieData) -> crate::error::Result<crate::backend::CookieData> {
  let mut cookie = rewrite_cookie(cookie)?;
  cookie.expires.get_or_insert(-1.0);
  cookie.same_site.get_or_insert(crate::backend::SameSite::Lax);
  Ok(cookie)
}

/// `failOnStatusCode`: Playwright throws on anything but 2xx and 3xx.
fn fails_status(status: u16) -> bool {
  !(200..400).contains(&status)
}

/// Playwright's `filterCookies`: the cookies a request to any of `urls`
/// would carry, or all of them without a URL.
///
/// # Errors
///
/// Returns an error for a URL that does not parse.
pub fn cookies_for_urls(
  cookies: Vec<crate::backend::CookieData>,
  urls: &[String],
) -> crate::error::Result<Vec<crate::backend::CookieData>> {
  if urls.is_empty() {
    return Ok(cookies);
  }
  let urls = urls
    .iter()
    .map(|url| {
      reqwest::Url::parse(url)
        .map_err(|e| crate::error::FerriError::invalid_argument("urls", format!("Invalid URL {url:?}: {e}")))
    })
    .collect::<crate::error::Result<Vec<_>>>()?;
  Ok(
    cookies
      .into_iter()
      .filter(|cookie| urls.iter().any(|url| cookie::cookie_matches_url(cookie, url)))
      .collect(),
  )
}

impl HttpClient {
  /// Create a new standalone HTTP client (its own reqwest cookie jar).
  #[must_use]
  pub fn new(options: HttpClientOptions) -> Self {
    let web_bot_auth = match options.web_bot_auth.as_ref() {
      None => ConfiguredSigner::None,
      Some(cfg) => match crate::web_bot_auth::WebBotAuthSigner::from_config(cfg) {
        Ok(signer) => ConfiguredSigner::Ready(Arc::new(signer)),
        Err(err) => ConfiguredSigner::Invalid(err.to_string()),
      },
    };
    Self::from_options_and_signer(options, web_bot_auth)
  }

  fn from_options_and_signer(options: HttpClientOptions, web_bot_auth: ConfiguredSigner) -> Self {
    Self {
      mode: ClientMode::Standalone(Box::new(StandaloneState {
        // Use a jar-less pool so `send_request_loop` owns all cookie matching,
        // `Set-Cookie` parsing, and `Cookie` header serialization via our
        // RFC 6265 `cookie` module.
        pool: ErasedClientPool::new(
          fetch::ClientPool::bridged().with_proxy(options.proxy.as_ref().map(ProxyConfig::transport)),
        ),
        jar: Arc::new(cookie::CookieStore::default()),
        base_url: options.base_url,
        extra_headers: options.extra_http_headers,
        ignore_https_errors: options.ignore_https_errors,
        credentials: options.http_credentials,
        user_agent: options.user_agent,
        fail_on_status_code: options.fail_on_status_code,
        max_redirects: options.max_redirects,
        origins: Vec::new(),
        proxy: options.proxy,
        tls: tls_client::TlsConfig {
          client_certificates: options.client_certificates,
          ca_certs: options.ca_certs,
        },
        web_bot_auth,
        navigation_policy: None,
      })),
      default_timeout: options.timeout.unwrap_or(Duration::from_secs(30)),
      tracing: HttpClientTracing::default(),
    }
  }

  /// Create a validated standalone HTTP client, optionally seeded from a
  /// `storageState`. Validates `options.proxy`, `options.client_certificates`,
  /// `options.ca_certs`, and `options.web_bot_auth` up front so both the NAPI
  /// and `QuickJS` bindings report the same error before any request runs.
  ///
  /// # Errors
  ///
  /// Returns an error if `options.proxy`, `options.client_certificates`,
  /// `options.ca_certs`, or `options.web_bot_auth` is invalid/unsupported, or
  /// if `storage_state` contains a malformed cookie.
  pub fn try_new(
    options: HttpClientOptions,
    storage_state: Option<crate::options::StorageState>,
  ) -> crate::error::Result<Self> {
    if let Some(proxy) = &options.proxy {
      proxy.validate()?;
    }
    tls_client::validate_tls_options(&options.client_certificates, &options.ca_certs)?;
    let web_bot_auth = match options.web_bot_auth.as_ref() {
      None => ConfiguredSigner::None,
      Some(cfg) => ConfiguredSigner::Ready(Arc::new(crate::web_bot_auth::WebBotAuthSigner::from_config(cfg)?)),
    };
    let client = Self::from_options_and_signer(options, web_bot_auth);
    match storage_state {
      Some(state) => client.with_storage_state(state),
      None => Ok(client),
    }
  }

  /// Seed a standalone client from Playwright's `storageState`: its
  /// cookies fill the jar, its origins come back from [`Self::storage_state`].
  ///
  /// # Errors
  ///
  /// A cookie with neither a `url` nor a `domain`/`path` pair.
  pub fn with_storage_state(mut self, state: crate::options::StorageState) -> crate::error::Result<Self> {
    if let ClientMode::Standalone(standalone) = &mut self.mode {
      let cookies = state
        .cookies
        .into_iter()
        .map(stored_cookie)
        .collect::<crate::error::Result<Vec<_>>>()?;
      standalone.jar.add(cookies);
      standalone.origins = state.origins;
    }
    Ok(self)
  }

  /// Playwright: `apiRequestContext.storageState()`. The context's own
  /// for a bound client; this client's cookies and the origins it was
  /// made with otherwise.
  ///
  /// # Errors
  ///
  /// The bound context's state cannot be read.
  pub async fn storage_state(&self) -> crate::error::Result<crate::options::StorageState> {
    match &self.mode {
      ClientMode::ContextBound(bound) => {
        if let Some(context) = &bound.context {
          return context.storage_state().await;
        }
        Ok(crate::options::StorageState {
          cookies: Vec::new(),
          origins: Vec::new(),
          credentials: None,
        })
      },
      ClientMode::Standalone(standalone) => Ok(crate::options::StorageState {
        cookies: standalone.jar.all(),
        origins: standalone.origins.clone(),
        credentials: None,
      }),
    }
  }

  /// Create a client bound to a browser context (Playwright's
  /// `page.request` / `context.request`). All cookie state lives in the
  /// browser via `bridge`; defaults (`baseURL`, extra headers, UA,
  /// `ignoreHTTPSErrors`) are read live from the context on every
  /// request.
  #[must_use]
  pub fn context_bound(bridge: Arc<dyn ContextBridge>) -> Self {
    Self {
      mode: ClientMode::ContextBound(ContextBoundState {
        base_pool: ErasedClientPool::new(fetch::ClientPool::bridged()),
        bridge,
        context: None,
        credentials: None,
        proxy: None,
        tls: None,
        web_bot_auth: None,
        navigation_policy: None,
      }),
      default_timeout: Duration::from_secs(30),
      tracing: HttpClientTracing::default(),
    }
  }

  /// The context whose cookies `cookies()` / `add_cookies()` /
  /// `clear_cookies()` read and write, for a client bound to one.
  #[must_use]
  pub fn with_context(mut self, context: crate::context::BrowserContext) -> Self {
    if let ClientMode::ContextBound(bound) = &mut self.mode {
      bound.context = Some(Arc::new(context));
    }
    self
  }

  /// Playwright: `apiRequestContext.tracing` — returns a [`crate::tracing::Tracing`]
  /// controller (`start`, `startChunk`, `stopChunk`, `stop`, `group`, `groupEnd`)
  /// recording HTTP request/response events made through this [`HttpClient`]
  /// into Playwright-compatible trace archives.
  #[must_use]
  pub fn tracing(&self) -> crate::tracing::Tracing {
    crate::tracing::Tracing::for_http_client(self.tracing.clone())
  }

  /// The cookies this client sends: the browser context's for a bound client,
  /// this client's own jar otherwise.
  ///
  /// # Errors
  ///
  /// Returns an error if the context's cookies cannot be read.
  pub async fn cookies(&self) -> crate::error::Result<Vec<crate::backend::CookieData>> {
    self.cookies_for(std::iter::empty::<String>()).await
  }

  /// Playwright: `apiRequestContext.cookies(urls?)`. The cookies a
  /// request to any of `urls` would carry, or every cookie without one:
  /// the browser context's for a bound client, this client's own jar
  /// otherwise.
  ///
  /// # Errors
  ///
  /// Returns an error for a URL that does not parse, or if the context's
  /// cookies cannot be read.
  pub async fn cookies_for(
    &self,
    urls: impl IntoIterator<Item = impl Into<String>>,
  ) -> crate::error::Result<Vec<crate::backend::CookieData>> {
    let urls: Vec<String> = urls.into_iter().map(Into::into).collect();
    let all = match &self.mode {
      ClientMode::ContextBound(bound) => match &bound.context {
        Some(context) => match context.cookies().await {
          Ok(cookies) => cookies,
          // A context has no jar in the browser before its first page.
          Err(crate::error::FerriError::InvalidArgument { .. }) => Vec::new(),
          Err(e) => return Err(e),
        },
        None => Vec::new(),
      },
      ClientMode::Standalone(standalone) => standalone.jar.all(),
    };
    cookies_for_urls(all, &urls)
  }

  /// Playwright: `apiRequestContext.addCookies(cookies)`.
  ///
  /// # Errors
  ///
  /// Returns an error for a cookie with neither a `url` nor a
  /// `domain`/`path` pair, or if the context refuses it.
  pub async fn add_cookies(&self, cookies: Vec<crate::backend::CookieData>) -> crate::error::Result<()> {
    match &self.mode {
      ClientMode::ContextBound(bound) => match &bound.context {
        Some(context) => context.add_cookies(cookies).await,
        None => Ok(()),
      },
      ClientMode::Standalone(standalone) => {
        let cookies = cookies
          .into_iter()
          .map(stored_cookie)
          .collect::<crate::error::Result<Vec<_>>>()?;
        standalone.jar.add(cookies);
        Ok(())
      },
    }
  }

  /// Playwright: `apiRequestContext.clearCookies(options?)`. Without a
  /// filter every cookie goes; with one, those matching all of it.
  ///
  /// # Errors
  ///
  /// Returns an error if a filter's regex does not compile, or if the
  /// context's cookies cannot be cleared.
  #[track_caller]
  pub fn clear_cookies(&self) -> crate::action::Action<'_, crate::backend::ClearCookieOptions, ()> {
    crate::action::Action::new(move |opts| Box::pin(async move { self.clear_cookies_impl(&opts).await }))
  }

  async fn clear_cookies_impl(&self, options: &crate::backend::ClearCookieOptions) -> crate::error::Result<()> {
    match &self.mode {
      ClientMode::ContextBound(bound) => match &bound.context {
        Some(context) => context.clear_cookies(options).await,
        None => Ok(()),
      },
      ClientMode::Standalone(standalone) => {
        let filter = options.compile()?;
        standalone.jar.remove(|cookie| filter.matches(cookie));
        Ok(())
      },
    }
  }

  /// Answer challenges with whatever `credentials` returns at the time.
  #[must_use]
  pub fn with_live_http_credentials(mut self, credentials: LiveHttpCredentials) -> Self {
    if let ClientMode::ContextBound(bound) = &mut self.mode {
      bound.credentials = Some(credentials);
    }
    self
  }

  /// Send through whatever proxy `resolve` returns when the first request
  /// is made, as a context's `request` sends through the context's proxy.
  #[must_use]
  pub fn with_live_proxy(mut self, resolve: LiveProxy) -> Self {
    if let ClientMode::ContextBound(bound) = &mut self.mode {
      bound.proxy = Some(ContextProxy {
        resolve,
        pool: Arc::new(tokio::sync::OnceCell::new()),
      });
    }
    self
  }

  /// Read custom TLS settings (`client_certificates`, `ca_certs`) live from a
  /// browser context.
  #[must_use]
  pub fn with_live_tls(mut self, resolve: LiveTls) -> Self {
    if let ClientMode::ContextBound(bound) = &mut self.mode {
      bound.tls = Some(resolve);
    }
    self
  }

  /// Enforce a live [`crate::navigation_policy::NavigationPolicy`] read from
  /// the owning browser context on every outbound request and redirect hop.
  #[must_use]
  pub fn with_live_navigation_policy(mut self, resolve: LiveNavigationPolicy) -> Self {
    if let ClientMode::ContextBound(bound) = &mut self.mode {
      bound.navigation_policy = Some(resolve);
    }
    self
  }

  /// Attach a static [`crate::navigation_policy::NavigationPolicy`] enforced on
  /// every outbound request and redirect hop.
  #[must_use]
  pub fn with_navigation_policy(mut self, policy: crate::navigation_policy::NavigationPolicy) -> Self {
    match &mut self.mode {
      ClientMode::Standalone(standalone) => standalone.navigation_policy = Some(policy),
      ClientMode::ContextBound(bound) => {
        bound.navigation_policy = Some(Arc::new(move || {
          let policy = policy.clone();
          Box::pin(async move { Some(policy) })
        }));
      },
    }
    self
  }

  async fn resolved_navigation_policy(&self) -> Option<crate::navigation_policy::NavigationPolicy> {
    match &self.mode {
      ClientMode::Standalone(standalone) => standalone.navigation_policy.clone(),
      ClientMode::ContextBound(bound) => match &bound.navigation_policy {
        Some(read) => read().await,
        None => None,
      },
    }
  }

  /// Attach a pre-built RFC 9421 Web Bot Auth signer to this client.
  ///
  /// Outbound requests whose origin matches the signer's allowlist receive
  /// fresh `Signature-Agent`, `Signature-Input`, and `Signature` headers;
  /// requests to non-allowlisted origins (including cross-origin redirects)
  /// never receive signatures.
  #[must_use]
  pub fn with_web_bot_auth(mut self, signer: Arc<crate::web_bot_auth::WebBotAuthSigner>) -> Self {
    match &mut self.mode {
      ClientMode::Standalone(standalone) => standalone.web_bot_auth = ConfiguredSigner::Ready(signer),
      ClientMode::ContextBound(bound) => bound.web_bot_auth = Some(signer),
    }
    self
  }

  fn web_bot_auth_signer(&self) -> crate::error::Result<Option<Arc<crate::web_bot_auth::WebBotAuthSigner>>> {
    match &self.mode {
      ClientMode::Standalone(standalone) => match &standalone.web_bot_auth {
        ConfiguredSigner::None => Ok(None),
        ConfiguredSigner::Ready(signer) => Ok(Some(Arc::clone(signer))),
        ConfiguredSigner::Invalid(message) => Err(crate::error::FerriError::invalid_argument(
          "webBotAuth",
          message.clone(),
        )),
      },
      ClientMode::ContextBound(bound) => Ok(bound.web_bot_auth.as_ref().map(Arc::clone)),
    }
  }

  fn bridge(&self) -> Option<&Arc<dyn ContextBridge>> {
    match &self.mode {
      ClientMode::ContextBound(bound) => Some(&bound.bridge),
      ClientMode::Standalone(_) => None,
    }
  }

  fn default_max_redirects(&self) -> Option<u32> {
    match &self.mode {
      ClientMode::Standalone(standalone) => standalone.max_redirects,
      ClientMode::ContextBound(_) => None,
    }
  }

  fn default_fail_on_status_code(&self) -> Option<bool> {
    match &self.mode {
      ClientMode::Standalone(standalone) => standalone.fail_on_status_code,
      ClientMode::ContextBound(_) => None,
    }
  }

  async fn transport_pool(&self) -> fetch::ClientPool {
    match &self.mode {
      ClientMode::Standalone(standalone) => standalone.pool.as_pool().clone(),
      ClientMode::ContextBound(bound) => {
        let Some(live) = &bound.proxy else {
          return bound.base_pool.as_pool().clone();
        };
        live
          .pool
          .get_or_init(|| async {
            let proxy = (live.resolve)().await;
            ErasedClientPool::new(
              bound
                .base_pool
                .as_pool()
                .clone()
                .with_proxy(proxy.as_ref().map(ProxyConfig::transport)),
            )
          })
          .await
          .as_pool()
          .clone()
      },
    }
  }

  async fn http_credentials(&self) -> Vec<HttpCredentials> {
    match &self.mode {
      ClientMode::Standalone(standalone) => standalone.credentials.clone(),
      ClientMode::ContextBound(bound) => match &bound.credentials {
        Some(read) => read().await,
        None => Vec::new(),
      },
    }
  }

  fn cookie_backend(&self) -> CookieBackend<'_> {
    match &self.mode {
      ClientMode::Standalone(standalone) => CookieBackend::Standalone(&standalone.jar),
      ClientMode::ContextBound(bound) => CookieBackend::Bridge(&bound.bridge),
    }
  }

  /// Send a prepared request over this client's transport pool.
  async fn send_prepared(&self, request: fetch::Request) -> crate::error::Result<fetch::Response> {
    let pool = self.transport_pool().await;
    let signer = self.web_bot_auth_signer()?;
    let nav_policy = self.resolved_navigation_policy().await;
    send_request_loop(
      &pool,
      self.cookie_backend(),
      signer.as_deref(),
      nav_policy.as_ref(),
      request,
    )
    .await
    .map_err(|e| crate::error::FerriError::backend(e.to_string()))
  }

  /// Effective per-request defaults. Bridged: read live from the browser
  /// context (so `setExtraHTTPHeaders` etc. take effect); plus a
  /// `user-agent` + `accept: */*` base like Playwright's `_sendRequest`.
  /// Standalone: from the client options; reqwest supplies UA/accept.
  ///
  /// Shared by the Playwright option-bag path and the WHATWG `fetch`
  /// path so both resolve the base URL, context headers and TLS posture
  /// identically — only body/content-type handling differs between them.
  async fn resolved_defaults(&self) -> crate::error::Result<ResolvedDefaults> {
    match &self.mode {
      ClientMode::ContextBound(bound) => {
        let d = bound
          .bridge
          .defaults()
          .await
          .map_err(|e| crate::error::FerriError::backend(e.to_string()))?;
        Ok(ResolvedDefaults {
          base_url: d.base_url,
          extra_headers: d.extra_http_headers,
          user_agent: d.user_agent,
          ignore_https_errors: d.ignore_https_errors,
          ctx_style: true,
        })
      },
      ClientMode::Standalone(standalone) => Ok(ResolvedDefaults {
        base_url: standalone.base_url.clone(),
        extra_headers: standalone.extra_headers.clone(),
        user_agent: standalone.user_agent.clone(),
        ignore_https_errors: standalone.ignore_https_errors,
        ctx_style: false,
      }),
    }
  }

  /// The default + context headers every request starts from, before the
  /// caller's own.
  fn base_headers(defaults: &ResolvedDefaults) -> fetch::Headers {
    let mut headers = fetch::Headers::new();
    if let Some(ua) = &defaults.user_agent {
      headers.set("user-agent", ua.clone());
    }
    if defaults.ctx_style {
      headers.set("accept", "*/*");
    }
    for (name, value) in &defaults.extra_headers {
      headers.set(name, value.clone());
    }
    headers
  }

  /// Send a request assembled by the WHATWG `fetch` layer, answering with
  /// the engine's own [`fetch::Response`] so the caller can stream the body
  /// directly (backs the runtime's `fetch` global over this client).
  ///
  /// The caller has already run the spec's "extract a body" step, so the
  /// body and its `content-type` arrive decided. That is the whole point
  /// of this entry point: `build_request` applies Playwright's
  /// `data` defaults (notably `content-type: application/octet-stream`),
  /// which are right for `request.post(url, { data })` and wrong for
  /// `fetch(url, { body: someArrayBuffer })` — where the spec sends no
  /// `content-type` at all.
  ///
  /// # Errors
  ///
  /// The engine's typed failure, so a permission refusal stays one.
  pub async fn send_whatwg(&self, request: WhatwgRequest) -> Result<fetch::Response, fetch::FetchError> {
    let defaults = self
      .resolved_defaults()
      .await
      .map_err(|e| fetch::FetchError::Bridge(e.to_string()))?;
    let url = resolve_url(defaults.base_url.as_deref(), &request.url)
      .map_err(|e| fetch::FetchError::InvalidUrl(e.to_string()))?;
    let method: reqwest::Method = request
      .method
      .parse()
      .map_err(|_| fetch::FetchError::InvalidUrl(format!("invalid HTTP method: {}", request.method)))?;

    let mut headers = Self::base_headers(&defaults);
    for (name, value) in request.headers {
      headers.set(&name, value);
    }
    let signer = self
      .web_bot_auth_signer()
      .map_err(|e| fetch::FetchError::Bridge(e.to_string()))?;

    let pool = self.transport_pool().await;
    let nav_policy = self.resolved_navigation_policy().await;
    let built = fetch::Request {
      method,
      url,
      headers,
      body: request.body,
      redirect: request.redirect,
      credentials: request.credentials,
      max_redirects: None,
      max_retries: 0,
      timeout: request.timeout.unwrap_or(self.default_timeout),
      ignore_https_errors: defaults.ignore_https_errors,
      net_guard: request.net_guard,
      challenge: None,
    };
    send_request_loop(
      &pool,
      self.cookie_backend(),
      signer.as_deref(),
      nav_policy.as_ref(),
      built,
    )
    .await
  }

  /// Lower the Playwright option bag into a [`fetch::Request`], resolving
  /// the URL/defaults live (from the context bridge when bound, else from
  /// the client options), reading credentials once for both `send: always`
  /// and 401 Basic challenges, and materializing the body without copying.
  async fn build_request(&self, url: &str, opts: RequestOptions) -> crate::error::Result<fetch::Request> {
    let defaults = self.resolved_defaults().await?;
    let ignore_default = defaults.ignore_https_errors;

    let mut request_url = resolve_url(defaults.base_url.as_deref(), url)?;
    if let Some(params) = &opts.params
      && !params.is_empty()
    {
      let mut qp = request_url.query_pairs_mut();
      for (k, v) in params {
        qp.append_pair(k, v);
      }
    }

    let method_str = opts.method.as_deref().unwrap_or("GET");
    let method: reqwest::Method = method_str
      .parse()
      .map_err(|_| crate::error::FerriError::Backend(format!("invalid HTTP method: {method_str}")))?;

    // Default headers, then context extras, then per-request headers —
    // later writers replace earlier ones (fetch.ts:178).
    let mut headers = Self::base_headers(&defaults);
    if let Some(request_headers) = opts.headers {
      for (k, v) in request_headers {
        headers.set(&k, v);
      }
    }

    if let Some(signer) = self.web_bot_auth_signer()? {
      apply_web_bot_auth_headers(&signer, &request_url, method.as_str(), &mut headers);
    }

    // Read credentials once for both `send: 'always'` (applied after the
    // request's own headers, matching fetch.ts) and per-hop 401 Basic
    // challenges (including cross-origin redirects).
    let credentials = self.http_credentials().await;
    if let Some(entry) = crate::options::matching_http_credentials(&credentials, request_url.as_str())
      && entry.send == Some(HttpCredentialsSend::Always)
    {
      headers.set("authorization", basic_authorization(entry));
    }
    let challenge = (!credentials.is_empty()).then(|| {
      fetch::ChallengeAnswer::new(move |url| {
        crate::options::matching_http_credentials(&credentials, url.as_str()).map(basic_authorization)
      })
    });

    // Request body (mutually exclusive: multipart, json, form, text_data, raw data).
    let body = if let Some(fields) = &opts.multipart {
      let (bytes, content_type) = fetch::serialize_multipart(fields, &fetch::multipart_boundary());
      headers.set("content-type", content_type);
      fetch::Body::from_bytes(bytes)
    } else if let Some(json) = &opts.json_data {
      headers.set_if_absent("content-type", "application/json");
      fetch::Body::from_bytes(serde_json::to_vec(json)?)
    } else if let Some(form) = &opts.form {
      headers.set_if_absent("content-type", "application/x-www-form-urlencoded");
      let encoded = serde_urlencoded::to_string(form)
        .map_err(|e| crate::error::FerriError::Backend(format!("serialize form data: {e}")))?;
      fetch::Body::from_bytes(encoded.into_bytes())
    } else if let Some(text) = opts.text_data {
      let is_json = headers.get_first("content-type").is_some_and(is_json_content_type);
      let bytes = if is_json {
        if serde_json::from_str::<serde_json::Value>(&text).is_ok() {
          text.into_bytes()
        } else {
          serde_json::to_vec(&text)?
        }
      } else {
        headers.set_if_absent("content-type", "application/octet-stream");
        text.into_bytes()
      };
      fetch::Body::from_bytes(bytes)
    } else if let Some(data) = opts.data {
      headers.set_if_absent("content-type", "application/octet-stream");
      fetch::Body::from_bytes(data)
    } else {
      fetch::Body::empty()
    };

    Ok(fetch::Request {
      method,
      url: request_url,
      headers,
      body,
      redirect: opts.redirect,
      credentials: opts.credentials.unwrap_or_default(),
      max_redirects: opts.max_redirects.or_else(|| self.default_max_redirects()),
      max_retries: opts.max_retries.unwrap_or(0),
      timeout: opts.timeout.unwrap_or(self.default_timeout),
      ignore_https_errors: opts.ignore_https_errors.unwrap_or(ignore_default),
      net_guard: opts.net_guard,
      challenge,
    })
  }

  /// Playwright: `get(url: string, options?)`. Options chain as setters
  /// on the returned action (`.header(..)`, `.json(..)`, `.params(..)`,
  /// `.timeout(..)`, ...).
  ///
  /// # Errors
  ///
  /// Returns an error if the request fails or status-code validation fails.
  #[track_caller]
  pub fn get(&self, url: &str) -> crate::action::Action<'_, RequestOptions, HttpResponse> {
    self.verb(url, "GET")
  }

  /// Playwright: `post(url: string, options?)`. Options chain as setters
  /// on the returned action (`.header(..)`, `.json(..)`, `.params(..)`,
  /// `.timeout(..)`, ...).
  ///
  /// # Errors
  ///
  /// Returns an error if the request fails or status-code validation fails.
  #[track_caller]
  pub fn post(&self, url: &str) -> crate::action::Action<'_, RequestOptions, HttpResponse> {
    self.verb(url, "POST")
  }

  /// Playwright: `put(url: string, options?)`. Options chain as setters
  /// on the returned action (`.header(..)`, `.json(..)`, `.params(..)`,
  /// `.timeout(..)`, ...).
  ///
  /// # Errors
  ///
  /// Returns an error if the request fails or status-code validation fails.
  #[track_caller]
  pub fn put(&self, url: &str) -> crate::action::Action<'_, RequestOptions, HttpResponse> {
    self.verb(url, "PUT")
  }

  /// Playwright: `delete(url: string, options?)`. Options chain as setters
  /// on the returned action (`.header(..)`, `.json(..)`, `.params(..)`,
  /// `.timeout(..)`, ...).
  ///
  /// # Errors
  ///
  /// Returns an error if the request fails or status-code validation fails.
  #[track_caller]
  pub fn delete(&self, url: &str) -> crate::action::Action<'_, RequestOptions, HttpResponse> {
    self.verb(url, "DELETE")
  }

  /// Playwright: `patch(url: string, options?)`. Options chain as setters
  /// on the returned action (`.header(..)`, `.json(..)`, `.params(..)`,
  /// `.timeout(..)`, ...).
  ///
  /// # Errors
  ///
  /// Returns an error if the request fails or status-code validation fails.
  #[track_caller]
  pub fn patch(&self, url: &str) -> crate::action::Action<'_, RequestOptions, HttpResponse> {
    self.verb(url, "PATCH")
  }

  /// Playwright: `head(url: string, options?)`. Options chain as setters
  /// on the returned action (`.header(..)`, `.json(..)`, `.params(..)`,
  /// `.timeout(..)`, ...).
  ///
  /// # Errors
  ///
  /// Returns an error if the request fails or status-code validation fails.
  #[track_caller]
  pub fn head(&self, url: &str) -> crate::action::Action<'_, RequestOptions, HttpResponse> {
    self.verb(url, "HEAD")
  }

  #[track_caller]
  fn verb(&self, url: &str, method: &'static str) -> crate::action::Action<'_, RequestOptions, HttpResponse> {
    let url = url.to_string();
    crate::action::Action::new(move |opts: RequestOptions| {
      Box::pin(async move { self.fetch_impl(&url, with_method(Some(opts), method)).await })
    })
  }

  /// Send an HTTP request (generic method — all verbs delegate here).
  ///
  /// # Errors
  ///
  /// Returns an error if the request fails or `fail_on_status_code` is set and the response is 4xx/5xx.
  #[track_caller]
  pub fn fetch(&self, url: &str) -> crate::action::Action<'_, RequestOptions, HttpResponse> {
    let url = url.to_string();
    crate::action::Action::new(move |opts: RequestOptions| Box::pin(async move { self.fetch_impl(&url, opts).await }))
  }

  async fn tls_config(&self) -> tls_client::TlsConfig {
    match &self.mode {
      ClientMode::Standalone(standalone) => standalone.tls.clone(),
      ClientMode::ContextBound(bound) => match &bound.tls {
        Some(read) => {
          let (client_certificates, ca_certs) = read().await;
          tls_client::TlsConfig {
            client_certificates,
            ca_certs,
          }
        },
        None => tls_client::TlsConfig::default(),
      },
    }
  }

  async fn effective_proxy(&self) -> Option<ProxyConfig> {
    match &self.mode {
      ClientMode::Standalone(standalone) => standalone.proxy.clone(),
      ClientMode::ContextBound(bound) => match &bound.proxy {
        Some(live) => (live.resolve)().await,
        None => None,
      },
    }
  }

  async fn fetch_impl(&self, url: &str, opts: RequestOptions) -> crate::error::Result<HttpResponse> {
    let fail_on_status_code = opts
      .fail_on_status_code
      .or_else(|| self.default_fail_on_status_code())
      .unwrap_or(false);
    let request = self.build_request(url, opts).await?;
    let method = request.method.clone();
    let trace_span = self.tracing.begin_request(
      method.as_str(),
      request.url.as_str(),
      request.headers.entries().to_vec(),
      -1,
    );
    let tls = self.tls_config().await;
    let send_result = if !tls.is_empty() && tls.applies_to(request.url.as_str()) {
      let proxy = self.effective_proxy().await;
      let credentials = self.http_credentials().await;
      let auth_header_for_401 =
        crate::options::matching_http_credentials(&credentials, request.url.as_str()).map(basic_authorization);
      let standalone_jar = match &self.mode {
        ClientMode::Standalone(standalone) => Some(standalone.jar.as_ref()),
        ClientMode::ContextBound(_) => None,
      };
      tls_client::send_custom_tls(
        request,
        &tls,
        proxy.as_ref(),
        standalone_jar,
        self.bridge(),
        auth_header_for_401,
      )
      .await
    } else {
      match self.send_prepared(request).await {
        Ok(response) => HttpResponse::buffer(response).await,
        Err(err) => Err(err),
      }
    };
    let http = match send_result {
      Ok(http) => http,
      Err(err) => {
        if let Some(span) = trace_span {
          span.finish_error(&err.to_string());
        }
        return Err(err);
      },
    };
    if fail_on_status_code && fails_status(http.status()) {
      let msg = format!(
        "{} {} failed: {} {}",
        method,
        http.url(),
        http.status(),
        http.status_text()
      );
      if let Some(span) = trace_span {
        span.finish_response(&http, Some(msg.clone()));
      }
      return Err(crate::error::FerriError::Backend(msg));
    }
    if let Some(span) = trace_span {
      span.finish_response(&http, None);
    }
    Ok(http)
  }

  /// Dispose the request context (Playwright compat).
  pub fn dispose(self) {
    drop(self);
  }
}

impl RequestOptions {
  /// Method, replayable headers and raw body carried over from a captured
  /// page-network [`crate::network::Request`], for Playwright's
  /// `apiRequestContext.fetch(request, options?)`.
  #[must_use]
  pub fn from_page_request(request: &crate::network::Request) -> Self {
    Self {
      method: Some(request.method().to_string()),
      headers: Some(replayable_headers(request.headers().into_iter().collect())),
      data: request.post_data_buffer(),
      ..Self::default()
    }
  }

  /// Layer explicit `overrides` over a `Request`-derived `base`: anything
  /// the caller set wins, the rest falls through to `base`. A body given
  /// in any form replaces `base`'s body completely.
  #[must_use]
  pub fn merge_over(base: Option<Self>, overrides: Option<Self>) -> Option<Self> {
    let (base, options) = match (base, overrides) {
      (Some(base), Some(options)) => (base, options),
      (base, options) => return base.or(options),
    };
    let override_has_body = options.data.is_some()
      || options.text_data.is_some()
      || options.json_data.is_some()
      || options.form.is_some()
      || options.multipart.is_some();
    Some(Self {
      method: options.method.or(base.method),
      headers: match (options.headers, base.headers) {
        (Some(explicit), Some(inherited)) => {
          let mut merged = explicit;
          for (name, value) in inherited {
            if !merged.iter().any(|(k, _)| k.eq_ignore_ascii_case(&name)) {
              merged.push((name, value));
            }
          }
          Some(merged)
        },
        (explicit, inherited) => explicit.or(inherited),
      },
      data: options.data.or_else(|| (!override_has_body).then_some(base.data)?),
      text_data: options
        .text_data
        .or_else(|| (!override_has_body).then_some(base.text_data)?),
      ..options
    })
  }

  /// Parse a Playwright `params` query string (stripping an optional leading
  /// `'?'`) into ordered `(key, value)` pairs using `application/x-www-form-urlencoded`
  /// semantics (matching `URLSearchParams`).
  #[must_use]
  pub fn parse_params_string(query: &str) -> Vec<(String, String)> {
    let trimmed = query.strip_prefix('?').unwrap_or(query);
    if trimmed.is_empty() {
      return Vec::new();
    }
    url::form_urlencoded::parse(trimmed.as_bytes())
      .map(|(k, v)| (k.into_owned(), v.into_owned()))
      .collect()
  }

  /// # Errors
  /// Rejects modes outside `follow`, `manual`, and `error` before any request is sent.
  pub fn parse_redirect(value: &str) -> Result<RedirectMode, String> {
    match value {
      "follow" => Ok(RedirectMode::Follow),
      "manual" => Ok(RedirectMode::Manual),
      "error" => Ok(RedirectMode::Error),
      _ => Err(format!("invalid redirect mode: {value}")),
    }
  }

  /// Lower a Playwright `params` / `form` option map, whose values the
  /// types admit as `string | number | boolean`, into ordered pairs.
  ///
  /// Both bindings call this so the two of them cannot disagree about
  /// what a `params` bag means or word the rejection differently.
  ///
  /// # Errors
  ///
  /// Returns a message naming the offending key when a value is not a
  /// scalar. `field` is the option name used in that message.
  pub fn scalar_map_to_pairs<I>(field: &str, map: I) -> Result<Vec<(String, String)>, String>
  where
    I: IntoIterator<Item = (String, serde_json::Value)>,
  {
    map
      .into_iter()
      .map(|(key, value)| {
        let text = match value {
          serde_json::Value::String(s) => s,
          serde_json::Value::Number(n) => n.to_string(),
          serde_json::Value::Bool(b) => b.to_string(),
          other => {
            return Err(format!(
              "{field}[{key:?}] must be a string, number, or boolean (got {other})"
            ));
          },
        };
        Ok((key, text))
      })
      .collect()
  }

  /// Playwright's `data` routing (`client/fetch.ts` `serializePostData`)
  /// into `(data, text_data, json_data)`: a string lands in `text_data` (so
  /// `build_request` can apply Playwright 1.65's `application/json*` string
  /// encoding), a byte array lands in `data` (always sent verbatim), and any
  /// other serializable value lands in `json_data`. An explicit `json` always
  /// wins.
  ///
  /// Shared so the NAPI and `QuickJS` bindings cannot route the same `data`
  /// value to different bodies.
  #[must_use]
  pub fn split_data(data: Option<serde_json::Value>, json: Option<serde_json::Value>) -> SplitData {
    match (data, json) {
      (_, Some(json)) => SplitData {
        json_data: Some(json),
        ..SplitData::default()
      },
      (Some(serde_json::Value::String(s)), None) => SplitData {
        text_data: Some(s),
        ..SplitData::default()
      },
      (Some(serde_json::Value::Array(items)), None) => {
        match items
          .iter()
          .map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
          .collect::<Option<Vec<u8>>>()
        {
          Some(bytes) => SplitData {
            data: Some(bytes),
            ..SplitData::default()
          },
          None => SplitData {
            json_data: Some(serde_json::Value::Array(items)),
            ..SplitData::default()
          },
        }
      },
      (Some(value), None) => SplitData {
        json_data: Some(value),
        ..SplitData::default()
      },
      (None, None) => SplitData::default(),
    }
  }
}

/// Result of routing Playwright's `data` / `json` option values into
/// mutually exclusive body slots on [`RequestOptions`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SplitData {
  /// Raw binary bytes (sent verbatim, never JSON-encoded).
  pub data: Option<Vec<u8>>,
  /// String payload (JSON-encoded only when `Content-Type` is `application/json*`
  /// and the string is not already valid JSON).
  pub text_data: Option<String>,
  /// Structured JSON payload.
  pub json_data: Option<serde_json::Value>,
}

/// Whether `content_type` has media type `application/json` (case-insensitive,
/// ignoring parameters such as `; charset=UTF-8`).
#[must_use]
pub(crate) fn is_json_content_type(content_type: &str) -> bool {
  let media_type = content_type.split(';').next().unwrap_or("").trim();
  media_type.eq_ignore_ascii_case("application/json")
}

/// Return `options` with its method set to `method` (verb convenience
/// helpers all funnel through [`HttpClient::fetch`]).
fn with_method(options: Option<RequestOptions>, method: &str) -> RequestOptions {
  RequestOptions {
    method: Some(method.to_string()),
    ..options.unwrap_or_default()
  }
}

/// Resolve `url` against `base_url` with full URL-join semantics
/// (`new URL(url, baseURL)`): an absolute URL is used as-is; a relative
/// one joins onto the base.
fn resolve_url(base_url: Option<&str>, url: &str) -> crate::error::Result<reqwest::Url> {
  match reqwest::Url::parse(url) {
    Ok(u) => Ok(u),
    Err(_) => match base_url {
      Some(base) => reqwest::Url::parse(base)
        .and_then(|b| b.join(url))
        .map_err(|e| crate::error::FerriError::Backend(format!("invalid URL \"{url}\" against baseURL {base:?}: {e}"))),
      None => Err(crate::error::FerriError::Backend(format!(
        "invalid URL \"{url}\": no baseURL to resolve against"
      ))),
    },
  }
}

fn strip_web_bot_auth_headers(headers: &mut fetch::Headers) {
  let kept: Vec<(String, String)> = headers
    .entries()
    .iter()
    .filter(|(name, _)| {
      !matches!(
        name.to_ascii_lowercase().as_str(),
        "signature-agent" | "signature-input" | "signature"
      )
    })
    .cloned()
    .collect();
  *headers = fetch::Headers::from_pairs(kept);
}

fn apply_web_bot_auth_headers(
  signer: &crate::web_bot_auth::WebBotAuthSigner,
  url: &reqwest::Url,
  method: &str,
  headers: &mut fetch::Headers,
) {
  strip_web_bot_auth_headers(headers);
  if let Some(signed) = signer.sign_request(url.as_str(), method) {
    for (name, value) in signed.as_pairs() {
      headers.set(name, value.to_owned());
    }
  }
}

fn is_redirect_status(status: u16) -> bool {
  matches!(status, 301 | 302 | 303 | 307 | 308)
}

#[derive(Clone, Copy)]
enum CookieBackend<'a> {
  Standalone(&'a cookie::CookieStore),
  Bridge(&'a Arc<dyn ContextBridge>),
}

impl CookieBackend<'_> {
  async fn cookie_header(self, url: &reqwest::Url) -> Result<Option<String>, fetch::FetchError> {
    match self {
      Self::Standalone(jar) => Ok(jar.cookie_header(url)),
      Self::Bridge(bridge) => {
        let all = bridge
          .cookies()
          .await
          .map_err(|e| fetch::FetchError::Network(e.to_string()))?;
        Ok(cookie::format_cookie_header(&all, url))
      },
    }
  }

  async fn store_set_cookies(self, credentials: Credentials, request_url: &reqwest::Url, set_cookies: &[&str]) {
    if set_cookies.is_empty() {
      return;
    }
    let parsed = cookie::parse_set_cookie_headers(request_url, set_cookies);
    if parsed.is_empty() {
      return;
    }
    match self {
      Self::Standalone(jar) if credentials != Credentials::Omit => {
        jar.add(parsed);
      },
      Self::Bridge(bridge) => {
        let Err(batch_err) = bridge.add_cookies(parsed.clone()).await else {
          return;
        };
        tracing::warn!("context-bound request: batch addCookies failed ({batch_err}), retrying individually");
        for item in parsed {
          let name = item.name.clone();
          if let Err(e) = bridge.add_cookies(vec![item]).await {
            tracing::warn!("context-bound request: dropping Set-Cookie {name:?}: {e}");
          }
        }
      },
      Self::Standalone(_) => {},
    }
  }
}

async fn prepare_hop_headers(
  base_headers: &fetch::Headers,
  cookie_backend: CookieBackend<'_>,
  signer: Option<&crate::web_bot_auth::WebBotAuthSigner>,
  url: &reqwest::Url,
  method: &reqwest::Method,
  credentials: Credentials,
  keep_explicit_cookie: bool,
) -> Result<fetch::Headers, fetch::FetchError> {
  let mut hop_headers = base_headers.clone();
  if credentials == Credentials::Omit {
    hop_headers.remove("cookie");
  } else if !keep_explicit_cookie {
    hop_headers.remove("cookie");
    if let Some(cookie_val) = cookie_backend.cookie_header(url).await? {
      hop_headers.set("cookie", cookie_val);
    }
  }
  if let Some(signer) = signer {
    apply_web_bot_auth_headers(signer, url, method.as_str(), &mut hop_headers);
  }
  Ok(hop_headers)
}

fn rewrite_redirect_state(
  status: u16,
  from_url: &reqwest::Url,
  to_url: &reqwest::Url,
  has_signer: bool,
  method: &mut reqwest::Method,
  replay_body: &mut Option<bytes::Bytes>,
  headers: &mut fetch::Headers,
) {
  let rewrite_to_get = ((status == 301 || status == 302) && *method == reqwest::Method::POST)
    || (status == 303 && *method != reqwest::Method::GET && *method != reqwest::Method::HEAD);
  if rewrite_to_get {
    *method = reqwest::Method::GET;
    *replay_body = None;
    for name in [
      "content-encoding",
      "content-language",
      "content-length",
      "content-location",
      "content-type",
    ] {
      headers.remove(name);
    }
  }
  headers.remove("cookie");
  if has_signer {
    strip_web_bot_auth_headers(headers);
  }
  if from_url.origin() != to_url.origin() {
    headers.remove("authorization");
  }
}

fn redirect_follow_limit(redirect: RedirectMode, max_redirects: Option<u32>) -> Option<u32> {
  match redirect {
    RedirectMode::Manual | RedirectMode::Error => None,
    RedirectMode::Follow => match max_redirects {
      Some(0) => None,
      Some(n) => Some(n),
      None => Some(20),
    },
  }
}

async fn prepare_loop_body(
  body: fetch::Body,
  follow_limit: Option<u32>,
) -> Result<(Option<bytes::Bytes>, Option<fetch::Body>, bool), fetch::FetchError> {
  let body_debug = format!("{body:?}");
  let is_single_use = body_debug == "Body::Stream" || body_debug == "Body::Response";
  if follow_limit.is_none() || is_single_use {
    Ok((None, Some(body), is_single_use))
  } else if body.is_empty() {
    Ok((None, None, false))
  } else {
    Ok((Some(body.collect().await?), None, false))
  }
}

/// Unified per-hop send and redirect loop over a jar-less `ferrijs_fetch`
/// pool. Handles RFC 6265 cookie attachment and `Set-Cookie` persistence on
/// every hop (standalone jar or browser context bridge), optional RFC 9421
/// Web Bot Auth per-hop signing, and redirect/timeout budgets.
async fn send_request_loop(
  pool: &fetch::ClientPool,
  cookie_backend: CookieBackend<'_>,
  signer: Option<&crate::web_bot_auth::WebBotAuthSigner>,
  navigation_policy: Option<&crate::navigation_policy::NavigationPolicy>,
  request: fetch::Request,
) -> Result<fetch::Response, fetch::FetchError> {
  let fetch::Request {
    mut method,
    mut url,
    mut headers,
    body,
    redirect,
    credentials,
    max_redirects,
    max_retries,
    timeout,
    ignore_https_errors,
    net_guard,
    challenge,
  } = request;

  let method_str = method.to_string();
  let resolved_url = url.to_string();
  let explicit_cookie_header = headers.contains("cookie");
  let follow_limit = redirect_follow_limit(redirect, max_redirects);
  let (mut replay_body, mut single_use_body, is_single_use_body) = prepare_loop_body(body, follow_limit).await?;
  let deadline = tokio::time::Instant::now() + timeout;
  let mut hops: u32 = 0;

  loop {
    check_hop_navigation_policy(navigation_policy, &url).await?;
    let timeout_left = deadline
      .checked_duration_since(tokio::time::Instant::now())
      .filter(|d| !d.is_zero())
      .ok_or_else(|| fetch::FetchError::Timeout(format!("{method_str} {resolved_url} timed out")))?;

    let hop_headers = prepare_hop_headers(
      &headers,
      cookie_backend,
      signer,
      &url,
      &method,
      credentials,
      hops == 0 && explicit_cookie_header,
    )
    .await?;

    let hop_body = single_use_body
      .take()
      .or_else(|| replay_body.clone().map(fetch::Body::from_bytes))
      .unwrap_or_else(fetch::Body::empty);

    let hop_request = fetch::Request {
      method: method.clone(),
      url: url.clone(),
      headers: hop_headers,
      body: hop_body,
      redirect: RedirectMode::Manual,
      credentials,
      max_redirects: Some(0),
      max_retries,
      timeout: timeout_left,
      ignore_https_errors,
      net_guard: net_guard.clone(),
      challenge: challenge.clone(),
    };

    let mut response = fetch::send(pool, None, hop_request).await?;
    cookie_backend
      .store_set_cookies(credentials, &url, &response.headers.get_set_cookie())
      .await;

    let status = response.status;
    if is_redirect_status(status)
      && let Some(limit) = follow_limit
      && let Some(location) = response.headers.get_first("location")
    {
      if hops >= limit {
        return Err(fetch::FetchError::TooManyRedirects(limit));
      }
      if is_single_use_body && status != 303 {
        return Err(fetch::FetchError::RedirectRefused(format!(
          "{method_str} {resolved_url}: cannot follow a redirect for a request with a streaming body"
        )));
      }
      let next_url = url
        .join(location.trim())
        .map_err(|e| fetch::FetchError::InvalidUrl(format!("invalid redirect location {location:?}: {e}")))?;
      rewrite_redirect_state(
        status,
        &url,
        &next_url,
        signer.is_some(),
        &mut method,
        &mut replay_body,
        &mut headers,
      );
      url = next_url;
      hops += 1;
      continue;
    }

    if redirect == RedirectMode::Error && (300..400).contains(&status) {
      return Err(fetch::FetchError::RedirectRefused(format!(
        "{method_str} {resolved_url}: unexpected redirect (redirect: \"error\")"
      )));
    }
    response.redirected = hops > 0;
    response.unfollowed_redirect = redirect == RedirectMode::Manual && (300..400).contains(&status);
    return Ok(response);
  }
}

async fn check_hop_navigation_policy(
  navigation_policy: Option<&crate::navigation_policy::NavigationPolicy>,
  url: &reqwest::Url,
) -> Result<(), fetch::FetchError> {
  if let Some(policy) = navigation_policy {
    policy
      .check_url_async(url.as_str())
      .await
      .map_err(|blocked| fetch::FetchError::Network(blocked.to_string()))?;
  }
  Ok(())
}

#[cfg(test)]
mod navigation_policy_tests {
  use super::*;
  use crate::navigation_policy::NavigationPolicy;

  #[tokio::test]
  async fn http_client_enforces_navigation_policy_on_outbound_requests() {
    let policy = NavigationPolicy {
      allow_navigate: vec!["https://allowed.example.com".to_owned()],
      deny_navigate: Vec::new(),
      block_private_networks: true,
      allow_schemes: vec!["https".to_owned()],
    };
    let client = HttpClient::new(HttpClientOptions::default()).with_navigation_policy(policy);

    let err = client
      .get("http://127.0.0.1:9/secret")
      .await
      .expect_err("loopback/http request must be blocked by NavigationPolicy");
    assert!(err.to_string().contains("blocked by policy"), "unexpected error: {err}");

    let err_imds = client
      .get("https://169.254.169.254/latest/meta-data/")
      .await
      .expect_err("IMDS request must be blocked by NavigationPolicy");
    assert!(
      err_imds.to_string().contains("blocked by policy"),
      "unexpected error: {err_imds}"
    );
  }
}
