//! Gathers what the page quality audits look at from a live page.

use ferridriver::error::Result;
use ferridriver::page::Page;

pub(crate) async fn check_page_quality_impl(
  page: &Page,
  options: crate::PageQualityOptions,
) -> Result<crate::PageQualityReport> {
  let needs_robots = options.needs_robots_txt();
  let tracked_url = if needs_robots { page.url() } else { String::new() };
  let prefetched_robots_url = if needs_robots {
    crate::robots_txt_url(&tracked_url)
  } else {
    None
  };

  let wants_console_errors = options.wants("errors-in-console");
  let wants_https = options.wants("is-on-https");

  // Snapshot observed console errors, uncaught exceptions, and network
  // requests *before* running our own `/robots.txt` probe so a 404 on
  // `/robots.txt` is never attributed to the page under test.
  let pre_requests = if wants_console_errors || wants_https {
    page.requests()
  } else {
    Vec::new()
  };
  let pre_console_messages = if wants_console_errors {
    page.console_messages(ferridriver::observed::ObservedFilter::SinceNavigation)
  } else {
    Vec::new()
  };
  let pre_page_errors = if wants_console_errors {
    page.page_errors(ferridriver::observed::ObservedFilter::SinceNavigation)
  } else {
    Vec::new()
  };

  // Run `/robots.txt` fetch concurrently with DOM gathering when needed so
  // the extra origin request does not add a serial round-trip.
  let gather_fut = page.evaluate_serialized(
    crate::gather_source(),
    ferridriver::protocol::SerializedArgument::default(),
    Some(true),
  );
  let robots_fut = async {
    if prefetched_robots_url.is_some() {
      fetch_robots_txt(page, &tracked_url).await
    } else {
      None
    }
  };
  let (gather_result, mut robots_txt) = tokio::join!(gather_fut, robots_fut);

  let value = gather_result?;
  // A JSON string rather than a structure, for the reason the
  // accessibility audit does the same: each backend re-serialises a
  // returned object through its own remote-value format.
  let payload = value
    .as_str()
    .ok_or_else(|| ferridriver::error::FerriError::backend("page audit gatherer returned a non-string result"))?;
  let mut artifacts = crate::parse_artifacts(payload)?;

  if options.needs_main_document() {
    artifacts.main_document = main_document(page, &artifacts.url).await;
  }
  if needs_robots {
    let actual_robots_url = crate::robots_txt_url(&artifacts.url);
    if actual_robots_url != prefetched_robots_url {
      robots_txt = if actual_robots_url.is_some() {
        fetch_robots_txt(page, &artifacts.url).await
      } else {
        None
      };
    }
    artifacts.robots_txt = robots_txt;
  }

  if wants_console_errors || wants_https {
    let main_frame_id = page.main_frame().id().to_owned();
    let nav_requests = requests_since_navigation(&pre_requests, &main_frame_id, &artifacts.url);
    populate_observed_quality_artifacts(
      &mut artifacts,
      nav_requests,
      &pre_console_messages,
      &pre_page_errors,
      wants_console_errors,
      wants_https,
    )
    .await;
  }

  Ok(crate::run_with_options(&artifacts, &options))
}

/// The response that produced the document now at `url`.
///
/// Lighthouse's rule, from `core/computed/main-resource.js`: the LAST
/// navigation request whose URL matches the document's once fragments
/// are dropped. Taking the last is what makes `location.reload()`
/// resolve to the response on screen rather than the evicted first
/// one, and matching on the FINAL URL is what steps over a redirect
/// chain, whose hops each carry a different one.
///
/// When an SPA calls `history.pushState` after loading, the current
/// `document.location.href` no longer equals the initial document request
/// URL; falling back to the most recent same-origin navigation request for
/// this page preserves status code and security/SEO headers across client
/// route transitions.
///
/// `is_navigation_request` stands in for Lighthouse's
/// `resourceType === 'Document'` filter: `BiDi` infers a resource
/// type from the initiator and would answer differently there, while
/// the navigation flag is set from the protocol's own signal on every
/// backend.
async fn main_document(page: &Page, url: &str) -> Option<crate::MainDocument> {
  let guid = page.inner().page_guid();
  if let Some(ctx) = page.context()
    && let Some(doc) = main_document_from_requests(&ctx.logged_requests().await, &guid, url, true).await
  {
    return Some(doc);
  }
  let page_requests = page.requests();
  main_document_from_requests(&page_requests, &guid, url, false).await
}

