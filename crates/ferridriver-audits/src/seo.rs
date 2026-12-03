//! SEO page-quality audits: document title, meta description, image alt,
//! canonical, hreflang, crawlable anchors, link text, HTTP status,
//! crawlability, robots.txt validation, and structured data.

use crate::{
  Anchor, Artifacts, AuditCategory, AuditItem, AuditResult, MainDocument, Meta, failed, informative, not_applicable,
  passed, robots,
};

/// Check whether a whitespace-separated `rel` attribute contains `token`
/// (case-insensitive).
pub(crate) fn has_rel_token(rel: &str, token: &str) -> bool {
  rel
    .split_ascii_whitespace()
    .any(|part| part.eq_ignore_ascii_case(token))
}

/// A parsed entry from an HTTP `Link` response header (RFC 8288).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HttpLink {
  pub href_raw: String,
  pub href: String,
  pub rel: String,
  pub hreflang: String,
}

/// Parse all HTTP `Link` headers into individual link entries.
pub(crate) fn parse_link_headers(headers: &[ferridriver_types::HeaderEntry], base_url: &str) -> Vec<HttpLink> {
  let mut links = Vec::new();
  for header in headers {
    if !header.name.eq_ignore_ascii_case("link") {
      continue;
    }
    for entry in split_respecting_delimiters(&header.value, ',') {
      if let Some(parsed) = parse_single_http_link(&entry, base_url) {
        links.push(parsed);
      }
    }
  }
  links
}

fn split_respecting_delimiters(input: &str, sep: char) -> Vec<String> {
  let mut parts = Vec::new();
  let mut current = String::new();
  let mut in_quotes = false;
  let mut in_angles = false;
  let mut escaped = false;

  for ch in input.chars() {
    if escaped {
      current.push(ch);
      escaped = false;
      continue;
    }
    if in_quotes && ch == '\\' {
      current.push(ch);
      escaped = true;
      continue;
    }
    match ch {
      '"' if !in_angles => {
        in_quotes = !in_quotes;
        current.push(ch);
      },
      '<' if !in_quotes => {
        in_angles = true;
        current.push(ch);
      },
      '>' if !in_quotes => {
        in_angles = false;
        current.push(ch);
      },
      c if c == sep && !in_quotes && !in_angles => {
        parts.push(std::mem::take(&mut current));
      },
      _ => current.push(ch),
    }
  }
  if !current.trim().is_empty() {
    parts.push(current);
  }
  parts
}

fn parse_single_http_link(entry: &str, base_url: &str) -> Option<HttpLink> {
  let trimmed = entry.trim();
  let after_open = trimmed.strip_prefix('<')?;
  let (href_raw_part, params_part) = after_open.split_once('>')?;
  let href_raw = href_raw_part.trim().to_string();
  let href = resolve(&href_raw, base_url).map_or_default(String::from);

  let mut rel = String::new();
  let mut hreflang = String::new();
  for param in split_respecting_delimiters(params_part, ';') {
    let param = param.trim();
    if param.is_empty() {
      continue;
    }
    let Some((key, val)) = param.split_once('=') else {
      continue;
    };
    let key = key.trim();
    let val = val.trim().trim_matches('"').trim();
    if key.eq_ignore_ascii_case("rel") {
      if !rel.is_empty() {
        rel.push(' ');
      }
      rel.push_str(&val.to_ascii_lowercase());
    } else if key.eq_ignore_ascii_case("hreflang") {
      hreflang = val.to_string();
    }
  }

  Some(HttpLink {
    href_raw,
    href,
    rel,
    hreflang,
  })
}

/// `document-title`: the document has a non-empty `<title>` element.
#[must_use]
pub fn document_title(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "document-title";
  const PASS: &str = "Document has a `<title>` element";
  const FAIL: &str = "Document doesn't have a `<title>` element";
  let category = AuditCategory::Seo;

  if artifacts.document_title.trim().is_empty() {
    failed(
      ID,
      category,
      FAIL,
      Some("The page does not have a non-empty `<title>` element."),
      Vec::new(),
    )
  } else {
    passed(ID, category, PASS)
  }
}

/// `meta-description`: the document has a non-empty meta description.
#[must_use]
pub fn meta_description(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "meta-description";
  const PASS: &str = "Document has a meta description";
  const FAIL: &str = "Document does not have a meta description";
  let category = AuditCategory::Seo;

  let Some(meta) = artifacts
    .metas
    .iter()
    .find(|meta| meta.name.eq_ignore_ascii_case("description"))
  else {
    return failed(ID, category, FAIL, None, Vec::new());
  };
  if meta.content.trim().is_empty() {
    return failed(ID, category, FAIL, Some("Description text is empty."), Vec::new());
  }
  passed(ID, category, PASS)
}

/// `image-alt`: every non-decorative `<img>` carries an `alt` attribute.
#[must_use]
pub fn image_alt(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "image-alt";
  const PASS: &str = "Image elements have `[alt]` attributes";
  const FAIL: &str = "Image elements do not have `[alt]` attributes";
  let category = AuditCategory::Seo;

  let items: Vec<AuditItem> = artifacts
    .images
    .iter()
    .filter(|img| !img.has_alt && !img.aria_hidden && !is_presentational_role(&img.role))
    .map(|img| AuditItem {
      selector: img.selector.clone(),
      snippet: if img.snippet.is_empty() {
        img.src.clone()
      } else {
        img.snippet.clone()
      },
      detail: "Missing alt attribute".into(),
    })
    .collect();

  if items.is_empty() {
    passed(ID, category, PASS)
  } else {
    failed(ID, category, FAIL, None, items)
  }
}

