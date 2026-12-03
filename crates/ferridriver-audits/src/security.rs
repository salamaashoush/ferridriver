//! Security / Trust-and-Safety header audits (Lighthouse Best Practices
//! informative audits): CSP XSS protection, HSTS, COOP origin isolation,
//! clickjacking mitigation, and Trusted Types.

use rustc_hash::FxHashMap;

use crate::{Artifacts, AuditCategory, AuditItem, AuditResult, informative, not_applicable};

/// Audit IDs that contribute to [`crate::CategoryScores::security`].
pub const SECURITY_AUDIT_IDS: [&str; 5] = [
  "csp-xss",
  "has-hsts",
  "origin-isolation",
  "clickjacking-mitigation",
  "trusted-types-xss",
];

/// Minimum HSTS `max-age` (1 year in seconds), matching Lighthouse's `has-hsts`.
const MIN_HSTS_MAX_AGE: u64 = 31_536_000;

/// One parsed Content-Security-Policy (directive name -> lowercase tokens).
type CspPolicy = FxHashMap<String, Vec<String>>;

fn parse_csp_policies(raw: &str) -> Vec<CspPolicy> {
  // Multiple CSP policies can be comma-separated when proxies or browsers
  // combine repeated `Content-Security-Policy` headers.
  raw
    .split(',')
    .filter_map(|segment| {
      let mut directives: CspPolicy = FxHashMap::default();
      for raw_dir in segment.split(';') {
        let mut tokens = raw_dir.split_ascii_whitespace();
        let Some(name) = tokens.next() else {
          continue;
        };
        let key = name.to_ascii_lowercase();
        let values: Vec<String> = tokens.map(str::to_ascii_lowercase).collect();
        // Per CSP3, if a directive appears more than once in the same policy,
        // the first occurrence wins.
        directives.entry(key).or_insert(values);
      }
      if directives.is_empty() { None } else { Some(directives) }
    })
    .collect()
}

fn collect_enforcing_csps(artifacts: &Artifacts, include_meta: bool) -> Vec<(String, CspPolicy)> {
  let mut out = Vec::new();
  if let Some(main) = &artifacts.main_document {
    for header in &main.response_headers {
      if header.name.eq_ignore_ascii_case("content-security-policy") {
        for policy in parse_csp_policies(&header.value) {
          out.push((format!("{}: {}", header.name, header.value), policy));
        }
      }
    }
  }
  if include_meta {
    for meta in &artifacts.metas {
      if meta.http_equiv.eq_ignore_ascii_case("content-security-policy") && !meta.content.trim().is_empty() {
        for policy in parse_csp_policies(&meta.content) {
          let label = if meta.snippet.is_empty() {
            format!(
              "<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">",
              meta.content
            )
          } else {
            meta.snippet.clone()
          };
          out.push((label, policy));
        }
      }
    }
  }
  out
}

fn has_report_only_csp(artifacts: &Artifacts) -> bool {
  artifacts.main_document.as_ref().is_some_and(|main| {
    main
      .response_headers
      .iter()
      .any(|h| h.name.eq_ignore_ascii_case("content-security-policy-report-only") && !h.value.trim().is_empty())
  })
}

/// `csp-xss` (`Informative`): evaluates whether enforcing CSP rules mitigate XSS
/// (`script-src`/`default-src` without `'unsafe-inline'`, `'unsafe-eval'`, or `*`;
/// `object-src 'none'`; and a restrictive `base-uri`).
#[must_use]
pub fn csp_xss(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "csp-xss";
  const PASS: &str = "CSP is effective against XSS attacks";
  const WARN: &str = "Ensure CSP is effective against XSS attacks";
  let category = AuditCategory::BestPractices;

  let policies = collect_enforcing_csps(artifacts, true);
  if artifacts.main_document.is_none() && policies.is_empty() {
    return not_applicable(ID, category, PASS);
  }

  if policies.is_empty() {
    let explanation = if has_report_only_csp(artifacts) {
      "Only Content-Security-Policy-Report-Only was found; no enforcing CSP is active."
    } else {
      "No Content-Security-Policy header or meta tag found in enforcement mode."
    };
    return informative(
      ID,
      category,
      WARN,
      false,
      Some(explanation),
      vec![AuditItem {
        selector: String::new(),
        snippet: "Content-Security-Policy".into(),
        detail: explanation.into(),
      }],
    );
  }

  let items = evaluate_csp_policies(&policies);

  if items.is_empty() {
    informative(ID, category, PASS, true, None, Vec::new())
  } else {
    informative(
      ID,
      category,
      WARN,
      false,
      Some(&format!("{} CSP weakness(es) found", items.len())),
      items,
    )
  }
}

