//! Custom TLS transport (`reqwest` + `rustls`) for `HttpClient` requests
//! that carry per-origin mTLS [`ClientCertificate`]s or custom root CA
//! certificates (`caCerts`).

use std::sync::Arc;
use std::time::{Instant, SystemTime};

use ferrijs_fetch as fetch;

use super::{ContextBridge, Credentials, HttpResponse, RedirectMode, RemoteAddr, ResponseType};
use crate::error::{FerriError, Result};
use crate::options::{ClientCertificate, ProxyConfig, matching_client_certificate, reqwest_root_certificates};

/// Custom TLS settings attached to an [`super::HttpClient`].
#[derive(Debug, Clone, Default)]
pub(crate) struct TlsConfig {
  pub(crate) client_certificates: Vec<ClientCertificate>,
  pub(crate) ca_certs: Vec<String>,
}

impl TlsConfig {
  #[must_use]
  pub(crate) fn is_empty(&self) -> bool {
    self.client_certificates.is_empty() && self.ca_certs.is_empty()
  }

  /// Whether this request needs the custom TLS `reqwest` path rather than
  /// `ferrijs_fetch`'s default pool.
  #[must_use]
  pub(crate) fn applies_to(&self, url: &str) -> bool {
    !self.ca_certs.is_empty() || matching_client_certificate(&self.client_certificates, url).is_some()
  }
}

/// Eagerly validate `client_certificates` and `ca_certs` up front in
/// [`super::HttpClient::try_new`] so invalid PEMs, unreadable files, or
/// unsupported PFX/passphrase configs fail before any request runs.
pub(super) fn validate_tls_options(client_certificates: &[ClientCertificate], ca_certs: &[String]) -> Result<()> {
  for cert in client_certificates {
    let _ = cert.to_reqwest_identity()?;
  }
  if !ca_certs.is_empty() {
    let _ = reqwest_root_certificates(ca_certs)?;
  }
  Ok(())
}

/// Build a `reqwest::Client` configured with optional mTLS identity, custom
/// root CAs, proxy, redirect policy, and `ignore_https_errors`.
pub(crate) fn build_reqwest_client(
  identity: Option<reqwest::Identity>,
  root_certs: &[reqwest::Certificate],
  ignore_https_errors: bool,
  proxy: Option<&ProxyConfig>,
  redirect_policy: reqwest::redirect::Policy,
) -> Result<reqwest::Client> {
  let mut builder = reqwest::Client::builder()
    .danger_accept_invalid_certs(ignore_https_errors)
    .redirect(redirect_policy);

  for cert in root_certs {
    builder = builder.add_root_certificate(cert.clone());
  }
  if let Some(id) = identity {
    builder = builder.identity(id);
  }
  if let Some(proxy_cfg) = proxy {
    let server = proxy_cfg.server.trim();
    let written = if server.contains("://") {
      server.to_string()
    } else {
      format!("http://{server}")
    };
    let mut reqwest_proxy = reqwest::Proxy::all(&written)
      .map_err(|error| FerriError::invalid_argument("proxy", format!("{server:?}: {error}")))?;
    if let Some(username) = proxy_cfg.username.as_deref() {
      reqwest_proxy = reqwest_proxy.basic_auth(username, proxy_cfg.password.as_deref().unwrap_or_default());
    }
    if let Some(bypass) = proxy_cfg.bypass.as_deref() {
      let cleaned: Vec<&str> = bypass.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
      if !cleaned.is_empty() {
        reqwest_proxy = reqwest_proxy.no_proxy(reqwest::NoProxy::from_string(&cleaned.join(",")));
      }
    }
    builder = builder.proxy(reqwest_proxy);
  }

  builder
    .build()
    .map_err(|error| FerriError::backend(format!("failed to build TLS HTTP client: {error}")))
}

fn redirect_policy_for(mode: RedirectMode, max_redirects: Option<u32>) -> reqwest::redirect::Policy {
  match mode {
    RedirectMode::Follow => {
      let limit = usize::try_from(max_redirects.unwrap_or(20)).unwrap_or(usize::MAX);
      if limit == 0 {
        reqwest::redirect::Policy::none()
      } else {
        reqwest::redirect::Policy::limited(limit)
      }
    },
    RedirectMode::Manual | RedirectMode::Error => reqwest::redirect::Policy::none(),
  }
}