fn is_presentational_role(role: &str) -> bool {
  role
    .split_ascii_whitespace()
    .any(|token| token.eq_ignore_ascii_case("presentation") || token.eq_ignore_ascii_case("none"))
}

/// `canonical`: the document names one valid, absolute canonical URL.
///
/// Considers both `<link rel="canonical">` elements in `<head>` and HTTP
/// `Link: <url>; rel="canonical"` response headers.
///
/// Ported from `core/audits/seo/canonical.js`.
#[must_use]
pub fn canonical(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "canonical";
  const PASS: &str = "Document has a valid `rel=canonical`";
  const FAIL: &str = "Document does not have a valid `rel=canonical`";
  let category = AuditCategory::Seo;

  let mut unique: Vec<String> = Vec::new();
  let mut hreflangs: Vec<String> = Vec::new();
  let mut invalid: Option<String> = None;
  let mut relative: Option<String> = None;

  let base_for_headers = artifacts
    .main_document
    .as_ref()
    .map_or(artifacts.url.as_str(), |doc| doc.url.as_str());

  let mut process_link = |rel: &str, href_raw: &str, href: &str, hreflang: &str| {
    if has_rel_token(rel, "canonical") {
      if href_raw.is_empty() {
        return;
      }
      if href.is_empty() {
        invalid = Some(href_raw.to_string());
        return;
      }
      // Upstream's test is which of two parses succeed: unparseable
      // even against a base is invalid, parseable only against a base
      // is relative, and parseable alone is the one it keeps.
      if resolve(href_raw, "https://example.com").is_none() {
        invalid = Some(href_raw.to_string());
      } else if url::Url::parse(href_raw).is_err() {
        relative = Some(href_raw.to_string());
      } else if !unique.iter().any(|existing| existing == href) {
        unique.push(href.to_string());
      }
    } else if has_rel_token(rel, "alternate") && !href.is_empty() && !hreflang.is_empty() {
      hreflangs.push(href.to_string());
    }
  };

  for link in &artifacts.links {
    process_link(&link.rel, &link.href_raw, &link.href, &link.hreflang);
  }
  if let Some(main) = &artifacts.main_document {
    for link in parse_link_headers(&main.response_headers, base_for_headers) {
      process_link(&link.rel, &link.href_raw, &link.href, &link.hreflang);
    }
  }

  if let Some(href) = invalid {
    return failed(ID, category, FAIL, Some(&format!("Invalid URL ({href})")), Vec::new());
  }
  if let Some(href) = relative {
    return failed(ID, category, FAIL, Some(&format!("Relative URL ({href})")), Vec::new());
  }
  if unique.is_empty() {
    // Nothing to look at: mark NotApplicable (keeps `passed: true` while
    // excluding this audit from the SEO score denominator).
    return not_applicable(ID, category, PASS);
  }
  if unique.len() > 1 {
    return failed(
      ID,
      category,
      FAIL,
      Some(&format!("Multiple conflicting URLs ({})", unique.join(", "))),
      Vec::new(),
    );
  }

  let (Some(canonical), Some(base)) = (url::Url::parse(&unique[0]).ok(), url::Url::parse(&artifacts.url).ok()) else {
    return passed(ID, category, PASS);
  };
  // Two pages that name each other as alternates cannot also name one
  // of them as the canonical of the other.
  if hreflangs.iter().any(|h| h == base.as_str())
    && hreflangs.iter().any(|h| h == canonical.as_str())
    && base != canonical
  {
    return failed(
      ID,
      category,
      FAIL,
      Some("Points to another `hreflang` location"),
      Vec::new(),
    );
  }
  if canonical.origin() == base.origin() && canonical.path() == "/" && canonical.query().is_none() && base.path() != "/"
  {
    return failed(ID, category, FAIL, Some("Points to the domain's root URL"), Vec::new());
  }
  passed(ID, category, PASS)
}

/// Official ISO 639-1 two-letter language codes, sorted for binary search.
pub(crate) const ISO_639_1_CODES: &[&str] = &[
  "aa", "ab", "ae", "af", "ak", "am", "an", "ar", "as", "av", "ay", "az", "ba", "be", "bg", "bh", "bi", "bm", "bn",
  "bo", "br", "bs", "ca", "ce", "ch", "co", "cr", "cs", "cu", "cv", "cy", "da", "de", "dv", "dz", "ee", "el", "en",
  "eo", "es", "et", "eu", "fa", "ff", "fi", "fj", "fo", "fr", "fy", "ga", "gd", "gl", "gn", "gu", "gv", "ha", "he",
  "hi", "ho", "hr", "ht", "hu", "hy", "hz", "ia", "id", "ie", "ig", "ii", "ik", "io", "is", "it", "iu", "ja", "jv",
  "ka", "kg", "ki", "kj", "kk", "kl", "km", "kn", "ko", "kr", "ks", "ku", "kv", "kw", "ky", "la", "lb", "lg", "li",
  "ln", "lo", "lt", "lu", "lv", "mg", "mh", "mi", "mk", "ml", "mn", "mo", "mr", "ms", "mt", "my", "na", "nb", "nd",
  "ne", "ng", "nl", "nn", "no", "nr", "nv", "ny", "oc", "oj", "om", "or", "os", "pa", "pi", "pl", "ps", "pt", "qu",
  "rm", "rn", "ro", "ru", "rw", "sa", "sc", "sd", "se", "sg", "sh", "si", "sk", "sl", "sm", "sn", "so", "sq", "sr",
  "ss", "st", "su", "sv", "sw", "ta", "te", "tg", "th", "ti", "tk", "tl", "tn", "to", "tr", "ts", "tt", "tw", "ty",
  "ug", "uk", "ur", "uz", "ve", "vi", "vo", "wa", "wo", "xh", "yi", "yo", "za", "zh", "zu",
];

