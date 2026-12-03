//! Static assets served with a cache lifetime too short to be worth it.
//!
//! Mirrors devtools-frontend `insights/Cache.ts`.

use crate::handlers::network::NetworkRequest;
use crate::insights::{Check, Insight, Item, Severity};
use crate::units::count_to_f64;

/// Above this hit probability the lifetime is already long enough that
/// lengthening it buys nothing.
const IGNORE_THRESHOLD_IN_PERCENT: f64 = 0.925;

/// Only these statuses describe a body worth storing.
const CACHEABLE_STATUS_CODES: [i64; 3] = [200, 203, 206];

/// Resource types whose bytes do not change between visits.
const STATIC_RESOURCE_TYPES: [&str; 5] = ["Font", "Image", "Media", "Script", "Stylesheet"];

/// Schemes that never touch the network, so caching is meaningless.
const NON_NETWORK_SCHEMES: [&str; 6] = ["blob", "data", "intent", "file", "filesystem", "chrome-extension"];

const SECONDS_PER_DAY: f64 = 86_400.0;

#[must_use]
pub fn run(requests: &[NetworkRequest], lantern: Option<&crate::lantern::Context>) -> Insight {
  let mut items = Vec::new();
  let mut wasted_total = 0.0;

  for request in requests {
    if request.response_headers.is_empty() || !is_cacheable(request) {
      continue;
    }
    let cache_control = request.header("cache-control").unwrap_or_default();
    let directives = parse_cache_control(cache_control);

    // A response that deliberately opts out is not a finding.
    if caching_disabled(request, &directives) {
      continue;
    }

    let ttl = match cache_lifetime_seconds(request, &directives) {
      // A present but non-positive lifetime is an explicit "do not
      // store", same as opting out.
      Some(t) if t <= 0.0 || !t.is_finite() => continue,
      Some(t) => t,
      None => 0.0,
    };
    // A month or more is already as good as permanent.
    if ttl / SECONDS_PER_DAY >= 30.0 {
      continue;
    }
    let hit_probability = cache_hit_probability(ttl);
    if hit_probability > IGNORE_THRESHOLD_IN_PERCENT {
      continue;
    }

    let wasted = (1.0 - hit_probability) * count_to_f64(request.encoded_data_length);
    wasted_total += wasted;
    let mut item = Item::new(request.url.clone(), wasted, "bytes")
      .with_url(request.url.clone())
      .with_wasted_bytes(wasted);
    if let Some(ctx) = lantern {
      let ms = crate::lantern::wasted_ms_from_bytes(wasted, ctx.network_analysis());
      if ms > 0.0 {
        item = item.with_wasted_ms(ms);
      }
    }
    items.push(item);
  }

  items.sort_by(|a, b| b.value.total_cmp(&a.value));
  let passed = items.is_empty();
  let wasted_by_url: rustc_hash::FxHashMap<&str, f64> =
    items.iter().map(|item| (item.label.as_str(), item.value)).collect();
  let mut metrics = vec![("wastedBytes".into(), wasted_total)];
  crate::insights::push_byte_savings(&mut metrics, lantern, &wasted_by_url);

  Insight {
    key: "Cache".into(),
    title: "Use efficient cache lifetimes".into(),
    description: "A long cache lifetime can speed up repeat visits to your page.".into(),
    severity: if passed { Severity::Pass } else { Severity::Fail },
    checks: vec![Check {
      name: "usesLongCacheLifetimes".into(),
      passed,
      detail: if passed {
        "All static assets have an efficient cache lifetime".into()
      } else {
        format!(
          "{} static assets could be cached longer (~{:.0} KB re-fetched)",
          items.len(),
          wasted_total / 1024.0
        )
      },
    }],
    metrics,
    items,
  }
}

fn is_cacheable(request: &NetworkRequest) -> bool {
  if NON_NETWORK_SCHEMES.contains(&request.protocol.as_str()) {
    return false;
  }
  CACHEABLE_STATUS_CODES.contains(&request.status_code)
    && STATIC_RESOURCE_TYPES.contains(&request.resource_type.as_str())
}

/// `no-store`, `no-cache` and `must-revalidate` all mean the response is
/// not meant to be reused, and a `pragma: no-cache` does the same on
/// HTTP/1.0 responses that set no `cache-control` at all.
fn caching_disabled(request: &NetworkRequest, directives: &CacheControl) -> bool {
  if request.header("cache-control").is_none()
    && request
      .header("pragma")
      .is_some_and(|p| p.to_ascii_lowercase().contains("no-cache"))
  {
    return true;
  }
  directives.forbids_reuse
}