fn evaluate_csp_policies(policies: &[(String, CspPolicy)]) -> Vec<AuditItem> {
  // Because browsers enforce the intersection of all CSP policies, each
  // security property is satisfied if at least one enforcing policy enforces it.
  let mut has_strong_script_src = false;
  let mut has_object_none = false;
  let mut has_safe_base_uri = false;
  let mut script_issues: Vec<AuditItem> = Vec::new();

  for (source, policy) in policies {
    if let Some(script_tokens) = policy.get("script-src").or_else(|| policy.get("default-src")) {
      let mut weak_tokens = Vec::new();
      for token in script_tokens {
        if matches!(
          token.as_str(),
          "'unsafe-inline'" | "'unsafe-eval'" | "*" | "http:" | "data:"
        ) {
          weak_tokens.push(token.as_str());
        }
      }
      if weak_tokens.is_empty() && !script_tokens.is_empty() {
        has_strong_script_src = true;
      } else {
        script_issues.push(AuditItem {
          selector: String::new(),
          snippet: source.clone(),
          detail: if weak_tokens.is_empty() {
            "Effective script-src directive is empty".into()
          } else {
            format!(
              "Effective script-src allows unsafe directive(s): {}",
              weak_tokens.join(", ")
            )
          },
        });
      }
    }

    if let Some(object_tokens) = policy.get("object-src").or_else(|| policy.get("default-src"))
      && object_tokens.len() == 1
      && object_tokens[0] == "'none'"
    {
      has_object_none = true;
    }

    if let Some(base_tokens) = policy.get("base-uri")
      && !base_tokens.is_empty()
      && !base_tokens.iter().any(|t| t == "*")
    {
      has_safe_base_uri = true;
    }
  }

  let mut items = Vec::new();
  if !has_strong_script_src {
    if script_issues.is_empty() {
      items.push(AuditItem {
        selector: String::new(),
        snippet: policies[0].0.clone(),
        detail: "CSP is missing a `script-src` or `default-src` directive".into(),
      });
    } else {
      items.extend(script_issues);
    }
  }
  if !has_object_none {
    items.push(AuditItem {
      selector: String::new(),
      snippet: policies[0].0.clone(),
      detail: "CSP is missing `object-src 'none'`".into(),
    });
  }
  if !has_safe_base_uri {
    items.push(AuditItem {
      selector: String::new(),
      snippet: policies[0].0.clone(),
      detail: "CSP is missing a restrictive `base-uri` directive (e.g. `base-uri 'none'` or `'self'`)".into(),
    });
  }
  items
}

/// `has-hsts` (`Informative`): checks `Strict-Transport-Security` for
/// `max-age >= 31536000`, `includeSubDomains`, and `preload`.
#[must_use]
pub fn has_hsts(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "has-hsts";
  const PASS: &str = "Has a strong HSTS policy";
  const WARN: &str = "Use a strong HSTS policy";
  let category = AuditCategory::BestPractices;

  let Some(main) = &artifacts.main_document else {
    return not_applicable(ID, category, PASS);
  };

  let Some(header) = main
    .response_headers
    .iter()
    .find(|h| h.name.eq_ignore_ascii_case("strict-transport-security"))
  else {
    return informative(
      ID,
      category,
      WARN,
      false,
      Some("No `Strict-Transport-Security` header found."),
      vec![AuditItem {
        selector: String::new(),
        snippet: "Strict-Transport-Security".into(),
        detail: "Missing `Strict-Transport-Security` response header".into(),
      }],
    );
  };

  let mut max_age: Option<u64> = None;
  let mut include_subdomains = false;
  let mut preload = false;

  for part in header.value.split(';') {
    let trimmed = part.trim();
    if trimmed.is_empty() {
      continue;
    }
    if let Some((key, val)) = trimmed.split_once('=') {
      if key.trim().eq_ignore_ascii_case("max-age") {
        max_age = val.trim().trim_matches('"').parse::<u64>().ok();
      }
    } else if trimmed.eq_ignore_ascii_case("includesubdomains") {
      include_subdomains = true;
    } else if trimmed.eq_ignore_ascii_case("preload") {
      preload = true;
    }
  }

  let snippet = format!("{}: {}", header.name, header.value);
  let mut items = Vec::new();
  match max_age {
    None => items.push(AuditItem {
      selector: String::new(),
      snippet: snippet.clone(),
      detail: "HSTS header is missing a valid `max-age` directive".into(),
    }),
    Some(age) if age < MIN_HSTS_MAX_AGE => items.push(AuditItem {
      selector: String::new(),
      snippet: snippet.clone(),
      detail: format!("HSTS `max-age={age}` is below the recommended minimum ({MIN_HSTS_MAX_AGE})"),
    }),
    Some(_) => {},
  }
  if !include_subdomains {
    items.push(AuditItem {
      selector: String::new(),
      snippet: snippet.clone(),
      detail: "HSTS header is missing `includeSubDomains`".into(),
    });
  }
  if !preload {
    items.push(AuditItem {
      selector: String::new(),
      snippet,
      detail: "HSTS header is missing `preload`".into(),
    });
  }

  if items.is_empty() {
    informative(ID, category, PASS, true, None, Vec::new())
  } else {
    informative(
      ID,
      category,
      WARN,
      false,
      Some(&format!("{} HSTS recommendation(s)", items.len())),
      items,
    )
  }
}

