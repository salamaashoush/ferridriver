//! What went wrong on a page shortly before a pin: errors, console messages and failed requests.

use std::time::{SystemTime, UNIX_EPOCH};

use ferridriver::observed::ObservedFilter;
use ferridriver::page::Page;
use url::Url;

use super::clip;
use super::redaction::{redact_inline_secrets, redact_url_secrets};
use crate::types::{CausalConsoleError, CausalContext, CausalNetworkFailure};

/// Default lookback window for [`collect_causal_context`] (10 seconds).
const DEFAULT_CAUSAL_WINDOW_MS: u64 = 10_000;

/// Maximum causal entries emitted per category.
const MAX_CAUSAL_ITEMS: usize = 20;

/// Longest console message or URL attached as causal context.
const MAX_CAUSAL_TEXT_CHARS: usize = 2_000;

/// Static asset URL extensions ignored as noise in [`collect_causal_context`].
const STATIC_NOISE_EXTENSIONS: &[&str] = &[
  ".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".ico", ".avif", ".bmp", ".woff", ".woff2", ".ttf", ".otf", ".eot",
  ".css", ".map", ".mp4", ".webm", ".mp3", ".wav", ".ogg",
];

/// Static browser resource types ignored as noise in [`collect_causal_context`].
const STATIC_NOISE_RESOURCE_TYPES: &[&str] = &[
  "image",
  "font",
  "stylesheet",
  "media",
  "manifest",
  "ping",
  "preflight",
  "cspviolationreport",
];

/// Third-party analytics host suffixes filtered from causal network failures.
const ANALYTICS_NOISE_HOSTS: &[&str] = &[
  "google-analytics.com",
  "analytics.google.com",
  "googletagmanager.com",
  "doubleclick.net",
  "segment.io",
  "mixpanel.com",
  "amplitude.com",
  "hotjar.com",
  "fullstory.com",
  "sentry.io",
  "datadoghq.com",
  "clarity.ms",
  "posthog.com",
  "plausible.io",
  "cloudflareinsights.com",
];

