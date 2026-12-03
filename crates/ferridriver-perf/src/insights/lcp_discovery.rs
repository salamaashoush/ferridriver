//! Whether the browser could find the LCP image early enough.
//!
//! Mirrors devtools-frontend `insights/LCPDiscovery.ts`. Only an image
//! LCP has anything to discover, but the insight is still reported for a
//! text LCP: upstream returns a model with no checklist and a passing
//! state, and dropping it instead would leave a report with eighteen
//! insights where every other page has nineteen.

use crate::handlers::network::NetworkRequest;
use crate::handlers::paint::LargestPaint;
use crate::insights::{Check, Insight, Item, Severity};

#[must_use]
pub fn run(document: Option<&NetworkRequest>, requests: &[NetworkRequest], paint: &LargestPaint) -> Insight {
  let Some((lcp_request, document)) = paint.request.and_then(|i| requests.get(i)).zip(document) else {
    return nothing_to_discover();
  };

  // Discoverable means the preload scanner could reach it from the HTML
  // itself: either the parser found it in the main document, or a
  // `<link rel=preload>` announced it. Anything a script injected later
  // is by definition found late.
  let initiated_by_main_doc = lcp_request.initiator_type == "parser" && lcp_request.initiator_url == document.url;
  let discoverable = lcp_request.flags.is_link_preload || initiated_by_main_doc;

  // `auto` and `low` both leave the image behind other work; only an
  // explicit `high` moves it up.
  let priority_hinted = lcp_request.fetch_priority_hint == "high";

  // A preloaded image is fetched regardless of the attribute, so lazy
  // loading only actually hurts when there is no preload.
  let eagerly_loaded = paint.loading_attr != "lazy" || lcp_request.flags.is_link_preload;

  let checks = vec![
    Check {
      name: "priorityHinted".into(),
      passed: priority_hinted,
      detail: if priority_hinted {
        "fetchpriority=high applied".into()
      } else {
        format!(
          "fetchpriority=high should be applied (currently {})",
          if lcp_request.fetch_priority_hint.is_empty() {
            "unset"
          } else {
            &lcp_request.fetch_priority_hint
          }
        )
      },
    },
    Check {
      name: "requestDiscoverable".into(),
      passed: discoverable,
      detail: if discoverable {
        "Request is discoverable in initial document".into()
      } else {
        "Request is not discoverable in the initial document; preload it".into()
      },
    },
    Check {
      name: "eagerlyLoaded".into(),
      passed: eagerly_loaded,
      detail: if eagerly_loaded {
        "lazy load not applied".into()
      } else {
        "lazy loading delays the LCP image; remove loading=lazy".into()
      },
    },
  ];

  let failed = checks.iter().any(|c| !c.passed);
  let items = if failed {
    let duration_ms = crate::units::micros_to_ms(lcp_request.end_time - lcp_request.start_time);
    vec![Item::new(lcp_request.url.clone(), duration_ms, "ms").with_url(lcp_request.url.clone())]
  } else {
    Vec::new()
  };
  Insight {
    key: "LCPDiscovery".into(),
    title: TITLE.into(),
    description: DESCRIPTION.into(),
    severity: if failed { Severity::Fail } else { Severity::Pass },
    checks,
    metrics: Vec::new(),
    items,
  }
}

const TITLE: &str = "LCP request discovery";
const DESCRIPTION: &str = "Optimize LCP by making the LCP image discoverable from the HTML immediately, and \
                           avoiding lazy-loading.";

/// A text LCP, or an image whose request the trace never named. There is
/// no checklist to run, and nothing failed.
fn nothing_to_discover() -> Insight {
  Insight {
    key: "LCPDiscovery".into(),
    title: TITLE.into(),
    description: DESCRIPTION.into(),
    severity: Severity::Pass,
    checks: Vec::new(),
    metrics: Vec::new(),
    items: Vec::new(),
  }
}
