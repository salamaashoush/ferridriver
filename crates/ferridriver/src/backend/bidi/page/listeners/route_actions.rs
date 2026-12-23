//! `BiDi` network route action execution and `continue({ url })` re-fetch.

use ferridriver_bidi_proto::browser::{DownloadBehavior, DownloadBehaviorAllowed, SetDownloadBehavior};
use ferridriver_bidi_proto::emulation::{MediaFeatures, MediaFeaturesPrefersColorScheme};
use ferridriver_bidi_proto::network::{
  BytesValue, ContinueRequest, Cookie, FailRequest, Header, ProvideResponse, SameSite, SetCookieHeader,
};
use ferridriver_types::protocol::Prepared;

use super::super::{BidiSession, CookieData, Engine, FerriError, FxHashMap, Result};

/// Execute a route action via `BiDi` network commands.
pub(in crate::backend::bidi::page) async fn execute_bidi_route_action(
  session: &BidiSession,
  request_id: &str,
  action: crate::route::RouteAction,
  orig_method: &str,
  orig_headers: &FxHashMap<String, String>,
  network: &NetworkSettings,
) {
  match action {
    crate::route::RouteAction::Fulfill(resp) => {
      let status = u16::try_from(resp.status).unwrap_or(200);
      provide(session, request_id, status, resp.effective_headers(), &resp.body).await;
    },
    crate::route::RouteAction::Continue(overrides) | crate::route::RouteAction::Fallback(overrides) => {
      if let Some(target_url) = &overrides.url {
        // Continue with a URL override. Firefox/BiDi `network.continueRequest`
        // accepts a `url` field but then aborts the request instead of
        // honoring it (verified against Firefox; Playwright sends it
        // best-effort and it is silently dropped). Implement the rewrite
        // faithfully: issue the request to the new URL ourselves — applying
        // the method/header/body overrides on top of the original request's
        // method/headers (so cookies and auth carry over) — and fulfill the
        // ORIGINAL request with that response. The page sees its own request
        // resolve to the new URL's content: `response.url` stays the original
        // and `response.redirected` is false, exactly like a native continue
        // with a rewritten URL.
        let method = overrides.method.as_deref().unwrap_or(orig_method);
        // Original headers, then apply the override headers on top.
        let mut merged: Vec<(String, String)> = orig_headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        if let Some(over) = &overrides.headers {
          merged.retain(|(k, _)| !over.iter().any(|(ok, _)| ok.eq_ignore_ascii_case(k)));
          merged.extend(over.iter().cloned());
        }
        bidi_continue_via_fetch(
          session,
          request_id,
          RouteRefetch {
            url: target_url,
            method,
            headers: &merged,
            body: overrides.post_data.as_deref(),
            network,
          },
        )
        .await;
      } else {
        // Firefox does not recompute `content-length` when `network.continueRequest`
        // overrides the body (`bidiNetworkManager.ts:333-341`). Update it on
        // the outgoing headers so the server receives the exact new payload.
        let updated_headers: Option<Vec<(String, String)>> = match (&overrides.headers, &overrides.post_data) {
          (Some(headers), Some(post_data)) => {
            let mut out = headers.clone();
            update_content_length(&mut out, post_data.len());
            Some(out)
          },
          (Some(headers), None) => Some(headers.clone()),
          (None, Some(post_data)) => {
            let mut out: Vec<(String, String)> = orig_headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            update_content_length(&mut out, post_data.len());
            Some(out)
          },
          (None, None) => None,
        };
        let headers: Option<Vec<Header>> =
          updated_headers.map(|headers| headers.into_iter().map(|(k, v)| Header::new(k, v)).collect());
        let _ = session
          .send(&ContinueRequest {
            request: request_id,
            body: overrides.post_data.as_deref().map(encoded),
            headers: headers.as_deref(),
            method: overrides.method.as_deref(),
            ..Default::default()
          })
          .await;
      }
    },
    crate::route::RouteAction::Abort(_reason) => {
      let _ = session.send(&FailRequest { request: request_id }).await;
    },
    // Chain-internal marker; never emitted as a terminal action. Fail
    // open like an unhandled route if it ever leaks.
    crate::route::RouteAction::PredicateRejected => {
      let _ = session
        .send(&ContinueRequest {
          request: request_id,
          ..Default::default()
        })
        .await;
    },
  }
}

/// Answer a blocked request in the network's place.
async fn provide(session: &BidiSession, request: &str, status: u16, headers: Vec<(String, String)>, body: &[u8]) {
  let (headers, cookies) = to_bidi_response_headers(headers);
  let answer = ProvideResponse {
    request,
    status_code: Some(status.into()),
    reason_phrase: Some(crate::route::status_text(i32::from(status))),
    headers: Some(&headers),
    cookies: (!cookies.is_empty()).then_some(cookies.as_slice()),
    body: Some(encoded(body)),
  };
  if let Err(error) = session.send(&answer).await {
    tracing::debug!("a request went away before its answer: {error}");
  }
}

fn encoded(body: &[u8]) -> BytesValue {
  BytesValue::base64(base64::engine::general_purpose::STANDARD.encode(body))
}