/// Validate a BCP-47 / ISO 639-1 `hreflang` code (or `x-default`).
pub(crate) fn is_valid_hreflang(code: &str) -> bool {
  let trimmed = code.trim();
  if trimmed.is_empty() {
    return false;
  }
  if trimmed.eq_ignore_ascii_case("x-default") {
    return true;
  }
  let mut parts = trimmed.split('-');
  let Some(primary) = parts.next() else {
    return false;
  };
  let primary_lower = primary.to_ascii_lowercase();
  if primary_lower.len() != 2 || ISO_639_1_CODES.binary_search(&primary_lower.as_str()).is_err() {
    return false;
  }

  let mut seen_script = false;
  let mut seen_region = false;
  for subtag in parts {
    if subtag.is_empty() {
      return false;
    }
    let is_script = subtag.len() == 4 && subtag.bytes().all(|b| b.is_ascii_alphabetic());
    let is_region = (subtag.len() == 2 && subtag.bytes().all(|b| b.is_ascii_alphabetic()))
      || (subtag.len() == 3 && subtag.bytes().all(|b| b.is_ascii_digit()));
    if is_script && !seen_script && !seen_region {
      seen_script = true;
    } else if is_region && !seen_region {
      seen_region = true;
    } else {
      return false;
    }
  }
  true
}

/// `hreflang`: every `<link rel="alternate" hreflang>` and HTTP `Link`
/// alternate header uses a valid language code and absolute HTTP(S) URL.
#[must_use]
pub fn hreflang(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "hreflang";
  const PASS: &str = "Document has a valid `hreflang`";
  const FAIL: &str = "Document doesn't have a valid `hreflang`";
  let category = AuditCategory::Seo;

  let mut entries: Vec<(String, String, String)> = Vec::new();
  for link in &artifacts.links {
    if has_rel_token(&link.rel, "alternate") && !link.hreflang.trim().is_empty() {
      entries.push((
        link.hreflang.trim().to_string(),
        link.href_raw.trim().to_string(),
        format!(
          "<link rel=\"{}\" hreflang=\"{}\" href=\"{}\">",
          link.rel, link.hreflang, link.href_raw
        ),
      ));
    }
  }
  if let Some(main) = &artifacts.main_document {
    for link in parse_link_headers(&main.response_headers, &main.url) {
      if has_rel_token(&link.rel, "alternate") && !link.hreflang.trim().is_empty() {
        entries.push((
          link.hreflang.trim().to_string(),
          link.href_raw.trim().to_string(),
          format!(
            "Link: <{}>; rel=\"{}\"; hreflang=\"{}\"",
            link.href_raw, link.rel, link.hreflang
          ),
        ));
      }
    }
  }

  if entries.is_empty() {
    return not_applicable(ID, category, PASS);
  }

  let mut items = Vec::new();
  for (lang, href_raw, snippet) in entries {
    let mut reasons = Vec::new();
    if !is_valid_hreflang(&lang) {
      reasons.push(format!("Invalid hreflang language code `{lang}`"));
    }
    let valid_url = url::Url::parse(&href_raw).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"));
    if !valid_url {
      reasons.push(format!("Invalid or relative hreflang URL `{href_raw}`"));
    }
    if !reasons.is_empty() {
      items.push(AuditItem {
        selector: String::new(),
        snippet,
        detail: reasons.join("; "),
      });
    }
  }

  if items.is_empty() {
    passed(ID, category, PASS)
  } else {
    failed(
      ID,
      category,
      FAIL,
      Some(&format!("{} invalid hreflang link(s) found", items.len())),
      items,
    )
  }
}

/// Attributes that make an `<a>` behave as a link even without `href`.
const HREF_ASSOCIATED_ATTRIBUTES: [&str; 7] = [
  "target",
  "download",
  "ping",
  "rel",
  "hreflang",
  "type",
  "referrerpolicy",
];

/// `crawlable-anchors`: every link is one a crawler can follow.
///
/// See the module note for the one input this cannot see.
#[must_use]
pub fn crawlable_anchors(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "crawlable-anchors";
  const PASS: &str = "Links are crawlable";
  const FAIL: &str = "Links are not crawlable";
  let category = AuditCategory::Seo;

  let items: Vec<AuditItem> = artifacts
    .anchors
    .iter()
    .filter(|anchor| anchor_is_uncrawlable(anchor, &artifacts.url))
    .map(|anchor| AuditItem {
      selector: anchor.selector.clone(),
      snippet: anchor.snippet.clone(),
      detail: anchor.raw_href.clone(),
    })
    .collect();

  if items.is_empty() {
    passed(ID, category, PASS)
  } else {
    failed(ID, category, FAIL, None, items)
  }
}