/// `max-age` when present, otherwise the TTL implied by `Expires` against
/// the response `Date` header (or Unix-epoch `start_time` / 0 fallback).
///
/// An unparseable `Expires` counts as already expired (`0.0`), which is how
/// browsers treat it per RFC 9111 §5.3.
fn cache_lifetime_seconds(request: &NetworkRequest, directives: &CacheControl) -> Option<f64> {
  if let Some(max_age) = directives.max_age {
    return Some(max_age);
  }
  let expires_raw = request.header("expires")?;
  let Some(expires_epoch) = parse_http_date(expires_raw) else {
    return Some(0.0);
  };
  let date_epoch = request.header("date").and_then(parse_http_date).unwrap_or_else(|| {
    // Only use `start_time` if it is on a Unix-epoch scale (post-2000);
    // Chrome trace timestamps are usually monotonic uptime microseconds.
    let start_secs = crate::units::micros_to_ms(request.start_time) / 1000.0;
    if start_secs > 946_684_800.0 { start_secs } else { 0.0 }
  });
  Some((expires_epoch - date_epoch).max(0.0))
}

/// Parse an HTTP-date (RFC 9110 §5.6.7: IMF-fixdate / RFC 1123, RFC 850,
/// or ANSI C `asctime()`) into Unix epoch seconds.
#[must_use]
pub fn parse_http_date(input: &str) -> Option<f64> {
  let tokens: Vec<&str> = input.split_whitespace().collect();
  let (year, month, day, time_str) = match tokens.as_slice() {
    // RFC 850: `Sunday, 06-Nov-94 08:49:37 GMT`
    [weekday, date_s, time_s, ..] if weekday.ends_with(',') && date_s.contains('-') => {
      let mut parts = date_s.split('-');
      let day: u32 = parts.next()?.parse().ok()?;
      let month = parse_month(parts.next()?)?;
      let year = parse_year(parts.next()?)?;
      if parts.next().is_some() {
        return None;
      }
      (year, month, day, *time_s)
    },
    // IMF-fixdate / RFC 1123: `Sun, 06 Nov 1994 08:49:37 GMT`
    [weekday, day_s, mon_s, year_s, time_s, ..] if weekday.ends_with(',') => {
      let day: u32 = day_s.parse().ok()?;
      let month = parse_month(mon_s)?;
      let year = parse_year(year_s)?;
      (year, month, day, *time_s)
    },
    // ANSI C `asctime()`: `Sun Nov  6 08:49:37 1994`
    [_weekday, mon_s, day_s, time_s, year_s] => {
      let month = parse_month(mon_s)?;
      let day: u32 = day_s.parse().ok()?;
      let year = parse_year(year_s)?;
      (year, month, day, *time_s)
    },
    _ => return None,
  };

  let mut hms = time_str.split(':');
  let hour: i64 = hms.next()?.parse().ok()?;
  let minute: i64 = hms.next()?.parse().ok()?;
  let second: i64 = hms.next()?.parse().ok()?;
  if hms.next().is_some() || !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
    return None;
  }

  let days = days_from_civil(year, month, day)?;
  let secs = days
    .checked_mul(86_400)?
    .checked_add(hour * 3600 + minute * 60 + second)?;
  Some(count_to_f64(secs))
}

fn parse_month(s: &str) -> Option<u32> {
  if s.eq_ignore_ascii_case("jan") {
    Some(1)
  } else if s.eq_ignore_ascii_case("feb") {
    Some(2)
  } else if s.eq_ignore_ascii_case("mar") {
    Some(3)
  } else if s.eq_ignore_ascii_case("apr") {
    Some(4)
  } else if s.eq_ignore_ascii_case("may") {
    Some(5)
  } else if s.eq_ignore_ascii_case("jun") {
    Some(6)
  } else if s.eq_ignore_ascii_case("jul") {
    Some(7)
  } else if s.eq_ignore_ascii_case("aug") {
    Some(8)
  } else if s.eq_ignore_ascii_case("sep") {
    Some(9)
  } else if s.eq_ignore_ascii_case("oct") {
    Some(10)
  } else if s.eq_ignore_ascii_case("nov") {
    Some(11)
  } else if s.eq_ignore_ascii_case("dec") {
    Some(12)
  } else {
    None
  }
}

fn parse_year(s: &str) -> Option<i64> {
  let y: i64 = s.parse().ok()?;
  if s.len() == 2 {
    Some(if y < 70 { 2000 + y } else { 1900 + y })
  } else if (1970..=9999).contains(&y) {
    Some(y)
  } else {
    None
  }
}

/// Howard Hinnant's civil-date to days-since-Unix-epoch algorithm.
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
  if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
    return None;
  }
  let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
  let max_day = match month {
    2 if is_leap => 29,
    2 => 28,
    4 | 6 | 9 | 11 => 30,
    _ => 31,
  };
  if day > max_day {
    return None;
  }
  let y = year - i64::from(month <= 2);
  let era = y.div_euclid(400);
  let yoe = y.rem_euclid(400);
  let m = i64::from(month);
  let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
  let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
  Some(era * 146_097 + doe - 719_468)
}

#[derive(Default)]
struct CacheControl {
  max_age: Option<f64>,
  /// Any directive meaning "do not reuse this without asking again".
  /// `no-store`, `no-cache`, `must-revalidate` and `private` are four
  /// spellings of the same answer for this insight's purposes, so they
  /// collapse rather than sitting as four independent flags.
  forbids_reuse: bool,
}

