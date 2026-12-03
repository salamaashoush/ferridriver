//! Bytes and time spent on origins other than the page's own.
//!
//! Mirrors `devtools-frontend` `insights/ThirdParties.ts` in what it
//! reports. `DevTools` maps origins onto a curated entity list (so
//! `googletagmanager.com` and `google-analytics.com` roll up as one
//! product); without that list this groups by origin, which is
//! stricter but never wrong about which bytes came from where.

use rustc_hash::FxHashMap;

use crate::handlers::network::NetworkRequest;
use crate::insights::{Check, Insight, Item, Severity};

#[must_use]
pub fn run(requests: &[NetworkRequest], first_party_url: &str) -> Insight {
  run_with_cpu(requests, first_party_url, &FxHashMap::default())
}

/// Same as [`run`], additionally attributing main-thread CPU time per
/// third-party host onto each item (`wasted_ms`) and `thirdPartyMainThreadMs`.
#[expect(
  clippy::implicit_hasher,
  reason = "FxHashMap is the workspace-enforced hash map type"
)]
#[must_use]
pub fn run_with_cpu(
  requests: &[NetworkRequest],
  first_party_url: &str,
  cpu_by_host: &FxHashMap<String, f64>,
) -> Insight {
  // Without a first party there is nothing to be third TO. Reporting
  // every origin as third-party would be strictly worse than saying
  // nothing, so an unresolvable page URL yields an empty result.
  let Some(first_party) = registrable_domain(first_party_url) else {
    return empty("page URL unknown, so no request can be classified");
  };

  let mut bytes_by_origin: FxHashMap<String, i64> = FxHashMap::default();
  for request in requests {
    let Some(origin) = host_of(&request.url) else { continue };
    if registrable_domain(&request.url).as_ref() == Some(&first_party) {
      continue;
    }
    *bytes_by_origin.entry(origin).or_default() += request.encoded_data_length;
  }

  let mut total_cpu_ms = 0.0;
  let mut items: Vec<Item> = bytes_by_origin
    .into_iter()
    .map(|(origin, bytes)| {
      let bytes_f = crate::units::count_to_f64(bytes);
      let mut item = Item::new(origin.clone(), bytes_f, "bytes")
        .with_url(origin.clone())
        .with_wasted_bytes(bytes_f);
      if let Some(&cpu_ms) = cpu_by_host.get(&origin)
        && cpu_ms > 0.0
      {
        total_cpu_ms += cpu_ms;
        item = item.with_wasted_ms(cpu_ms);
      }
      item
    })
    .collect();
  items.sort_by(|a, b| b.value.total_cmp(&a.value).then_with(|| a.label.cmp(&b.label)));

  let total: f64 = items.iter().map(|i| i.value).sum();
  let mut metrics = vec![
    ("thirdPartyOrigins".into(), crate::units::len_to_f64(items.len())),
    ("thirdPartyBytes".into(), total),
  ];
  if total_cpu_ms > 0.0 {
    metrics.push(("thirdPartyMainThreadMs".into(), total_cpu_ms));
  }
  Insight {
    key: "ThirdParties".into(),
    title: "Third parties".into(),
    description: "Third-party code you do not control still competes for the main thread and the network.".into(),
    // Third-party weight is context the developer judges, not something
    // with a threshold to fail against. A page with no third party at
    // all has nothing to weigh, which is a pass rather than a finding
    // with an empty list.
    severity: if items.is_empty() {
      Severity::Pass
    } else {
      Severity::Informative
    },
    checks: vec![Check {
      name: "hasThirdParties".into(),
      // Informative: third-party weight is a fact to weigh, not a
      // threshold to fail, so "no third parties" is the only pass and
      // any other count is reported without a verdict.
      passed: items.is_empty(),
      detail: if items.is_empty() {
        "No third-party requests".into()
      } else if total_cpu_ms > 0.0 {
        format!(
          "{} third-party origins, {:.0} KB transferred, {:.0} ms main-thread time",
          items.len(),
          total / 1024.0,
          total_cpu_ms
        )
      } else {
        format!(
          "{} third-party origins, {:.0} KB transferred",
          items.len(),
          total / 1024.0
        )
      },
    }],
    metrics,
    items,
  }
}

fn host_of(url: &str) -> Option<String> {
  let (_, rest) = url.split_once("://")?;
  let authority = rest.split(['/', '?', '#']).next()?;
  let host = authority.split('@').next_back()?.split(':').next()?;
  if host.is_empty() { None } else { Some(host.to_string()) }
}

/// Last two labels of the host, so `cdn.example.com` and
/// `www.example.com` count as the same party.
///
/// This is deliberately not a public-suffix lookup: it would treat
/// `foo.co.uk` and `bar.co.uk` as one party. That is the known
/// trade-off for not carrying the PSL, and it errs toward calling
/// something first-party, never toward inventing a third party.
fn registrable_domain(url: &str) -> Option<String> {
  let host = host_of(url)?;
  let labels: Vec<&str> = host.split('.').collect();
  if labels.len() < 2 {
    return Some(host);
  }
  Some(labels[labels.len() - 2..].join("."))
}

/// A result for the case where classification is impossible.
fn empty(reason: &str) -> Insight {
  Insight {
    key: "ThirdParties".into(),
    title: "Third parties".into(),
    description: "Third-party code you do not control still competes for the main thread and the network.".into(),
    severity: Severity::Informative,
    checks: vec![Check {
      name: "hasThirdParties".into(),
      passed: true,
      detail: format!("Not evaluated: {reason}"),
    }],
    metrics: Vec::new(),
    items: Vec::new(),
  }
}