pub(crate) fn anchor_is_uncrawlable(anchor: &Anchor, document_url: &str) -> bool {
  let raw_href: String = anchor.raw_href.chars().filter(|c| !c.is_whitespace()).collect();
  let raw_href_lower = raw_href.to_ascii_lowercase();
  let name = anchor.name.trim();
  let role = anchor.role.trim();

  if !role.is_empty() {
    return false;
  }
  if raw_href_lower.starts_with("mailto:") {
    return false;
  }
  if raw_href.is_empty() && !anchor.id.is_empty() {
    return false;
  }
  if raw_href_lower.starts_with("file:") {
    return true;
  }
  if !name.is_empty() {
    return false;
  }
  let has_href = anchor
    .attribute_names
    .iter()
    .any(|attr| attr.eq_ignore_ascii_case("href"));
  let has_associated = HREF_ASSOCIATED_ATTRIBUTES.iter().any(|wanted| {
    anchor
      .attribute_names
      .iter()
      .any(|attr| attr.eq_ignore_ascii_case(wanted))
  });
  if !has_href && !has_associated {
    return anchor.has_inline_handler;
  }
  if anchor.href.is_empty() {
    return true;
  }
  if is_javascript_void(&raw_href) {
    return true;
  }
  resolve(&raw_href, document_url).is_none()
}

/// Lighthouse's `/javascript:void(\(|)0(\)|)/i`, unanchored, over the
/// whitespace-stripped href.
pub(crate) fn is_javascript_void(raw_href: &str) -> bool {
  let lowered = raw_href.to_ascii_lowercase();
  lowered.match_indices("javascript:void").any(|(at, needle)| {
    lowered
      .get(at + needle.len()..)
      .is_some_and(|rest| rest.strip_prefix('(').unwrap_or(rest).starts_with('0'))
  })
}

/// `new URL(href, base)`: absolute, or relative to the document.
fn resolve(href: &str, base: &str) -> Option<url::Url> {
  if let Ok(absolute) = url::Url::parse(href) {
    return Some(absolute);
  }
  url::Url::parse(base).ok()?.join(href).ok()
}

/// Link text that says nothing about where the link goes, by language.
///
/// Lighthouse's own table, verbatim
/// (`core/audits/seo/link-text.js`). Ported rather than trimmed to
/// English: a page in one of the other eight languages would otherwise
/// silently pass an audit Lighthouse fails.
const NON_DESCRIPTIVE_LINK_TEXTS: &[(&str, &[&str])] = &[
  (
    "en",
    &[
      "click here",
      "click this",
      "go",
      "here",
      "information",
      "learn more",
      "more",
      "more info",
      "more information",
      "right here",
      "read more",
      "see more",
      "start",
      "this",
    ],
  ),
  (
    "ja",
    &[
      "ここをクリック",
      "こちらをクリック",
      "リンク",
      "続きを読む",
      "続く",
      "全文表示",
    ],
  ),
  (
    "es",
    &[
      "click aquí",
      "click aqui",
      "clicka aquí",
      "clicka aqui",
      "pincha aquí",
      "pincha aqui",
      "aquí",
      "aqui",
      "más",
      "mas",
      "más información",
      "más informacion",
      "mas información",
      "mas informacion",
      "este",
      "enlace",
      "este enlace",
      "empezar",
    ],
  ),
  (
    "pt",
    &[
      "clique aqui",
      "ir",
      "mais informação",
      "mais informações",
      "mais",
      "veja mais",
    ],
  ),
  (
    "ko",
    &[
      "여기",
      "여기를 클릭",
      "클릭",
      "링크",
      "자세히",
      "자세히 보기",
      "계속",
      "이동",
      "전체 보기",
    ],
  ),
  (
    "sv",
    &["här", "klicka här", "läs mer", "mer", "mer info", "mer information"],
  ),
  (
    "de",
    &[
      "klicke hier",
      "hier klicken",
      "hier",
      "mehr",
      "siehe",
      "dies",
      "das",
      "weiterlesen",
    ],
  ),
  (
    "ta",
    &[
      "அடுத்த பக்கம்",
      "மறுபக்கம்",
      "முந்தைய பக்கம்",
      "முன்பக்கம்",
      "மேலும் அறிக",
      "மேலும் தகவலுக்கு",
      "மேலும் தரவுகளுக்கு",
      "தயவுசெய்து இங்கே அழுத்தவும்",
      "இங்கே கிளிக் செய்யவும்",
    ],
  ),
  (
    "fa",
    &[
      "اطلاعات بیشتر",
      "اطلاعات",
      "این",
      "اینجا بزنید",
      "اینجا کلیک کنید",
      "اینجا",
      "برو",
      "بیشتر بخوانید",
      "بیشتر بدانید",
      "بیشتر",
      "شروع",
    ],
  ),
];

/// `link-text`: links say where they go.
#[must_use]
pub fn link_text(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "link-text";
  const PASS: &str = "Links have descriptive text";
  const FAIL: &str = "Links do not have descriptive text";
  let category = AuditCategory::Seo;

  let items: Vec<AuditItem> = artifacts
    .anchors
    .iter()
    .filter(|anchor| link_text_is_non_descriptive(anchor, &artifacts.url))
    .map(|anchor| AuditItem {
      selector: anchor.selector.clone(),
      snippet: anchor.snippet.clone(),
      detail: anchor.text.trim().to_string(),
    })
    .collect();

  if items.is_empty() {
    passed(ID, category, PASS)
  } else {
    failed(ID, category, FAIL, None, items)
  }
}