fn parse_cache_control(value: &str) -> CacheControl {
  let mut out = CacheControl::default();
  for directive in value.split(',') {
    let directive = directive.trim().to_ascii_lowercase();
    let (name, argument) = match directive.split_once('=') {
      Some((n, a)) => (n.trim(), Some(a.trim())),
      None => (directive.as_str(), None),
    };
    match name {
      "max-age" => out.max_age = argument.and_then(|a| a.trim_matches('"').parse().ok()),
      "no-store" | "no-cache" | "must-revalidate" | "private" => out.forbids_reuse = true,
      _ => {},
    }
  }
  out
}

/// How likely a repeat visit still finds the asset in cache.
///
/// The deciles are the hand-drawn distribution `DevTools` carries, from
/// 2017 UMA data on `HttpCache.StaleEntry.Validated.Age`. They exist
/// because cache lifetime has sharply diminishing returns: six months
/// is not twice as good as three.
fn cache_hit_probability(max_age_seconds: f64) -> f64 {
  const AGE_IN_HOURS_DECILES: [f64; 12] = [
    0.0,
    0.2,
    1.0,
    3.0,
    8.0,
    12.0,
    24.0,
    48.0,
    72.0,
    168.0,
    8760.0,
    f64::INFINITY,
  ];

  let max_age_hours = max_age_seconds / 3600.0;
  let Some(upper) = AGE_IN_HOURS_DECILES.iter().position(|d| *d >= max_age_hours) else {
    return 1.0;
  };
  if upper == AGE_IN_HOURS_DECILES.len() - 1 {
    return 1.0;
  }
  if upper == 0 {
    return 0.0;
  }

  let upper_value = AGE_IN_HOURS_DECILES[upper];
  let lower_value = AGE_IN_HOURS_DECILES[upper - 1];
  #[expect(clippy::cast_precision_loss, reason = "index is at most 11")]
  let upper_decile = upper as f64 / 10.0;
  #[expect(clippy::cast_precision_loss, reason = "index is at most 11")]
  let lower_decile = (upper - 1) as f64 / 10.0;

  linear_interpolation(lower_value, lower_decile, upper_value, upper_decile, max_age_hours)
}

fn linear_interpolation(x0: f64, y0: f64, x1: f64, y1: f64, x: f64) -> f64 {
  if (x1 - x0).abs() < f64::EPSILON {
    return y0;
  }
  y0 + (x - x0) * (y1 - y0) / (x1 - x0)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_all_three_rfc9110_http_date_formats() {
    // Sun, 06 Nov 1994 08:49:37 GMT == 784_111_777
    let expected = 784_111_777.0;
    let imf = parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT");
    let rfc850 = parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT");
    let asctime = parse_http_date("Sun Nov  6 08:49:37 1994");
    assert_eq!(imf, Some(expected));
    assert_eq!(rfc850, Some(expected));
    assert_eq!(asctime, Some(expected));

    // Leap day valid in 2024, invalid in 2023.
    assert!(parse_http_date("Thu, 29 Feb 2024 12:00:00 GMT").is_some());
    assert!(parse_http_date("Wed, 29 Feb 2023 12:00:00 GMT").is_none());
    // Invalid / non-date Expires values.
    assert!(parse_http_date("0").is_none());
    assert!(parse_http_date("-1").is_none());
    assert!(parse_http_date("not-a-date").is_none());
  }

  #[test]
  fn expires_header_computes_real_ttl_against_date_header() {
    let make_req = |expires: &str| NetworkRequest {
      url: "https://site.example/app.js".into(),
      status_code: 200,
      resource_type: "Script".into(),
      protocol: "h2".into(),
      encoded_data_length: 50_000,
      response_headers: vec![
        ("Date".into(), "Wed, 01 Jan 2025 00:00:00 GMT".into()),
        ("Expires".into(), expires.into()),
      ],
      ..Default::default()
    };

    // 1-hour TTL -> flagged with wasted bytes and structured fields.
    let short_insight = run(&[make_req("Wed, 01 Jan 2025 01:00:00 GMT")], None);
    assert_eq!(short_insight.severity, Severity::Fail);
    assert_eq!(short_insight.items.len(), 1);
    assert_eq!(
      short_insight.items[0].url.as_deref(),
      Some("https://site.example/app.js")
    );
    assert!(short_insight.items[0].wasted_bytes.is_some_and(|b| b > 0.0));

    // 1-year TTL -> passes (>= 30 days).
    let long_insight = run(&[make_req("Thu, 01 Jan 2026 00:00:00 GMT")], None);
    assert_eq!(long_insight.severity, Severity::Pass);
    assert!(long_insight.items.is_empty());

    // Already-expired date -> treated as explicit opt-out (TTL 0).
    let expired_insight = run(&[make_req("Tue, 31 Dec 2024 00:00:00 GMT")], None);
    assert_eq!(expired_insight.severity, Severity::Pass);
  }
}