/// `origin-isolation` (`Informative`): checks `Cross-Origin-Opener-Policy`
/// for `same-origin` or `same-origin-allow-popups`.
#[must_use]
pub fn origin_isolation(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "origin-isolation";
  const PASS: &str = "Proper origin isolation with COOP";
  const WARN: &str = "Ensure proper origin isolation with COOP";
  let category = AuditCategory::BestPractices;

  let Some(main) = &artifacts.main_document else {
    return not_applicable(ID, category, PASS);
  };

  let Some(header) = main
    .response_headers
    .iter()
    .find(|h| h.name.eq_ignore_ascii_case("cross-origin-opener-policy"))
  else {
    return informative(
      ID,
      category,
      WARN,
      false,
      Some("No `Cross-Origin-Opener-Policy` header found."),
      vec![AuditItem {
        selector: String::new(),
        snippet: "Cross-Origin-Opener-Policy".into(),
        detail: "Missing `Cross-Origin-Opener-Policy` response header".into(),
      }],
    );
  };

  let policy_value = header
    .value
    .split(';')
    .next()
    .map_or("", str::trim)
    .to_ascii_lowercase();

  if matches!(policy_value.as_str(), "same-origin" | "same-origin-allow-popups") {
    informative(ID, category, PASS, true, None, Vec::new())
  } else {
    informative(
      ID,
      category,
      WARN,
      false,
      Some("COOP header does not isolate the origin (`same-origin` or `same-origin-allow-popups` expected)."),
      vec![AuditItem {
        selector: String::new(),
        snippet: format!("{}: {}", header.name, header.value),
        detail: format!("Unexpected COOP directive `{policy_value}`"),
      }],
    )
  }
}

/// `clickjacking-mitigation` (`Informative`): checks HTTP CSP `frame-ancestors`
/// or `X-Frame-Options` (`DENY` / `SAMEORIGIN`).
#[must_use]
pub fn clickjacking_mitigation(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "clickjacking-mitigation";
  const PASS: &str = "Mitigate clickjacking with XFO or CSP";
  const WARN: &str = "Mitigate clickjacking with XFO or CSP";
  let category = AuditCategory::BestPractices;

  let Some(main) = &artifacts.main_document else {
    return not_applicable(ID, category, PASS);
  };

  // Per CSP spec, `frame-ancestors` is ignored in `<meta>` tags, so only HTTP
  // CSP headers count toward clickjacking protection.
  let http_csps = collect_enforcing_csps(artifacts, false);
  let has_frame_ancestors = http_csps.iter().any(|(_, policy)| {
    policy.get("frame-ancestors").is_some_and(|tokens| {
      !tokens.is_empty() && !tokens.iter().any(|t| matches!(t.as_str(), "*" | "http:" | "https:"))
    })
  });

  let has_valid_xfo = main.response_headers.iter().any(|h| {
    h.name.eq_ignore_ascii_case("x-frame-options")
      && matches!(h.value.trim().to_ascii_uppercase().as_str(), "DENY" | "SAMEORIGIN")
  });

  if has_frame_ancestors || has_valid_xfo {
    informative(ID, category, PASS, true, None, Vec::new())
  } else {
    informative(
      ID,
      category,
      WARN,
      false,
      Some("No effective CSP `frame-ancestors` or `X-Frame-Options` (`DENY` / `SAMEORIGIN`) header found."),
      vec![AuditItem {
        selector: String::new(),
        snippet: "X-Frame-Options / Content-Security-Policy".into(),
        detail: "Add `frame-ancestors 'none'` (or `'self'`) to CSP or set `X-Frame-Options: DENY` / `SAMEORIGIN`"
          .into(),
      }],
    )
  }
}

/// `trusted-types-xss` (`Informative`): checks CSP for
/// `require-trusted-types-for 'script'`.
#[must_use]
pub fn trusted_types_xss(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "trusted-types-xss";
  const PASS: &str = "Mitigate DOM XSS with Trusted Types";
  const WARN: &str = "Mitigate DOM XSS with Trusted Types";
  let category = AuditCategory::BestPractices;

  let policies = collect_enforcing_csps(artifacts, true);
  if artifacts.main_document.is_none() && policies.is_empty() {
    return not_applicable(ID, category, PASS);
  }

  let has_trusted_types = policies.iter().any(|(_, policy)| {
    policy
      .get("require-trusted-types-for")
      .is_some_and(|tokens| tokens.iter().any(|t| t == "'script'"))
  });

  if has_trusted_types {
    informative(ID, category, PASS, true, None, Vec::new())
  } else {
    informative(
      ID,
      category,
      WARN,
      false,
      Some("No CSP `require-trusted-types-for 'script'` directive found."),
      vec![AuditItem {
        selector: String::new(),
        snippet: "Content-Security-Policy".into(),
        detail: "Add `require-trusted-types-for 'script'` to your Content-Security-Policy".into(),
      }],
    )
  }
}