/// A route's `continue({ url })` as this backend re-issues it.
struct RouteRefetch<'a> {
  url: &'a str,
  method: &'a str,
  headers: &'a [(String, String)],
  body: Option<&'a [u8]>,
  network: &'a NetworkSettings,
}

/// Continue an intercepted request with a `url` override on `BiDi` by issuing
/// the request to the new URL ourselves and fulfilling the ORIGINAL request
/// with the result — Firefox's `network.continueRequest` `url` field aborts
/// rather than rewriting. The page's request resolves to the new URL's
/// content (`response.url` stays original, not a redirect). On any failure
/// the original request is continued unmodified so the page never stalls.
async fn bidi_continue_via_fetch(session: &BidiSession, request_id: &str, refetch: RouteRefetch<'_>) {
  match fetch_for_route(&refetch).await {
    Ok((status, resp_headers, resp_body)) => {
      provide(session, request_id, status, resp_headers, &resp_body).await;
    },
    Err(e) => {
      tracing::warn!("bidi route url-override fetch failed ({e}); continuing request unmodified");
      let _ = session
        .send(&ContinueRequest {
          request: request_id,
          ..Default::default()
        })
        .await;
    },
  }
}

/// Issue the HTTP request for a route `url` override, through the context's
/// proxy and with its TLS posture, as the browser would have sent it.
/// Hop-by-hop / length headers are dropped (the client sets them on the
/// request; the browser recomputes them when the fulfilled body is
/// delivered).
async fn fetch_for_route(refetch: &RouteRefetch<'_>) -> Result<(u16, Vec<(String, String)>, Vec<u8>)> {
  let headers: Vec<(String, String)> = refetch
    .headers
    .iter()
    .filter(|(k, _)| {
      !matches!(
        k.to_ascii_lowercase().as_str(),
        "host" | "content-length" | "connection" | "accept-encoding"
      )
    })
    .cloned()
    .collect();
  let client = crate::http_client::HttpClient::new(crate::http_client::HttpClientOptions {
    ignore_https_errors: refetch.network.ignore_https_errors,
    proxy: refetch.network.proxy.clone(),
    ..Default::default()
  });
  let response = client
    .fetch(refetch.url)
    .options(crate::http_client::RequestOptions {
      method: Some(refetch.method.to_string()),
      headers: Some(headers),
      data: refetch.body.map(<[u8]>::to_vec),
      fail_on_status_code: Some(false),
      ..Default::default()
    })
    .await
    .map_err(|e| FerriError::protocol("route url override", format!("request to {} failed: {e}", refetch.url)))?;

  let status = response.status();
  let resp_headers: Vec<(String, String)> = response
    .headers()
    .iter()
    .filter(|(k, _)| {
      !matches!(
        k.to_ascii_lowercase().as_str(),
        "content-length" | "transfer-encoding" | "connection" | "content-encoding"
      )
    })
    .cloned()
    .collect();
  Ok((status, resp_headers, response.body()?.to_vec()))
}

/// The proxy and TLS posture a page's context was made with.
#[derive(Debug, Clone, Default)]
pub(crate) struct NetworkSettings {
  pub(crate) proxy: Option<crate::options::ProxyConfig>,
  pub(crate) ignore_https_errors: bool,
}

/// One attempt per request and per source: a proxy's challenge and then the
/// site's for the same request are two attempts, as in Playwright's
/// `authAttemptKey`.
pub(in crate::backend::bidi::page) fn auth_attempt_key(request: &str, from_proxy: bool) -> String {
  format!("{request}:{}", if from_proxy { "proxy" } else { "server" })
}

pub(in crate::backend::bidi::page) fn forget_auth_attempts(
  attempted: &mut rustc_hash::FxHashSet<String>,
  request: &str,
) {
  attempted.remove(&auth_attempt_key(request, true));
  attempted.remove(&auth_attempt_key(request, false));
}

/// A cookie the browser keeps.
pub(in crate::backend::bidi::page) fn cookie_data(cookie: Cookie) -> CookieData {
  CookieData {
    value: cookie.value.as_sent().to_owned(),
    name: cookie.name,
    domain: cookie.domain,
    path: if cookie.path.is_empty() {
      "/".to_owned()
    } else {
      cookie.path
    },
    secure: cookie.secure,
    http_only: cookie.http_only,
    expires: cookie.expiry.map(crate::backend::common::u64_to_f64),
    same_site: match cookie.same_site {
      SameSite::Strict => Some(crate::backend::SameSite::Strict),
      SameSite::Lax => Some(crate::backend::SameSite::Lax),
      SameSite::None => Some(crate::backend::SameSite::None),
      SameSite::Default | SameSite::Unknown => None,
    },
    url: None,
    partition_key: None,
  }
}