fn is_redirect_status(status: u16) -> bool {
  matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Send a prepared [`fetch::Request`] over a `reqwest` (`rustls`) client
/// configured with any matching [`ClientCertificate`] and `ca_certs`.
pub(super) async fn send_custom_tls(
  request: fetch::Request,
  tls: &TlsConfig,
  proxy: Option<&ProxyConfig>,
  standalone_pool: Option<&fetch::ClientPool>,
  bridge: Option<&Arc<dyn ContextBridge>>,
  auth_header_for_401: Option<String>,
) -> Result<HttpResponse> {
  if let Some(guard) = &request.net_guard {
    fetch::check_url(&request.url, guard)
      .map_err(|error| FerriError::backend(fetch::FetchError::from(error).to_string()))?;
  }

  let identity = matching_client_certificate(&tls.client_certificates, request.url.as_str())
    .map(ClientCertificate::to_reqwest_identity)
    .transpose()?;
  let root_certs = if tls.ca_certs.is_empty() {
    Vec::new()
  } else {
    reqwest_root_certificates(&tls.ca_certs)?
  };

  let policy = redirect_policy_for(request.redirect, request.max_redirects);
  let client = build_reqwest_client(identity, &root_certs, request.ignore_https_errors, proxy, policy)?;

  let mut headers = request.headers;
  attach_cookies(&request.url, request.credentials, &mut headers, standalone_pool, bridge).await;

  let body_bytes = request
    .body
    .collect()
    .await
    .map_err(|error| FerriError::backend(error.to_string()))?;

  let start_time = SystemTime::now();
  let start_instant = Instant::now();
  let original_url = request.url.clone();

  let mut response = dispatch_once(
    &client,
    request.method.clone(),
    request.url.clone(),
    &headers,
    body_bytes.clone(),
    request.timeout,
  )
  .await?;

  if response.status().as_u16() == 401
    && let Some(authorization) = auth_header_for_401
  {
    headers.set("authorization", authorization);
    response = dispatch_once(
      &client,
      request.method,
      request.url,
      &headers,
      body_bytes,
      request.timeout,
    )
    .await?;
  }

  buffer_reqwest_response(response, original_url, request.redirect, start_time, start_instant).await
}

async fn attach_cookies(
  url: &reqwest::Url,
  credentials: Credentials,
  headers: &mut fetch::Headers,
  standalone_pool: Option<&fetch::ClientPool>,
  bridge: Option<&Arc<dyn ContextBridge>>,
) {
  let has_cookie_header = headers
    .entries()
    .iter()
    .any(|(name, _)| name.eq_ignore_ascii_case("cookie"));
  if credentials != Credentials::Omit && !has_cookie_header {
    let cookies = load_cookies_for_url(url, standalone_pool, bridge).await;
    if !cookies.is_empty() {
      let header_val = cookies
        .iter()
        .map(|c| format!("{}={}", c.name, c.value))
        .collect::<Vec<_>>()
        .join("; ");
      headers.set("cookie", header_val);
    }
  }
}

async fn buffer_reqwest_response(
  response: reqwest::Response,
  original_url: reqwest::Url,
  redirect_mode: RedirectMode,
  start_time: SystemTime,
  start_instant: Instant,
) -> Result<HttpResponse> {
  let response_start = start_instant.elapsed();
  let status_code = response.status().as_u16();
  let status_text = response.status().canonical_reason().unwrap_or_default().to_string();
  let final_url = response.url().clone();
  let redirected = final_url != original_url;
  let has_location = response.headers().contains_key(reqwest::header::LOCATION);
  let unfollowed_redirect = is_redirect_status(status_code) && has_location && !redirected;

  if redirect_mode == RedirectMode::Error && unfollowed_redirect {
    return Err(FerriError::backend(format!(
      "unexpected redirect ({status_code}) for {final_url}"
    )));
  }

  let server_addr = response.remote_addr().map(|addr| RemoteAddr {
    ip_address: addr.ip().to_string(),
    port: addr.port(),
  });

  let header_pairs: Vec<(String, String)> = response
    .headers()
    .iter()
    .map(|(name, value)| {
      (
        name.as_str().to_string(),
        String::from_utf8_lossy(value.as_bytes()).into_owned(),
      )
    })
    .collect();
  let response_headers = fetch::Headers::from_pairs(header_pairs);

  let resp_body = response
    .bytes()
    .await
    .map_err(|error| FerriError::backend(format!("failed to read HTTP response body: {error}")))?;

  let timing = super::response::resource_timing(
    &fetch::Timing {
      start_time,
      dns_end: None,
      connect_end: None,
      response_start,
    },
    SystemTime::now(),
  );

  Ok(HttpResponse {
    status_code,
    status_text,
    response_url: final_url.to_string(),
    response_headers,
    body_bytes: resp_body,
    server_addr,
    redirected,
    unfollowed_redirect,
    response_type: ResponseType::Basic,
    timing,
    peer_certificate: None,
    disposed: false,
  })
}

async fn dispatch_once(
  client: &reqwest::Client,
  method: reqwest::Method,
  url: reqwest::Url,
  headers: &fetch::Headers,
  body: bytes::Bytes,
  timeout: std::time::Duration,
) -> Result<reqwest::Response> {
  let mut req = client.request(method, url).timeout(timeout);
  for (name, value) in headers.entries() {
    req = req.header(name.as_str(), value.as_str());
  }
  if !body.is_empty() {
    req = req.body(body);
  }
  req.send().await.map_err(|error| FerriError::backend(error.to_string()))
}

async fn load_cookies_for_url(
  url: &reqwest::Url,
  standalone_pool: Option<&fetch::ClientPool>,
  bridge: Option<&Arc<dyn ContextBridge>>,
) -> Vec<crate::backend::CookieData> {
  let all = if let Some(bridge) = bridge {
    bridge.cookies().await.unwrap_or_default()
  } else if let Some(pool) = standalone_pool {
    pool.jar().map_or_default(|jar| jar.all())
  } else {
    Vec::new()
  };
  all
    .into_iter()
    .filter(|cookie| fetch::cookie::cookie_matches_url(cookie, url))
    .collect()
}