/// Fetch `/robots.txt` for the document's origin, from the page.
///
/// Lighthouse fetches it over `Network.loadNetworkResource`, which is
/// Chromium-only; the file is always same-origin with the document,
/// so an in-page `fetch` reaches it on every backend with the same
/// cookies and the same 2s budget. A body is kept only for a 2xx,
/// which is what stops a 404 page's HTML being parsed as rules.
///
/// Every failure answers `None`, meaning "no rules", because that is
/// what a site without a `robots.txt` means and what Lighthouse's own
/// gatherer returns when the fetch throws.
async fn fetch_robots_txt(page: &Page, document_url: &str) -> Option<crate::RobotsTxt> {
  let robots_url = crate::robots_txt_url(document_url)?;
  let source = format!(
    r"
(async () => {{
const url = {url};
const deadline = new Promise(resolve => setTimeout(() => resolve(null), 2000));
const fetched = (async () => {{
  const response = await fetch(url, {{ cache: 'no-store', credentials: 'include' }});
  const status = response.status;
  const content = status >= 200 && status <= 299 ? await response.text() : null;
  return {{ status, content }};
}})().catch(() => ({{ status: null, content: null }}));
return JSON.stringify(await Promise.race([fetched, deadline]) ?? {{ status: null, content: null }});
}})
",
    url = serde_json::to_string(&robots_url).ok()?
  );
  let value = page
    .evaluate_serialized(
      &source,
      ferridriver::protocol::SerializedArgument::default(),
      Some(true),
    )
    .await
    .ok()?;
  serde_json::from_str(value.as_str()?).ok()
}

/// Lighthouse's `UrlUtils.equalWithExcludedFragments`: a request URL
/// never carries a fragment and `document.location.href` may, so the
/// two are compared with both dropped.
fn same_document_url(request_url: &str, document_url: &str) -> bool {
  let strip = |url: &str| {
    url::Url::parse(url).ok().map(|mut url| {
      url.set_fragment(None);
      url
    })
  };
  match (strip(request_url), strip(document_url)) {
    (Some(a), Some(b)) => a == b,
    _ => false,
  }
}

fn same_origin(a: &str, b: &str) -> bool {
  match (url::Url::parse(a), url::Url::parse(b)) {
    (Ok(ua), Ok(ub)) => ua.origin().is_tuple() && ua.origin() == ub.origin(),
    _ => false,
  }
}

async fn main_document_from_requests(
  requests: &[ferridriver::network::Request],
  page_guid: &str,
  url: &str,
  filter_by_guid: bool,
) -> Option<crate::MainDocument> {
  let matches_page = |request: &ferridriver::network::Request| {
    request.is_navigation_request()
      && request.failure().is_none()
      && (!filter_by_guid || request.page_guid() == Some(page_guid))
  };

  // Pass 1: exact document URL match (fragments excluded), newest first.
  for request in requests.iter().rev() {
    if !matches_page(request) || !same_document_url(request.url(), url) {
      continue;
    }
    let Some(response) = request.existing_response().await else {
      continue;
    };
    return Some(crate::MainDocument {
      url: response.url().to_string(),
      status_code: response.status().into(),
      response_headers: response.headers_array().await,
    });
  }

  // Pass 2: SPA `history.pushState` fallback — match the most recent
  // same-origin navigation request for this page.
  for request in requests.iter().rev() {
    if !matches_page(request) || !same_origin(request.url(), url) {
      continue;
    }
    let Some(response) = request.existing_response().await else {
      continue;
    };
    return Some(crate::MainDocument {
      url: response.url().to_string(),
      status_code: response.status().into(),
      response_headers: response.headers_array().await,
    });
  }

  None
}

async fn populate_observed_quality_artifacts(
  artifacts: &mut crate::Artifacts,
  nav_requests: &[ferridriver::network::Request],
  console_messages: &[ferridriver::console_message::ConsoleMessage],
  page_errors: &[ferridriver::web_error::WebError],
  wants_console_errors: bool,
  wants_https: bool,
) {
  if wants_console_errors {
    for msg in console_messages {
      if msg.type_str() == "error" {
        artifacts.console_errors.push(crate::ConsoleErrorArtifact {
          message: msg.text().to_string(),
          source: "console-api".into(),
          url: msg.location().url.clone(),
        });
      }
    }
    for err in page_errors {
      let details = err.error();
      let message = match (details.name.is_empty(), details.message.is_empty()) {
        (false, false) => format!("{}: {}", details.name, details.message),
        (true, false) => details.message.clone(),
        (false, true) => details.name.clone(),
        (true, true) => "Uncaught error".to_string(),
      };
      artifacts.console_errors.push(crate::ConsoleErrorArtifact {
        message,
        source: "exception".into(),
        url: err.location().url.clone(),
      });
    }
    for req in nav_requests {
      if let Some(resp) = req.existing_response().await
        && resp.status() >= 400
      {
        let status = resp.status();
        let status_text = resp.status_text();
        let message = if status_text.is_empty() {
          format!("Failed to load resource: the server responded with a status of {status}")
        } else {
          format!("Failed to load resource: the server responded with a status of {status} ({status_text})")
        };
        artifacts.console_errors.push(crate::ConsoleErrorArtifact {
          message,
          source: "network".into(),
          url: resp.url().to_string(),
        });
      }
    }
  }

  if wants_https {
    for req in nav_requests {
      if !req.is_navigation_request() && !req.url().is_empty() {
        artifacts.subresource_urls.push(req.url().to_string());
      }
    }
  }
}