pub(crate) fn link_text_is_non_descriptive(anchor: &Anchor, document_url: &str) -> bool {
  if anchor.href.is_empty() || has_rel_token(&anchor.rel, "nofollow") {
    return false;
  }
  let href = anchor.href.to_ascii_lowercase();
  if href.starts_with("javascript:") || href.starts_with("mailto:") {
    return false;
  }
  // An anchor pointing at the page it is on is a jump link, not a link
  // whose text has to describe a destination.
  if equal_ignoring_fragment(&anchor.href, document_url) {
    return false;
  }
  let search_term = anchor.text.trim().to_lowercase();
  if search_term.is_empty() {
    return false;
  }
  match anchor.text_lang.as_deref() {
    Some(lang) => {
      let lowered = lang.trim().to_ascii_lowercase();
      let primary = lowered.split(['-', '_']).next().unwrap_or(&lowered);
      NON_DESCRIPTIVE_LINK_TEXTS
        .iter()
        .find(|(key, _)| *key == primary)
        .is_some_and(|(_, texts)| texts.contains(&search_term.as_str()))
    },
    None => NON_DESCRIPTIVE_LINK_TEXTS
      .iter()
      .any(|(_, texts)| texts.contains(&search_term.as_str())),
  }
}

fn equal_ignoring_fragment(a: &str, b: &str) -> bool {
  let (Ok(mut a), Ok(mut b)) = (url::Url::parse(a), url::Url::parse(b)) else {
    return false;
  };
  a.set_fragment(None);
  b.set_fragment(None);
  a == b
}

/// `http-status-code`: the main document did not answer 4xx or 5xx.
///
/// `None` when no main-document response is known, which is the whole
/// of the difficulty: the arithmetic is a range check, and the status
/// is the part that has to be carried here from the network log.
///
/// Ported from `core/audits/seo/http-status-code.js`.
#[must_use]
pub fn http_status_code(artifacts: &Artifacts) -> Option<AuditResult> {
  const ID: &str = "http-status-code";
  const PASS: &str = "Page has successful HTTP status code";
  const FAIL: &str = "Page has unsuccessful HTTP status code";
  let category = AuditCategory::Seo;

  let status = artifacts.main_document.as_ref()?.status_code;
  Some(if (400..=599).contains(&status) {
    failed(ID, category, FAIL, Some(&status.to_string()), Vec::new())
  } else {
    passed(ID, category, PASS)
  })
}

/// The crawlers `is-crawlable` asks about. `None` is the generic one,
/// which reads the `robots` meta and an unprefixed `X-Robots-Tag`.
pub(crate) const BOT_USER_AGENTS: [Option<&str>; 5] = [
  None,
  Some("Googlebot"),
  Some("bingbot"),
  Some("DuckDuckBot"),
  Some("archive.org_bot"),
];

/// Directives that keep a page out of an index.
const BLOCKLIST: [&str; 2] = ["noindex", "none"];

const ROBOTS_HEADER: &str = "x-robots-tag";
const UNAVAILABLE_AFTER: &str = "unavailable_after";

/// `is-crawlable`: at least one crawler may still index the page.
///
/// Three sources can block, and the audit only fails when ALL FIVE bots
/// are blocked by at least one of them: a `robots` meta (or one named
/// for a specific bot), an `X-Robots-Tag` response header (optionally
/// prefixed with a user agent), and `/robots.txt`.
///
/// `None` when no main-document response is known: two of the three
/// sources are then unreadable, and a verdict from the third alone is
/// the wrong answer rather than a partial one.
///
/// Ported from `core/audits/seo/is-crawlable.js`; the `robots.txt`
/// half is [`robots`].
#[must_use]
pub fn is_crawlable(artifacts: &Artifacts) -> Option<AuditResult> {
  const ID: &str = "is-crawlable";
  const PASS: &str = "Page isn’t blocked from indexing";
  const FAIL: &str = "Page is blocked from indexing";
  let category = AuditCategory::Seo;

  let main = artifacts.main_document.as_ref()?;
  let parsed = artifacts
    .robots_txt
    .as_ref()
    .and_then(|file| file.content.as_ref())
    .zip(robots_txt_url(&main.url))
    .map(|(content, url)| (robots::Robots::parse(&url, content), url));

  let mut blocked = 0usize;
  let mut generic = Vec::new();
  for user_agent in BOT_USER_AGENTS {
    let directives = blocking_directives(user_agent, artifacts, main, parsed.as_ref());
    if !directives.is_empty() {
      blocked += 1;
    }
    if user_agent.is_none() {
      generic = directives;
    }
  }

  Some(if blocked == BOT_USER_AGENTS.len() {
    failed(ID, category, FAIL, None, generic)
  } else {
    passed(ID, category, PASS)
  })
}

