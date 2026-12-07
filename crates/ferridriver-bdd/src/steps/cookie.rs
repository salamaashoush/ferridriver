//! Cookie management step definitions using the `BrowserContext` cookie API
//! (matches Playwright's context.cookies / context.addCookies / context.clearCookies).

use crate::step::StepError;
use ferridriver::backend::CookieData;
use ferridriver_bdd_macros::{step, then, when};
use ferridriver_test::expect::expect_poll;

/// Extract the host/domain from a page URL for setting cookies.
///
/// Supports IPv4, hostnames, optional `userinfo@` and `:port`, and bracketed
/// IPv6 literals (`http://[::1]:8080/path` -> `"[::1]"`). Rejects non-HTTP(S)
/// or hostless URLs such as `about:blank` or `data:...` with a clear error.
pub(crate) fn extract_cookie_domain(url: &str) -> Result<String, StepError> {
  let (scheme, rest) = url.split_once("://").ok_or_else(|| {
    StepError::from(format!(
      "cannot set cookie on \"{url}\": navigate to an http(s) URL with a valid host first"
    ))
  })?;

  if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
    return Err(StepError::from(format!(
      "cannot set cookie on \"{url}\": unsupported scheme \"{scheme}\" (expected http or https)"
    )));
  }

  let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
  let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
  if host_port.is_empty() {
    return Err(StepError::from(format!(
      "cannot set cookie on \"{url}\": URL has no host"
    )));
  }

  if let Some(after_open) = host_port.strip_prefix('[') {
    let Some(close_idx) = after_open.find(']') else {
      return Err(StepError::from(format!(
        "cannot set cookie on \"{url}\": unclosed IPv6 host bracket"
      )));
    };
    let ipv6_inner = after_open.get(..close_idx).unwrap_or("");
    if ipv6_inner.is_empty() {
      return Err(StepError::from(format!(
        "cannot set cookie on \"{url}\": empty IPv6 host"
      )));
    }
    let after_close = after_open.get(close_idx + 1..).unwrap_or("");
    if !after_close.is_empty() && !after_close.starts_with(':') {
      return Err(StepError::from(format!(
        "cannot set cookie on \"{url}\": invalid host syntax"
      )));
    }
    Ok(format!("[{ipv6_inner}]"))
  } else {
    let host_only = host_port.split(':').next().unwrap_or("");
    if host_only.is_empty() {
      return Err(StepError::from(format!(
        "cannot set cookie on \"{url}\": URL has no host"
      )));
    }
    Ok(host_only.to_string())
  }
}

#[when("I set cookie {string} to {string}")]
async fn set_cookie(world: &mut BrowserWorld, name: String, value: String) {
  // Extract domain from current page URL so CDP/BiDi accepts the cookie.
  let url = world.page()?.url();
  let domain = extract_cookie_domain(&url)?;

  world
    .context()?
    .add_cookies(vec![CookieData {
      name,
      value,
      domain,
      path: "/".to_string(),
      secure: false,
      http_only: false,
      expires: None,
      same_site: None,
      url: None,
      partition_key: None,
    }])
    .await
    .map_err(|e| StepError::wrap("set cookie", &e))?;
}

#[when("I delete cookie {string}")]
async fn delete_cookie(world: &mut BrowserWorld, name: String) {
  world
    .context()?
    .delete_cookie(&name, None)
    .await
    .map_err(|e| StepError::wrap(format!("delete cookie \"{name}\""), &e))?;
}

#[step("I clear all cookies")]
async fn clear_cookies(world: &mut BrowserWorld) {
  world
    .context()?
    .clear_cookies()
    .await
    .map_err(|e| StepError::wrap("clear cookies", &e))?;
}

#[then("cookie {string} should exist")]
async fn cookie_should_exist(world: &mut BrowserWorld, name: String) {
  let ctx = world.context()?.clone();
  let target = name.clone();
  expect_poll(move || {
    let c = ctx.clone();
    let t = target.clone();
    async move {
      c.cookies()
        .await
        .is_ok_and(|cookies| cookies.iter().any(|cookie| cookie.name == t))
    }
  })
  .to_equal(true)
  .await
  .map_err(|_| StepError::from(format!("expected cookie \"{name}\" to exist")))?;
}

#[then("cookie {string} should have value {string}")]
async fn cookie_should_have_value(world: &mut BrowserWorld, name: String, expected: String) {
  let ctx = world.context()?.clone();
  let target = name.clone();
  expect_poll(move || {
    let c = ctx.clone();
    let t = target.clone();
    async move {
      c.cookies()
        .await
        .ok()
        .and_then(|cookies| cookies.into_iter().find(|cookie| cookie.name == t).map(|c| c.value))
    }
  })
  .to_equal(Some(expected))
  .await
  .map_err(StepError::from)?;
}