/// Slice `requests` from the most recent main-frame navigation matching the
/// current document (exact URL or same-origin SPA fallback) onwards, so prior
/// navigations on the same tab do not leak stale 4xx/5xx responses or insecure
/// URLs into `errors-in-console` or `is-on-https`.
fn requests_since_navigation<'a>(
  requests: &'a [ferridriver::network::Request],
  main_frame_id: &str,
  document_url: &str,
) -> &'a [ferridriver::network::Request] {
  let start = requests
    .iter()
    .rposition(|req| {
      req.is_navigation_request()
        && req.frame_id().is_none_or(|f| f == main_frame_id)
        && (same_document_url(req.url(), document_url) || same_origin(req.url(), document_url))
    })
    .or_else(|| {
      requests
        .iter()
        .rposition(|req| req.is_navigation_request() && req.frame_id().is_none_or(|f| f == main_frame_id))
    });
  match start {
    Some(idx) => &requests[idx..],
    None => requests,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use ferridriver::network::{Headers, Request, RequestInit, ResourceType, Response, ResponseInit};

  async fn make_request(
    id: &str,
    url: &str,
    is_nav: bool,
    page_guid: Option<&str>,
    frame_id: Option<&str>,
    status: i64,
  ) -> Request {
    let req = Request::new(RequestInit {
      id: id.into(),
      url: url.into(),
      method: "GET".into(),
      resource_type: if is_nav {
        ResourceType::Document
      } else {
        ResourceType::Script
      },
      is_navigation_request: is_nav,
      post_data: None,
      headers: Headers::default(),
      frame_id: frame_id.map(str::to_string),
      page_guid: page_guid.map(str::to_string),
      redirected_from: None,
      timing: None,
      raw_headers_fn: None,
    });
    let resp = Response::new(ResponseInit {
      request: req.clone(),
      url: url.into(),
      status,
      status_text: "OK".into(),
      headers: Headers::default(),
      from_service_worker: false,
      remote_addr: None,
      security_details: None,
      http_version: None,
      body_fn: None,
      raw_headers_fn: None,
    });
    req.set_response(&resp).await;
    req
  }

  #[tokio::test]
  async fn main_document_falls_back_to_same_origin_navigation_for_spa_pushstate() {
    let r1 = make_request("1", "https://other.example/", true, Some("p1"), Some("f1"), 200).await;
    let r2 = make_request("2", "https://app.example/", true, Some("p1"), Some("f1"), 200).await;
    let r3 = make_request("3", "https://app.example/bundle.js", false, Some("p1"), Some("f1"), 200).await;
    let r4 = make_request("4", "https://app.example/other-tab", true, Some("p2"), Some("f2"), 404).await;
    let log = vec![r1, r2, r3, r4];

    // After client-side `history.pushState({}, '', '/dashboard')`, no exact
    // navigation request exists for `/dashboard`, so same-origin fallback
    // recovers `https://app.example/` for page `p1` (ignoring `p2`).
    let doc = main_document_from_requests(&log, "p1", "https://app.example/dashboard", true).await;
    assert!(doc.is_some());
    let Some(doc) = doc else { return };
    assert_eq!(doc.url, "https://app.example/");
    assert_eq!(doc.status_code, 200);

    // Cross-origin URL should not match `app.example`.
    let none_doc = main_document_from_requests(&log, "p1", "https://third.example/page", true).await;
    assert!(none_doc.is_none());
  }

  #[tokio::test]
  async fn requests_since_navigation_slices_to_latest_main_frame_nav() {
    let old_nav = make_request("1", "http://old.example/", true, Some("p1"), Some("f1"), 404).await;
    let old_sub = make_request("2", "http://old.example/a.js", false, Some("p1"), Some("f1"), 500).await;
    let cur_nav = make_request("3", "https://app.example/", true, Some("p1"), Some("f1"), 200).await;
    let cur_sub = make_request("4", "https://app.example/main.js", false, Some("p1"), Some("f1"), 200).await;
    let all = vec![old_nav, old_sub, cur_nav, cur_sub];

    let sliced = requests_since_navigation(&all, "f1", "https://app.example/route");
    assert_eq!(sliced.len(), 2);
    assert_eq!(sliced[0].url(), "https://app.example/");
    assert_eq!(sliced[1].url(), "https://app.example/main.js");
  }
}