/// Everything blocking `user_agent`, as the elements and lines that did it.
fn blocking_directives(
  user_agent: Option<&str>,
  artifacts: &Artifacts,
  main: &MainDocument,
  robots: Option<&(robots::Robots, String)>,
) -> Vec<AuditItem> {
  let mut items = Vec::new();

  // Metas named for this specific bot override generic `robots` metas,
  // and EVERY matching tag in the winning set is checked so a second
  // `<meta name="robots" content="noindex">` after `follow` is caught.
  let matching_metas: Vec<&Meta> = if let Some(agent) = user_agent {
    let named: Vec<&Meta> = artifacts
      .metas
      .iter()
      .filter(|meta| meta.name.eq_ignore_ascii_case(agent))
      .collect();
    if named.is_empty() {
      artifacts
        .metas
        .iter()
        .filter(|meta| meta.name.eq_ignore_ascii_case("robots"))
        .collect()
    } else {
      named
    }
  } else {
    artifacts
      .metas
      .iter()
      .filter(|meta| meta.name.eq_ignore_ascii_case("robots"))
      .collect()
  };

  for meta in matching_metas {
    if has_blocking_directive(&meta.content) {
      items.push(AuditItem {
        selector: meta.selector.clone(),
        snippet: format!("<meta name=\"{}\" content=\"{}\" />", meta.name, meta.content),
        detail: meta.content.clone(),
      });
    }
  }

  for header in &main.response_headers {
    if !header.name.eq_ignore_ascii_case(ROBOTS_HEADER) {
      continue;
    }
    // A prefix naming a DIFFERENT bot is not this bot's business; no
    // prefix at all applies to every bot. Matching is case-insensitive.
    let prefix = header_directive_user_agent(&header.value);
    let matches_bot = match (&prefix, user_agent) {
      (None, _) => true,
      (Some(prefixed_bot), Some(agent)) => prefixed_bot.trim().eq_ignore_ascii_case(agent),
      (Some(_), None) => false,
    };
    if !matches_bot {
      continue;
    }
    let directives = if prefix.is_some() {
      header
        .value
        .split_once(':')
        .map_or_else(|| header.value.trim(), |(_, rest)| rest.trim())
        .to_string()
    } else {
      header.value.trim().to_string()
    };
    if !has_blocking_directive(&directives) {
      continue;
    }
    items.push(AuditItem {
      selector: String::new(),
      snippet: format!("{}: {}", header.name, header.value),
      detail: header.value.clone(),
    });
  }

  if let Some((robots, url)) = robots
    // A URL this file does not govern answers `None`, which the audit
    // reads as blocking -- upstream negates `undefined` and lands in
    // the same place.
    && robots.is_allowed(&main.url, user_agent) != Some(true)
  {
    // Looked up against the generic agent's rules whichever bot was
    // asked about, matching upstream's argument-less call.
    let line = robots.matching_line_number(&main.url, None);
    items.push(AuditItem {
      selector: String::new(),
      snippet: url.clone(),
      detail: format!("line {line}"),
    });
  }

  items
}

/// `<meta name="robots" content="noindex, nofollow">`: any one directive
/// in the list can block.
fn has_blocking_directive(directives: &str) -> bool {
  directives.split(',').map(str::to_lowercase).any(|directive| {
    let directive = directive.trim();
    BLOCKLIST.contains(&directive) || is_unavailable(directive)
  })
}

/// `unavailable_after: <date>` blocks once that date has passed.
pub(crate) fn is_unavailable(directive: &str) -> bool {
  let Some((field, date)) = directive.split_once(':') else {
    return false;
  };
  if field != UNAVAILABLE_AFTER {
    return false;
  }
  let now = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX));
  parse_directive_date(date).is_some_and(|when| when < now)
}

/// Seconds since the epoch for the date formats `unavailable_after` is
/// written in.
pub(crate) fn parse_directive_date(value: &str) -> Option<i64> {
  let value = value.trim().to_lowercase();
  parse_iso_8601(&value).or_else(|| parse_rfc_1123(&value))
}