/// Collect recent failed (`status >= 400` or network failure) XHR/fetch/GraphQL requests
/// and recent `console.error` / `pageerror` entries from the last `window_ms` milliseconds
/// (defaulting to 10s when `window_ms == 0`).
///
/// Query strings, URL userinfo, and inline credentials are strictly redacted, and static
/// asset / analytics noise is filtered out.
pub async fn collect_causal_context(page: &Page, window_ms: u64) -> CausalContext {
  let effective_window = if window_ms == 0 {
    DEFAULT_CAUSAL_WINDOW_MS
  } else {
    window_ms
  };
  let now_ms = current_epoch_ms();
  let cutoff_ms = now_ms.saturating_sub(effective_window);

  // 1. Recent failed API / XHR / fetch / GraphQL requests.
  let mut failed_requests = Vec::new();
  for req in page.requests() {
    let timing = req.timing();
    let ended_ms = timing.start_time + timing.response_end.max(timing.response_start).max(0.0);
    if timing.start_time > 0.0 && float_ms_to_u64(ended_ms) < cutoff_ms {
      continue;
    }

    let raw_url = req.url();
    let res_type = req.resource_type();
    if is_static_noise_request(raw_url, Some(res_type)) {
      continue;
    }

    let failure_text = req.failure();
    let response_status = req
      .existing_response()
      .await
      .and_then(|resp| u16::try_from(resp.status()).ok());

    let is_failed = failure_text.is_some() || response_status.is_some_and(|s| s >= 400);
    if !is_failed {
      continue;
    }

    failed_requests.push(CausalNetworkFailure {
      method: req.method().to_ascii_uppercase(),
      url: clip(&redact_url_secrets(raw_url), MAX_CAUSAL_TEXT_CHARS).into_owned(),
      status: response_status.unwrap_or(0),
      resource_type: (!res_type.is_empty()).then(|| res_type.to_owned()),
      failure_text: failure_text.map(|t| redact_inline_secrets(&t)),
    });
  }

  if failed_requests.len() > MAX_CAUSAL_ITEMS {
    let drain_count = failed_requests.len() - MAX_CAUSAL_ITEMS;
    failed_requests.drain(..drain_count);
  }

  // 2. Recent `console.error` and uncaught `pageerror` entries.
  let mut console_errors = Vec::new();
  for msg in page.console_messages(ObservedFilter::SinceNavigation) {
    let kind = msg.type_str();
    if kind != "error" && kind != "assert" {
      continue;
    }
    let ts = msg.timestamp();
    if ts > 0 && ts < cutoff_ms {
      continue;
    }
    let loc = msg.location();
    let url = (!loc.url.is_empty()).then(|| clip(&redact_url_secrets(&loc.url), MAX_CAUSAL_TEXT_CHARS).into_owned());
    let line = (loc.line_number > 0).then_some(loc.line_number);
    console_errors.push(CausalConsoleError {
      kind: format!("console.{kind}"),
      text: redact_inline_secrets(&clip(msg.text(), MAX_CAUSAL_TEXT_CHARS)),
      url,
      line,
    });
  }

  for err in page.page_errors(ObservedFilter::SinceNavigation) {
    let details = err.error();
    let raw_text = if details.name.is_empty() {
      details.message.clone()
    } else if details.message.is_empty() {
      details.name.clone()
    } else {
      format!("{}: {}", details.name, details.message)
    };
    let loc = err.location();
    let url = (!loc.url.is_empty()).then(|| clip(&redact_url_secrets(&loc.url), MAX_CAUSAL_TEXT_CHARS).into_owned());
    let line = (loc.line_number > 0).then_some(loc.line_number);
    console_errors.push(CausalConsoleError {
      kind: "pageerror".to_owned(),
      text: redact_inline_secrets(&clip(&raw_text, MAX_CAUSAL_TEXT_CHARS)),
      url,
      line,
    });
  }

  if console_errors.len() > MAX_CAUSAL_ITEMS {
    let drain_count = console_errors.len() - MAX_CAUSAL_ITEMS;
    console_errors.drain(..drain_count);
  }

  CausalContext {
    failed_requests,
    console_errors,
  }
}

/// Returns `true` when a failed request URL/resource type is static asset or analytics noise.
#[must_use]
pub fn is_static_noise_request(raw_url: &str, resource_type: Option<&str>) -> bool {
  if let Some(rt) = resource_type {
    let lower = rt.to_ascii_lowercase();
    if STATIC_NOISE_RESOURCE_TYPES.contains(&lower.as_str()) {
      return true;
    }
    if matches!(lower.as_str(), "xhr" | "fetch") {
      // Still drop analytics endpoints even if sent via fetch/XHR.
      return is_analytics_url(raw_url);
    }
  }

  let Ok(parsed) = Url::parse(raw_url.trim()) else {
    return true;
  };
  if !matches!(parsed.scheme(), "http" | "https") {
    return true;
  }
  if is_analytics_url(raw_url) {
    return true;
  }
  let path_lower = parsed.path().to_ascii_lowercase();
  STATIC_NOISE_EXTENSIONS.iter().any(|ext| path_lower.ends_with(ext))
}

fn is_analytics_url(raw_url: &str) -> bool {
  let Ok(parsed) = Url::parse(raw_url.trim()) else {
    return false;
  };
  let Some(host) = parsed.host_str() else {
    return false;
  };
  let host_lower = host.to_ascii_lowercase();
  ANALYTICS_NOISE_HOSTS.iter().any(|suffix| {
    host_lower == *suffix
      || host_lower
        .strip_suffix(suffix)
        .is_some_and(|prefix| prefix.ends_with('.'))
  })
}

fn current_epoch_ms() -> u64 {
  let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
  u64::try_from(dur.as_millis()).unwrap_or(u64::MAX)
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "non-negative epoch millisecond timestamps fit safely in u64 after clamping"
)]
pub(super) fn float_ms_to_u64(ms: f64) -> u64 {
  if !ms.is_finite() || ms <= 0.0 {
    return 0;
  }
  ms.trunc() as u64
}