/// The `prefers-color-scheme` feature for `emulation.setMediaFeaturesOverride`:
/// the scheme, or `null` for the browser's own appearance (which, unlike
/// leaving the feature out, also sets aside a user context's override).
/// `None` when nothing is asked of it.
pub(in crate::backend::bidi::page) fn color_scheme_feature(
  scheme: &crate::options::MediaOverride,
) -> Result<Option<MediaFeatures>> {
  use crate::options::MediaOverride;
  let preferring = |scheme| {
    Ok(Some(MediaFeatures {
      prefers_color_scheme: Some(scheme),
      ..Default::default()
    }))
  };
  match scheme {
    MediaOverride::Unchanged => Ok(None),
    MediaOverride::Disabled => preferring(None),
    MediaOverride::Set(value) if value == "light" => preferring(Some(MediaFeaturesPrefersColorScheme::Light)),
    MediaOverride::Set(value) if value == "dark" => preferring(Some(MediaFeaturesPrefersColorScheme::Dark)),
    MediaOverride::Set(value) => Err(FerriError::unsupported(format!(
      "BiDi/Firefox emulates `colorScheme` as light or dark only, not `{value}`"
    ))),
  }
}

/// The one `browser.setDownloadBehavior` command both senders use.
///
/// Firefox takes a destination folder only for the allowed case; a
/// `denied` behaviour carrying one is rejected.
pub(in crate::backend::bidi::page) fn download_behavior(
  accept_downloads: &std::sync::atomic::AtomicBool,
  downloads_subdir: &std::path::Path,
  user_context: Option<&str>,
) -> Prepared {
  let behavior = if accept_downloads.load(std::sync::atomic::Ordering::Relaxed) {
    DownloadBehavior::Allowed(DownloadBehaviorAllowed {
      destination_folder: downloads_subdir.to_string_lossy().into_owned(),
    })
  } else {
    DownloadBehavior::Denied
  };
  let user_contexts = user_context.map(|user_context| [user_context]);
  Prepared::new(&SetDownloadBehavior {
    download_behavior: Some(behavior),
    user_contexts: user_contexts.as_ref().map(<[&str; 1]>::as_slice),
  })
}

/// Update (or leave absent) `content-length` in `headers` to match a newly
/// overridden request body length. Mirrors `bidiNetworkManager.ts:334-341`.
fn update_content_length(headers: &mut [(String, String)], body_len: usize) {
  let len_str = body_len.to_string();
  for (name, value) in headers.iter_mut() {
    if name.eq_ignore_ascii_case("content-length") {
      value.clone_from(&len_str);
    }
  }
}

/// Split fulfillment/re-fetched response headers into `BiDi` `headers` and
/// `cookies` (`network.SetCookieHeader[]`), stripping `content-encoding`
/// because the body is already decoded (mirrors `bidiNetworkManager.ts:354-395`).
fn to_bidi_response_headers(headers: Vec<(String, String)>) -> (Vec<Header>, Vec<SetCookieHeader>) {
  let mut out_headers = Vec::new();
  let mut out_cookies = Vec::new();
  for (name, value) in headers {
    if name.eq_ignore_ascii_case("content-encoding") {
      continue;
    }
    if name.eq_ignore_ascii_case("set-cookie") {
      if let Some(cookie) = set_cookie_header(&value) {
        out_cookies.push(cookie);
      }
      continue;
    }
    out_headers.push(Header::new(name, value));
  }
  (out_headers, out_cookies)
}

/// A `Set-Cookie` header in parts.
fn set_cookie_header(raw: &str) -> Option<SetCookieHeader> {
  let mut parts = raw.split(';').map(str::trim);
  let (name, value) = parts.next()?.split_once('=')?;
  let name = name.trim();
  if name.is_empty() {
    return None;
  }
  let mut cookie = SetCookieHeader {
    name: name.to_owned(),
    value: BytesValue::text(value.trim()),
    ..Default::default()
  };
  for attribute in parts {
    let (key, value) = attribute.split_once('=').unwrap_or((attribute, ""));
    let value = value.trim();
    match key.trim().to_ascii_lowercase().as_str() {
      "domain" => cookie.domain = Some(value.to_owned()),
      "path" => cookie.path = Some(value.to_owned()),
      "expires" => cookie.expiry = Some(value.to_owned()),
      "max-age" => cookie.max_age = value.parse().ok(),
      "samesite" => {
        cookie.same_site = match value.to_ascii_lowercase().as_str() {
          "strict" => Some(SameSite::Strict),
          "lax" => Some(SameSite::Lax),
          "none" => Some(SameSite::None),
          _ => None,
        };
      },
      "secure" => cookie.secure = Some(true),
      "httponly" => cookie.http_only = Some(true),
      _ => {},
    }
  }
  Some(cookie)
}

#[cfg(test)]
mod tests {
  use super::set_cookie_header;
  use serde_json::json;

  #[test]
  fn a_set_cookie_header_comes_apart() {
    let cookie = set_cookie_header("id=a=b; Path=/; Max-Age=60; SameSite=Lax; Secure; HttpOnly; Priority=High");
    assert_eq!(
      serde_json::to_value(cookie).unwrap(),
      json!({
        "name": "id", "value": { "type": "string", "value": "a=b" },
        "path": "/", "maxAge": 60, "sameSite": "lax", "secure": true, "httpOnly": true,
      })
    );
    assert!(set_cookie_header("=nameless").is_none());
    assert!(set_cookie_header("no value").is_none());
  }
}