const MONTHS: [&str; 12] = [
  "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// `2010-06-25`, optionally `T15:00:00` and a zone.
fn parse_iso_8601(value: &str) -> Option<i64> {
  let (date, rest) = value.split_once(['t', ' ']).unwrap_or((value, ""));
  let mut parts = date.split('-');
  let year: i64 = parts.next()?.parse().ok()?;
  let month: i64 = parts.next()?.parse().ok()?;
  let day: i64 = parts.next()?.parse().ok()?;
  if parts.next().is_some() || !(1..=12).contains(&month) {
    return None;
  }

  let (time, zone) = split_zone(rest);
  let seconds = if time.is_empty() { 0 } else { parse_time(time)? };
  Some(days_from_civil(year, month, day) * 86_400 + seconds - zone_offset(zone)?)
}

/// `[sun,] 25 jun 2010 15:00:00 pst`.
fn parse_rfc_1123(value: &str) -> Option<i64> {
  let flattened = value.replace(',', " ");
  let mut tokens = flattened.split_whitespace().peekable();
  if !tokens.peek()?.starts_with(|c: char| c.is_ascii_digit()) {
    tokens.next();
  }
  let day: i64 = tokens.next()?.parse().ok()?;
  let name = tokens.next()?;
  let month = i64::try_from(MONTHS.iter().position(|m| name.starts_with(m))?).ok()? + 1;
  let year: i64 = tokens.next()?.parse().ok()?;
  let seconds = match tokens.next() {
    Some(time) => parse_time(time)?,
    None => 0,
  };
  Some(days_from_civil(year, month, day) * 86_400 + seconds - zone_offset(tokens.next().unwrap_or(""))?)
}

/// Split a time from the zone that may follow it with no separator
/// (`15:00:00z`, `15:00:00+01:00`).
fn split_zone(value: &str) -> (&str, &str) {
  value
    .find(['z', '+'])
    .or_else(|| value.rfind('-'))
    .and_then(|at| value.split_at_checked(at))
    .unwrap_or((value, ""))
}

/// `hh:mm` or `hh:mm:ss`, with any fractional seconds discarded.
fn parse_time(value: &str) -> Option<i64> {
  let value = value.split('.').next()?;
  let mut parts = value.split(':');
  let hours: i64 = parts.next()?.trim().parse().ok()?;
  let minutes: i64 = parts.next()?.parse().ok()?;
  let seconds: i64 = match parts.next() {
    Some(s) => s.parse().ok()?,
    None => 0,
  };
  Some(hours * 3600 + minutes * 60 + seconds)
}

/// The zone abbreviations RFC 2822 lists as obsolete and still in use,
/// against the hours to SUBTRACT from a local reading to reach UTC.
const NAMED_ZONES: [(&str, i64); 13] = [
  ("", 0),
  ("z", 0),
  ("ut", 0),
  ("utc", 0),
  ("gmt", 0),
  ("est", -5),
  ("edt", -4),
  ("cst", -6),
  ("cdt", -5),
  ("mst", -7),
  ("mdt", -6),
  ("pst", -8),
  ("pdt", -7),
];

/// Seconds to subtract from a local reading to reach UTC.
fn zone_offset(zone: &str) -> Option<i64> {
  let zone = zone.trim();
  match NAMED_ZONES.iter().find(|(name, _)| *name == zone) {
    Some((_, hours)) => Some(hours * 3600),
    None => parse_numeric_zone(zone),
  }
}

/// `+0100`, `-08:00`.
fn parse_numeric_zone(zone: &str) -> Option<i64> {
  let (sign, rest) = match zone.strip_prefix('+') {
    Some(rest) => (1, rest),
    None => (-1, zone.strip_prefix('-')?),
  };
  let digits: String = rest.chars().filter(char::is_ascii_digit).collect();
  if digits.len() != 4 {
    return None;
  }
  let (hours, minutes) = digits.split_at_checked(2)?;
  let hours: i64 = hours.parse().ok()?;
  let minutes: i64 = minutes.parse().ok()?;
  Some(sign * (hours * 3600 + minutes * 60))
}

/// Days from 1970-01-01 to `y-m-d`, by Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
  let year = if month <= 2 { year - 1 } else { year };
  let era = if year >= 0 { year } else { year - 399 } / 400;
  let year_of_era = year - era * 400;
  let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
  let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
  era * 146_097 + day_of_era - 719_468
}

/// The `googlebot` in `X-Robots-Tag: googlebot: noindex`, if there is
/// one. `unavailable_after:` looks the same and is not one.
pub(crate) fn header_directive_user_agent(value: &str) -> Option<String> {
  // Upstream's `/^([^,:]+):/`: at least one character, none of them a
  // comma, then a colon.
  let head = value.split(':').next()?;
  if head.is_empty() || head.len() == value.len() || head.contains(',') {
    return None;
  }
  if head.trim().eq_ignore_ascii_case(UNAVAILABLE_AFTER) {
    return None;
  }
  Some(head.trim().to_string())
}

/// `robots-txt`: validates `/robots.txt` HTTP status (fails on 5xx) and syntax.
///
/// Marks `NotApplicable` when no `/robots.txt` was fetched or the server
/// returned a 4xx (such as 404).
#[must_use]
pub fn robots_txt(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "robots-txt";
  const PASS: &str = "`robots.txt` is valid";
  const FAIL: &str = "`robots.txt` is not valid";
  let category = AuditCategory::Seo;

  let Some(file) = &artifacts.robots_txt else {
    return not_applicable(ID, category, PASS);
  };
  if let Some(status) = file.status {
    if (500..=599).contains(&status) {
      return failed(
        ID,
        category,
        FAIL,
        Some(&format!("`robots.txt` returned HTTP {status}")),
        Vec::new(),
      );
    }
    if (400..=499).contains(&status) {
      return not_applicable(ID, category, PASS);
    }
  }
  let Some(content) = &file.content else {
    return if file.status.is_some_and(|s| (200..=299).contains(&s)) {
      passed(ID, category, PASS)
    } else {
      not_applicable(ID, category, PASS)
    };
  };

  let items = validate_robots_txt_syntax(content);

  if items.is_empty() {
    passed(ID, category, PASS)
  } else {
    failed(
      ID,
      category,
      FAIL,
      Some(&format!("{} syntax error(s) in robots.txt", items.len())),
      items,
    )
  }
}

fn validate_robots_txt_syntax(content: &str) -> Vec<AuditItem> {
  let mut items = Vec::new();
  let mut seen_user_agent = false;

  for (idx, raw_line) in content.lines().enumerate() {
    let line_no = idx + 1;
    let without_comment = raw_line.split_once('#').map_or(raw_line, |(head, _)| head);
    let trimmed = without_comment.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if trimmed.is_empty() {
      continue;
    }

    let Some((raw_field, raw_value)) = trimmed.split_once(':') else {
      items.push(AuditItem {
        selector: String::new(),
        snippet: format!("line {line_no}: {trimmed}"),
        detail: "Syntax not understood (missing `:`)".into(),
      });
      continue;
    };

    let field = raw_field.trim().to_ascii_lowercase();
    let value = raw_value.trim();

    match field.as_str() {
      "user-agent" => {
        seen_user_agent = true;
        if value.is_empty() {
          items.push(AuditItem {
            selector: String::new(),
            snippet: format!("line {line_no}: {trimmed}"),
            detail: "No user-agent specified".into(),
          });
        }
      },
      "allow" | "disallow" | "crawl-delay" | "clean-param" | "noindex" => {
        if !seen_user_agent {
          items.push(AuditItem {
            selector: String::new(),
            snippet: format!("line {line_no}: {trimmed}"),
            detail: format!("`{raw_field}` directive appears before any `User-agent`"),
          });
        }
      },
      "sitemap" => {
        let valid_sitemap = url::Url::parse(value).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"));
        if !valid_sitemap {
          items.push(AuditItem {
            selector: String::new(),
            snippet: format!("line {line_no}: {trimmed}"),
            detail: "Invalid `Sitemap` URL (must be an absolute http/https URL)".into(),
          });
        }
      },
      "host" => {
        if value.is_empty() {
          items.push(AuditItem {
            selector: String::new(),
            snippet: format!("line {line_no}: {trimmed}"),
            detail: "Empty `Host` directive".into(),
          });
        }
      },
      _ => {
        items.push(AuditItem {
          selector: String::new(),
          snippet: format!("line {line_no}: {trimmed}"),
          detail: format!("Unknown directive `{}`", raw_field.trim()),
        });
      },
    }
  }
  items
}

/// `structured-data` (`Informative`): validates `<script type="application/ld+json">`
/// JSON syntax and `@context` / `@type` presence.
///
/// Marks `NotApplicable` when no structured data blocks are present.
#[must_use]
pub fn structured_data(artifacts: &Artifacts) -> AuditResult {
  const ID: &str = "structured-data";
  const PASS: &str = "Structured data is valid";
  const WARN: &str = "Structured data has issues";
  let category = AuditCategory::Seo;

  if artifacts.structured_data.is_empty() {
    return not_applicable(ID, category, "No structured data found");
  }

  let mut items = Vec::new();
  for (idx, block) in artifacts.structured_data.iter().enumerate() {
    let label = format!("script[type=\"application/ld+json\"]:nth-of-type({})", idx + 1);
    let raw = block.raw.trim();
    if raw.is_empty() {
      if block.valid_json {
        if !block.has_context {
          items.push(AuditItem {
            selector: label.clone(),
            snippet: block.kind.clone(),
            detail: "JSON-LD block is missing `@context`".into(),
          });
        }
        if !block.has_type {
          items.push(AuditItem {
            selector: label,
            snippet: block.kind.clone(),
            detail: "JSON-LD block is missing `@type`".into(),
          });
        }
      } else {
        let detail = block
          .error
          .clone()
          .unwrap_or_else(|| "Empty or invalid JSON-LD block".into());
        items.push(AuditItem {
          selector: label,
          snippet: block.kind.clone(),
          detail,
        });
      }
      continue;
    }

    let preview: String = raw.chars().take(120).collect();
    match serde_json::from_str::<serde_json::Value>(raw) {
      Err(err) => {
        items.push(AuditItem {
          selector: label,
          snippet: preview,
          detail: format!("Invalid JSON-LD syntax: {err}"),
        });
      },
      Ok(value) => {
        let (has_context, has_type) = inspect_json_ld(&value);
        if !has_context {
          items.push(AuditItem {
            selector: label.clone(),
            snippet: preview.clone(),
            detail: "JSON-LD block is missing `@context`".into(),
          });
        }
        if !has_type {
          items.push(AuditItem {
            selector: label,
            snippet: preview,
            detail: "JSON-LD block is missing `@type`".into(),
          });
        }
      },
    }
  }

  if items.is_empty() {
    informative(
      ID,
      category,
      PASS,
      true,
      Some(&format!(
        "{} valid JSON-LD block(s) found",
        artifacts.structured_data.len()
      )),
      Vec::new(),
    )
  } else {
    informative(
      ID,
      category,
      WARN,
      false,
      Some(&format!("{} structured data issue(s) found", items.len())),
      items,
    )
  }
}

fn inspect_json_ld(value: &serde_json::Value) -> (bool, bool) {
  let mut has_context = false;
  let mut has_type = false;
  let entries: Vec<&serde_json::Value> = match value {
    serde_json::Value::Array(arr) => arr.iter().collect(),
    other => vec![other],
  };
  for entry in entries {
    let Some(obj) = entry.as_object() else {
      continue;
    };
    if obj.contains_key("@context") {
      has_context = true;
    }
    if obj.contains_key("@type") {
      has_type = true;
    }
    if let Some(graph) = obj.get("@graph").and_then(serde_json::Value::as_array) {
      for node in graph {
        if node.as_object().is_some_and(|g| g.contains_key("@type")) {
          has_type = true;
        }
      }
    }
  }
  (has_context, has_type)
}

/// `/robots.txt` on `document_url`'s origin, when that origin can
/// serve one at all. `about:blank` and `data:` documents cannot, and
/// neither can a page opened from disk.
#[must_use]
pub fn robots_txt_url(document_url: &str) -> Option<String> {
  let base = url::Url::parse(document_url).ok()?;
  if !matches!(base.scheme(), "http" | "https") {
    return None;
  }
  base.join("/robots.txt").ok().map(String::from)
}
