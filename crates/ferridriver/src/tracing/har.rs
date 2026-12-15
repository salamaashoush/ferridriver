//! HAR 1.2 recording, serialization, cookie/query parsing, and zip/JSON archive export.

use std::path::PathBuf;

use crate::error::{FerriError, Result};
use crate::network::Request;
use crate::url_matcher::UrlMatcher;

/// `content` policy for `startHar` — whether (and how) response bodies
/// are stored. Mirrors Playwright's `'embed' | 'attach' | 'omit'`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HarContentPolicy {
  /// Inline the body in `content.text` (base64 for binary).
  Embed,
  /// Store bodies as separate resources named `<sha1>.<ext>`, referenced
  /// from the entry via `content._file` — inside the archive for a
  /// `.zip` HAR, next to the `.har` file (or in `resourcesDir`)
  /// otherwise.
  Attach,
  /// Drop bodies entirely.
  Omit,
}

/// `mode` for `startHar`. Mirrors Playwright's `'full' | 'minimal'`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HarMode {
  Full,
  Minimal,
}

/// Options bag for [`crate::tracing::Tracing::start_har`].
#[derive(Default)]
pub struct StartHarOptions {
  pub content: Option<HarContentPolicy>,
  pub mode: Option<HarMode>,
  pub url_filter: Option<UrlMatcher>,
  /// Where `attach`ed bodies are written for a non-zip HAR. Defaults to
  /// the HAR file's directory. Incompatible with a `.zip` path.
  pub resources_dir: Option<PathBuf>,
}

/// Live recorder state, stored per-context on [`crate::state::BrowserState`]
/// between `start_har` and `stop_har` (or, for
/// `routeFromHAR(update: true)`, until context close).
pub struct HarRecorder {
  pub path: PathBuf,
  pub content: HarContentPolicy,
  pub mode: HarMode,
  pub url_filter: UrlMatcher,
  /// Resource directory override for non-zip `attach` recordings.
  pub resources_dir: Option<PathBuf>,
  /// Index into the context's `network_log` at recording start; only
  /// requests appended after this point are written.
  pub start_len: usize,
  /// When set, only requests whose capture-time `page_guid` matches are
  /// written — the page-scoped `page.routeFromHAR({update: true})`
  /// recorder (Playwright's `HarTracer` `page` filter).
  pub page_filter: Option<String>,
}

/// Build the recorder a context's `recordHar` option asks for.
///
/// Same defaulting as `startHar`, because it is the same archive: a
/// `.zip` path attaches bodies as separate entries, anything else
/// embeds them, and the deprecated `omitContent` still means `omit`.
/// `start_len` is zero — `recordHar` covers the context's whole life,
/// unlike `startHar`, which begins where it was called.
#[must_use]
pub fn recorder_for_record_har(options: &crate::options::RecordHarOptions) -> HarRecorder {
  let default_content = if is_zip_path(&options.path) {
    HarContentPolicy::Attach
  } else {
    HarContentPolicy::Embed
  };
  let content = match options.content {
    Some(crate::options::RecordHarContent::Omit) => HarContentPolicy::Omit,
    Some(crate::options::RecordHarContent::Embed) => HarContentPolicy::Embed,
    Some(crate::options::RecordHarContent::Attach) => HarContentPolicy::Attach,
    None if options.omit_content == Some(true) => HarContentPolicy::Omit,
    None => default_content,
  };
  HarRecorder {
    path: options.path.clone(),
    content,
    mode: match options.mode {
      Some(crate::options::RecordHarMode::Minimal) => HarMode::Minimal,
      _ => HarMode::Full,
    },
    url_filter: options.url_filter.clone().unwrap_or_else(UrlMatcher::any),
    resources_dir: None,
    start_len: 0,
    page_filter: None,
  }
}

pub(super) fn is_zip_path(path: &std::path::Path) -> bool {
  path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

/// Serialize the recorded requests and write the archive to the
/// recorder's path — a zip (`har.har` + `<sha1>.<ext>` body entries)
/// for a `.zip` path, a JSON file plus a resources directory of
/// attached bodies otherwise. Shared by [`Tracing::stop_har`] and the
/// context-close flush of `routeFromHAR(update: true)` recorders.
///
/// # Errors
///
/// Errors if serialization or any filesystem write fails.
/// Snapshot each live page's `document.title` keyed by capture-time page
/// guid, for `log.pages[].title`. Playwright captures the title from
/// `document.title` at the page's load lifecycle events; snapshotting at
/// flush yields the settled title (the final value Playwright's per-page
/// entry would hold). Pages that error (closed, opaque origin) are
/// skipped — their entry keeps the HAR "unknown" empty string.
pub(crate) async fn collect_page_titles(pages: &[crate::backend::AnyPage]) -> rustc_hash::FxHashMap<String, String> {
  let mut titles = rustc_hash::FxHashMap::default();
  for page in pages {
    if let Ok(Some(title)) = page.title().await {
      titles.insert(page.page_guid(), title);
    }
  }
  titles
}

pub(crate) async fn flush_recorder(
  recorder: &HarRecorder,
  requests: &[Request],
  page_titles: &rustc_hash::FxHashMap<String, String>,
  scoped_secrets: Option<&crate::secret_fill::ScopedSecretStore>,
) -> Result<()> {
  let mut attachments: Vec<(String, Vec<u8>)> = Vec::new();
  let archive = build_har(requests, recorder, page_titles, scoped_secrets, &mut attachments).await;
  let json = serialize_har_redacted(&archive, scoped_secrets, None)?;

  if is_zip_path(&recorder.path) {
    use std::io::Write;
    let file = std::fs::File::create(&recorder.path)
      .map_err(|e| FerriError::backend(format!("create HAR zip {}: {e}", recorder.path.display())))?;
    let mut writer = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let zip_err = |e: zip::result::ZipError| FerriError::backend(format!("write HAR zip: {e}"));
    writer.start_file("har.har", opts).map_err(zip_err)?;
    writer
      .write_all(json.as_bytes())
      .map_err(|e| FerriError::backend(format!("write HAR zip: {e}")))?;
    let mut written = rustc_hash::FxHashSet::default();
    for (name, bytes) in &attachments {
      if !written.insert(name.clone()) {
        continue;
      }
      writer.start_file(name.as_str(), opts).map_err(zip_err)?;
      writer
        .write_all(bytes)
        .map_err(|e| FerriError::backend(format!("write HAR zip: {e}")))?;
    }
    writer.finish().map_err(zip_err)?;
    return Ok(());
  }

  std::fs::write(&recorder.path, json)
    .map_err(|e| FerriError::backend(format!("write HAR {}: {e}", recorder.path.display())))?;
  if !attachments.is_empty() {
    let resources_dir = recorder.resources_dir.clone().unwrap_or_else(|| {
      recorder
        .path
        .parent()
        .map_or_else(|| PathBuf::from("."), std::path::Path::to_path_buf)
    });
    std::fs::create_dir_all(&resources_dir)
      .map_err(|e| FerriError::backend(format!("create HAR resources dir {}: {e}", resources_dir.display())))?;
    let mut written = rustc_hash::FxHashSet::default();
    for (name, bytes) in &attachments {
      if !written.insert(name.clone()) {
        continue;
      }
      let target = resources_dir.join(name);
      std::fs::write(&target, bytes)
        .map_err(|e| FerriError::backend(format!("write HAR resource {}: {e}", target.display())))?;
    }
  }
  Ok(())
}

async fn build_har(
  requests: &[Request],
  recorder: &HarRecorder,
  page_titles: &rustc_hash::FxHashMap<String, String>,
  scoped_secrets: Option<&crate::secret_fill::ScopedSecretStore>,
  attachments: &mut Vec<(String, Vec<u8>)>,
) -> HarArchive {
  let mut entries = Vec::new();
  // `log.pages` in first-seen order, keyed by the capture-time page
  // guid; each entry gets a matching `pageref` (`harTracer.ts` keeps
  // `_pageEntries` the same way). Requests without a page identity
  // (e.g. synthesized route requests) carry no pageref.
  let mut pages: Vec<HarPageOut> = Vec::new();
  let mut page_index: rustc_hash::FxHashMap<String, usize> = rustc_hash::FxHashMap::default();
  for req in requests {
    if !recorder.url_filter.matches(req.url()) {
      continue;
    }
    let entry = build_entry(req, recorder, scoped_secrets, attachments).await;
    if let Some(guid) = req.page_guid() {
      let pageref = format!("page@{guid}");
      if !page_index.contains_key(guid) {
        page_index.insert(guid.to_string(), pages.len());
        pages.push(HarPageOut {
          started_date_time: entry.started_date_time.clone(),
          id: pageref.clone(),
          title: page_titles.get(guid).cloned().unwrap_or_default(),
          page_timings: HarPageTimings {
            on_content_load: -1.0,
            on_load: -1.0,
          },
        });
      }
      entries.push(HarEntryOut {
        pageref: Some(pageref),
        ..entry
      });
    } else {
      entries.push(entry);
    }
  }
  HarArchive {
    log: HarLogOut {
      version: "1.2",
      creator: HarCreator {
        name: "ferridriver",
        version: env!("CARGO_PKG_VERSION"),
      },
      pages: (!pages.is_empty()).then_some(pages),
      entries,
    },
  }
}

/// Serialize `archive` to pretty JSON and redact any active static/ephemeral
/// secrets BEFORE bytes reach disk.
fn serialize_har_redacted(
  archive: &HarArchive,
  scoped_secrets: Option<&crate::secret_fill::ScopedSecretStore>,
  extra_secrets: Option<&crate::response::Secrets>,
) -> Result<String> {
  let raw = serde_json::to_string_pretty(archive).map_err(|e| FerriError::backend(format!("serialize HAR: {e}")))?;
  Ok(redact_har_text(&raw, scoped_secrets, extra_secrets))
}

/// Apply `scoped_secrets` (including ephemeral TOTP/OTP codes) and optional
/// `Secrets` to a HAR text string before flushing.
fn redact_har_text(
  text: &str,
  scoped_secrets: Option<&crate::secret_fill::ScopedSecretStore>,
  extra_secrets: Option<&crate::response::Secrets>,
) -> String {
  let after_scoped = match scoped_secrets {
    Some(store) => store.redact(text),
    None => std::borrow::Cow::Borrowed(text),
  };
  match extra_secrets.filter(|s| !s.is_empty()) {
    Some(secrets) => secrets.redact(&after_scoped).into_owned(),
    None => after_scoped.into_owned(),
  }
}

/// Returns `true` when `mime_type` represents text-like content safe to
/// UTF-8-redact before writing to disk.
fn is_text_mime(mime_type: &str) -> bool {
  let essence = mime_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
  essence.starts_with("text/")
    || essence.contains("json")
    || essence.contains("xml")
    || essence.contains("javascript")
    || essence.contains("ecmascript")
    || essence.contains("x-www-form-urlencoded")
    || essence.contains("graphql")
}

/// Redact response bytes in place when they are UTF-8 text and a secret store
/// is active.
fn redact_body_bytes(
  bytes: Vec<u8>,
  mime_type: &str,
  scoped_secrets: Option<&crate::secret_fill::ScopedSecretStore>,
) -> Vec<u8> {
  let Some(store) = scoped_secrets else {
    return bytes;
  };
  if bytes.is_empty() || !is_text_mime(mime_type) {
    return bytes;
  }
  match std::str::from_utf8(&bytes) {
    Ok(text) => match store.redact(text) {
      std::borrow::Cow::Borrowed(_) => bytes,
      std::borrow::Cow::Owned(redacted) => redacted.into_bytes(),
    },
    Err(_) => bytes,
  }
}

/// Peer/TLS metadata that harTracer stores on the entry (not the
/// response object): serverIPAddress, `_serverPort`, `_securityDetails`.
#[derive(Default)]
struct ServerMeta {
  server_ip_address: Option<String>,
  server_port: Option<u16>,
  security_details: Option<HarSecurityDetailsOut>,
}

/// Build the HAR `response` object plus the entry-level server metadata
/// for a request. `None` response yields the HAR "no response" shape
/// (`harTracer.ts` default response) and empty metadata.
async fn build_response(
  req: &Request,
  recorder: &HarRecorder,
  scoped_secrets: Option<&crate::secret_fill::ScopedSecretStore>,
  attachments: &mut Vec<(String, Vec<u8>)>,
) -> (HarResponseOut, ServerMeta) {
  // A request still waiting for its response, or a response still
  // arriving (an event stream never ends), is recorded as far as it got.
  // Waiting would hold the export open for good; Playwright's harTracer
  // likewise reads the body and server details only once a request
  // finishes.
  let Some(resp) = req.existing_response().await else {
    return (HarResponseOut::empty(), ServerMeta::default());
  };
  let finished = resp.is_finished().await;
  // Prefer the raw (extra-info) headers: CDP strips `Set-Cookie` from the
  // `responseReceived` headers, so response cookies live only here.
  // Playwright reads these via `internalRawResponseHeaders`.
  let mut resp_headers = resp.headers_array().await;
  if let Some(store) = scoped_secrets {
    store.scrub_header_entries(&mut resp_headers);
  }
  let headers: Vec<HarHeaderOut> = resp_headers
    .iter()
    .map(|h| HarHeaderOut {
      name: h.name.clone(),
      value: h.value.clone(),
    })
    .collect();
  let mime_type = resp_headers
    .iter()
    .find(|h| h.name.eq_ignore_ascii_case("content-type"))
    .map_or_else(|| "x-unknown".to_string(), |h| h.value.clone());
  let content = if finished {
    build_content(&resp, &mime_type, recorder.content, scoped_secrets, attachments).await
  } else {
    HarContentOut {
      size: -1,
      mime_type: mime_type.clone(),
      text: None,
      encoding: None,
      file: None,
    }
  };
  // Response cookies: parse each Set-Cookie header (harTracer.ts:640).
  let cookies = resp_headers
    .iter()
    .filter(|h| h.name.eq_ignore_ascii_case("set-cookie"))
    .filter_map(|h| har_parse_cookie(&h.value))
    .collect();
  let mut meta = ServerMeta::default();
  if finished {
    if let Some(addr) = resp.server_addr().await {
      meta.server_ip_address = Some(addr.ip_address);
      meta.server_port = Some(addr.port);
    }
    // Only attach when the backend reported at least one field — an
    // all-empty details object (WebKit reports one for plain http) would
    // serialize to `{}`, which Playwright never emits.
    meta.security_details = resp.security_details().await.and_then(|d| {
      let out = HarSecurityDetailsOut {
        protocol: d.protocol,
        subject_name: d.subject_name,
        issuer: d.issuer,
        valid_from: d.valid_from,
        valid_to: d.valid_to,
      };
      let empty = out.protocol.is_none()
        && out.subject_name.is_none()
        && out.issuer.is_none()
        && out.valid_from.is_none()
        && out.valid_to.is_none();
      (!empty).then_some(out)
    });
  }
  // Playwright uses the backend-reported protocol (`h2`, `http/1.1`),
  // falling back to the HAR default when absent. Only await the finished
  // version when the response already finished; an open stream must not
  // block HAR export.
  let http_version = if finished {
    resp.http_version().await
  } else {
    resp.http_version_now().await
  }
  .unwrap_or_else(|| "HTTP/1.1".to_string());
  (
    HarResponseOut {
      status: resp.status(),
      status_text: resp.status_text().to_string(),
      http_version,
      cookies,
      headers,
      content,
      redirect_url: String::new(),
      headers_size: -1,
      body_size: -1,
    },
    meta,
  )
}

/// Derive the HAR `timings` object and total time for an entry from the
/// backend timing samples. `minimal` mode omits the phase detail
/// (Playwright's slimMode / omitTiming, `-1` per HAR convention); `full`
/// derives dns/connect/ssl/wait/receive exactly like `harTracer.ts`
/// (`dns = domainLookupEnd - domainLookupStart`, etc.; `-1` when a
/// boundary sample is absent). Total = sum of the positive phases
/// (`computeHarEntryTotalTime`).
fn build_timings(mode: HarMode, timing: &crate::network::RequestTiming) -> (HarTimings, f64) {
  let phase = |end: f64, start: f64| -> f64 {
    if end >= 0.0 && start >= 0.0 {
      (end - start).max(0.0)
    } else {
      -1.0
    }
  };
  if mode == HarMode::Minimal {
    let total = if timing.response_end >= 0.0 {
      timing.response_end
    } else {
      0.0
    };
    return (
      HarTimings {
        dns: None,
        connect: None,
        ssl: None,
        send: -1.0,
        wait: -1.0,
        receive: -1.0,
      },
      total,
    );
  }
  let timings = HarTimings {
    dns: Some(phase(timing.domain_lookup_end, timing.domain_lookup_start)),
    connect: Some(phase(timing.connect_end, timing.connect_start)),
    ssl: Some(phase(timing.connect_end, timing.secure_connection_start)),
    send: 0.0,
    wait: phase(timing.response_start, timing.request_start),
    receive: phase(timing.response_end, timing.response_start),
  };
  let total = [
    timings.dns,
    timings.connect,
    timings.ssl,
    Some(timings.wait),
    Some(timings.receive),
  ]
  .into_iter()
  .flatten()
  .filter(|v| *v > 0.0)
  .sum();
  (timings, total)
}

pub(super) async fn build_entry(
  req: &Request,
  recorder: &HarRecorder,
  scoped_secrets: Option<&crate::secret_fill::ScopedSecretStore>,
  attachments: &mut Vec<(String, Vec<u8>)>,
) -> HarEntryOut {
  // Raw (extra-info) request headers when available — Playwright's
  // `internalRawRequestHeaders`; the `Cookie` header only rides here on
  // backends that strip it from the provisional set.
  let mut raw_request_headers = req.headers_array().await;
  if let Some(store) = scoped_secrets {
    store.scrub_header_entries(&mut raw_request_headers);
  }
  let request_headers: Vec<HarHeaderOut> = raw_request_headers
    .iter()
    .map(|h| HarHeaderOut {
      name: h.name.clone(),
      value: h.value.clone(),
    })
    .collect();
  let find_header = |name: &str| -> Option<String> {
    raw_request_headers
      .iter()
      .find(|h| h.name.eq_ignore_ascii_case(name))
      .map(|h| h.value.clone())
  };
  let post_data = req.post_data().map(|text| HarPostData {
    mime_type: find_header("content-type").unwrap_or_else(|| "application/octet-stream".to_string()),
    text: match scoped_secrets {
      Some(store) => store.redact(&text).into_owned(),
      None => text,
    },
  });

  // Request cookies come from the `Cookie:` header (harTracer.ts:304):
  // each `;`-separated pair is one cookie.
  let request_cookies =
    find_header("cookie").map_or_default(|value| value.split(';').filter_map(har_parse_cookie).collect());

  let (response_out, server_meta) = build_response(req, recorder, scoped_secrets, attachments).await;
  let ServerMeta {
    server_ip_address,
    server_port,
    security_details,
  } = server_meta;

  let timing = req.timing();
  let (timings, total_time) = build_timings(recorder.mode, &timing);
  let started_date_time = match std::time::Duration::try_from_secs_f64(timing.start_time / 1000.0) {
    Ok(since_epoch) if timing.start_time > 0.0 => {
      epoch_ms_to_iso8601(i64::try_from(since_epoch.as_millis()).unwrap_or(i64::MAX))
    },
    _ => now_iso8601(),
  };

  let redacted_url = match scoped_secrets {
    Some(store) => store.redact(req.url()).into_owned(),
    None => req.url().to_string(),
  };
  let mut qs = query_pairs(req.url());
  if let Some(store) = scoped_secrets {
    for pair in &mut qs {
      pair.name = store.redact(&pair.name).into_owned();
      pair.value = store.redact(&pair.value).into_owned();
    }
  }

  HarEntryOut {
    started_date_time,
    time: total_time,
    pageref: None,
    request: HarRequestOut {
      method: req.method().to_string(),
      url: redacted_url,
      http_version: "HTTP/1.1".to_string(),
      cookies: request_cookies,
      headers: request_headers,
      query_string: qs,
      post_data,
      headers_size: -1,
      body_size: -1,
    },
    response: response_out,
    cache: HarCache {},
    timings,
    server_ip_address,
    server_port,
    security_details,
  }
}

/// Parse one cookie string (a request `Cookie:` segment or a full
/// `Set-Cookie` value) into a HAR cookie, porting
/// `harTracer.ts::parseCookie`: the first `name=value` pair is the
/// cookie, subsequent `;`-separated pairs are attributes. `None` for an
/// entirely blank input.
fn har_parse_cookie(raw: &str) -> Option<HarCookieOut> {
  let mut pairs = raw.split(';').map(|p| {
    p.split_once('=').map_or_else(
      || (p.trim().to_string(), String::new()),
      |(k, v)| (k.trim().to_string(), v.trim().to_string()),
    )
  });
  let (name, value) = pairs.next()?;
  if name.is_empty() && value.is_empty() {
    return None;
  }
  let mut cookie = HarCookieOut {
    name,
    value,
    path: None,
    domain: None,
    expires: None,
    http_only: None,
    secure: None,
    same_site: None,
  };
  for (attr, attr_value) in pairs {
    match attr.to_ascii_lowercase().as_str() {
      "domain" => cookie.domain = Some(attr_value),
      "path" => cookie.path = Some(attr_value),
      "expires" => {
        cookie.expires = httpdate::parse_http_date(&attr_value).ok().map(|when| {
          let ms = when
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
          epoch_ms_to_iso8601(ms)
        });
      },
      "max-age" => {
        if let Ok(secs) = attr_value.parse::<i64>() {
          let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
          cookie.expires = Some(epoch_ms_to_iso8601(now.saturating_add(secs.saturating_mul(1000))));
        }
      },
      "httponly" => cookie.http_only = Some(true),
      "secure" => cookie.secure = Some(true),
      "samesite" => cookie.same_site = Some(attr_value),
      _ => {},
    }
  }
  Some(cookie)
}

async fn build_content(
  resp: &crate::network::Response,
  mime_type: &str,
  policy: HarContentPolicy,
  scoped_secrets: Option<&crate::secret_fill::ScopedSecretStore>,
  attachments: &mut Vec<(String, Vec<u8>)>,
) -> HarContentOut {
  if policy == HarContentPolicy::Omit {
    return HarContentOut {
      size: 0,
      mime_type: mime_type.to_string(),
      text: None,
      encoding: None,
      file: None,
    };
  }
  match resp.body().await {
    Ok(raw_bytes) => {
      let bytes = redact_body_bytes(raw_bytes, mime_type, scoped_secrets);
      let size = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
      if policy == HarContentPolicy::Attach {
        // `<sha1hex>.<ext>` naming mirrors `harTracer.ts:563` —
        // `calculateSha1(buffer) + '.' + (mime.getExtension(...) || 'dat')`.
        let name = format!("{}.{}", sha1_hex(&bytes), mime_extension(mime_type));
        attachments.push((name.clone(), bytes));
        return HarContentOut {
          size,
          mime_type: mime_type.to_string(),
          text: None,
          encoding: None,
          file: Some(name),
        };
      }
      if let Ok(text) = std::str::from_utf8(&bytes) {
        let safe_text = match scoped_secrets {
          Some(store) => store.redact(text).into_owned(),
          None => text.to_string(),
        };
        HarContentOut {
          size: i64::try_from(safe_text.len()).unwrap_or(i64::MAX),
          mime_type: mime_type.to_string(),
          text: Some(safe_text),
          encoding: None,
          file: None,
        }
      } else {
        use base64::Engine;
        HarContentOut {
          size,
          mime_type: mime_type.to_string(),
          text: Some(base64::engine::general_purpose::STANDARD.encode(&bytes)),
          encoding: Some("base64".to_string()),
          file: None,
        }
      }
    },
    Err(_) => HarContentOut {
      size: 0,
      mime_type: mime_type.to_string(),
      text: None,
      encoding: None,
      file: None,
    },
  }
}

/// Hex sha1, the identity every Playwright artifact is named by:
/// resource bodies inside a trace, embedded sources, and the ids a test
/// runner derives for its tests.
#[must_use]
pub fn sha1_hex(bytes: &[u8]) -> String {
  use sha1::{Digest, Sha1};
  let digest = Sha1::digest(bytes);
  let mut out = String::with_capacity(40);
  for byte in digest {
    use std::fmt::Write;
    let _ = write!(out, "{byte:02x}");
  }
  out
}

/// File extension for an attached body, from its mime type. Mirrors the
/// `mime.getExtension(...) || 'dat'` fallback in `harTracer.ts:563` for
/// the types browsers commonly emit.
fn mime_extension(mime_type: &str) -> &'static str {
  let essence = mime_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
  match essence.as_str() {
    "text/html" => "html",
    "text/css" => "css",
    "text/plain" => "txt",
    "text/xml" | "application/xml" => "xml",
    "text/csv" => "csv",
    "text/markdown" => "md",
    "text/javascript" | "application/javascript" | "application/x-javascript" => "js",
    "application/json" => "json",
    "application/pdf" => "pdf",
    "application/zip" => "zip",
    "application/wasm" => "wasm",
    "image/png" => "png",
    "image/jpeg" => "jpeg",
    "image/gif" => "gif",
    "image/webp" => "webp",
    "image/svg+xml" => "svg",
    "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
    "image/avif" => "avif",
    "font/woff" | "application/font-woff" => "woff",
    "font/woff2" => "woff2",
    "font/ttf" => "ttf",
    "font/otf" => "otf",
    "audio/mpeg" => "mp3",
    "audio/wav" => "wav",
    "audio/ogg" => "ogg",
    "video/mp4" => "mp4",
    "video/webm" => "webm",
    _ => "dat",
  }
}

/// Decoded query pairs for a HAR entry's `queryString` (harTracer.ts
/// derives them from `new URL(request.url).searchParams`).
fn query_pairs(url: &str) -> Vec<HarHeaderOut> {
  let Some(query) = url.split_once('?').map(|(_, rest)| rest) else {
    return Vec::new();
  };
  let query = query.split('#').next().unwrap_or("");
  query
    .split('&')
    .filter(|pair| !pair.is_empty())
    .map(|pair| {
      let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
      HarHeaderOut {
        name: percent_decode(name),
        value: percent_decode(value),
      }
    })
    .collect()
}

/// Decode `%XX` escapes and `+`-as-space (application/x-www-form-urlencoded).
fn percent_decode(input: &str) -> String {
  let bytes = input.as_bytes();
  let mut out = Vec::with_capacity(bytes.len());
  let mut i = 0;
  while i < bytes.len() {
    match bytes[i] {
      b'+' => {
        out.push(b' ');
        i += 1;
      },
      b'%' if i + 2 < bytes.len() => {
        let hex = |b: u8| (b as char).to_digit(16);
        if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
          && let Ok(byte) = u8::try_from(hi * 16 + lo)
        {
          out.push(byte);
          i += 3;
        } else {
          out.push(bytes[i]);
          i += 1;
        }
      },
      other => {
        out.push(other);
        i += 1;
      },
    }
  }
  String::from_utf8_lossy(&out).into_owned()
}

/// Case-insensitive header lookup — CDP lowercases header names but
/// `WebKit` and `BiDi` deliver them as sent (`Content-Type`), and a HAR
/// recorded with `mimeType: x-unknown` replays as a download instead of
/// a rendered document.
/// Format the current wall-clock time as an ISO-8601 UTC string with
/// millisecond precision (`YYYY-MM-DDTHH:MM:SS.mmmZ`). Uses the civil-
/// from-days algorithm so no date dependency is needed.
#[must_use]
pub fn now_iso8601() -> String {
  let now = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap_or_default();
  epoch_ms_to_iso8601(i64::try_from(now.as_millis()).unwrap_or(i64::MAX))
}

/// Format Unix-epoch milliseconds as ISO-8601 with millisecond
/// precision (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
#[must_use]
pub fn epoch_ms_to_iso8601(total_ms: i64) -> String {
  let secs = total_ms.div_euclid(1000);
  let ms = total_ms.rem_euclid(1000);
  let days = secs.div_euclid(86_400);
  let tod = secs.rem_euclid(86_400);
  let (hour, minute, second) = (tod / 3600, (tod % 3600) / 60, tod % 60);
  let (year, month, day) = civil_from_days(days);
  format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}

/// Howard Hinnant's `civil_from_days`: convert a day count since the Unix
/// epoch into a `(year, month, day)` Gregorian date.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
  let z = z + 719_468;
  let era = z.div_euclid(146_097);
  let doe = z.rem_euclid(146_097);
  let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
  let y = yoe + era * 400;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
  let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
  (if m <= 2 { y + 1 } else { y }, m, d)
}

// ── HAR 1.2 serialization shapes ──────────────────────────────────────

#[derive(serde::Serialize)]
struct HarArchive {
  log: HarLogOut,
}

#[derive(serde::Serialize)]
struct HarLogOut {
  version: &'static str,
  creator: HarCreator,
  #[serde(skip_serializing_if = "Option::is_none")]
  pages: Option<Vec<HarPageOut>>,
  entries: Vec<HarEntryOut>,
}

#[derive(serde::Serialize)]
struct HarCreator {
  name: &'static str,
  version: &'static str,
}

/// `log.pages[]` entry — one per page whose traffic appears in the log
/// (`harTracer.ts::_createPageEntry`). `title` and the `pageTimings`
/// load samples are not tracked by the network log, so they carry the
/// HAR spec's "unknown" values (empty string / -1), same as Playwright
/// before its page-lifecycle events fill them in.
#[derive(serde::Serialize)]
struct HarPageOut {
  #[serde(rename = "startedDateTime")]
  started_date_time: String,
  id: String,
  title: String,
  #[serde(rename = "pageTimings")]
  page_timings: HarPageTimings,
}

#[derive(serde::Serialize)]
struct HarPageTimings {
  #[serde(rename = "onContentLoad")]
  on_content_load: f64,
  #[serde(rename = "onLoad")]
  on_load: f64,
}

#[derive(serde::Serialize)]
pub(super) struct HarEntryOut {
  #[serde(rename = "startedDateTime")]
  started_date_time: String,
  time: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  pageref: Option<String>,
  request: HarRequestOut,
  response: HarResponseOut,
  cache: HarCache,
  timings: HarTimings,
  /// Resolved peer IP (`harTracer.ts:238`). Omitted when the backend
  /// did not surface an address.
  #[serde(rename = "serverIPAddress", skip_serializing_if = "Option::is_none")]
  server_ip_address: Option<String>,
  #[serde(rename = "_serverPort", skip_serializing_if = "Option::is_none")]
  server_port: Option<u16>,
  #[serde(rename = "_securityDetails", skip_serializing_if = "Option::is_none")]
  security_details: Option<HarSecurityDetailsOut>,
}

#[derive(serde::Serialize)]
struct HarRequestOut {
  method: String,
  url: String,
  #[serde(rename = "httpVersion")]
  http_version: String,
  cookies: Vec<HarCookieOut>,
  headers: Vec<HarHeaderOut>,
  #[serde(rename = "queryString")]
  query_string: Vec<HarHeaderOut>,
  #[serde(rename = "postData", skip_serializing_if = "Option::is_none")]
  post_data: Option<HarPostData>,
  #[serde(rename = "headersSize")]
  headers_size: i64,
  #[serde(rename = "bodySize")]
  body_size: i64,
}

/// A HAR cookie (`trace/src/har.ts::Cookie`). `expires` is an ISO-8601
/// string, matching `harTracer.ts::parseCookie`.
#[derive(serde::Serialize)]
struct HarCookieOut {
  name: String,
  value: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  path: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  domain: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  expires: Option<String>,
  #[serde(rename = "httpOnly", skip_serializing_if = "Option::is_none")]
  http_only: Option<bool>,
  #[serde(skip_serializing_if = "Option::is_none")]
  secure: Option<bool>,
  #[serde(rename = "sameSite", skip_serializing_if = "Option::is_none")]
  same_site: Option<String>,
}

/// TLS certificate summary (`trace/src/har.ts::SecurityDetails`).
#[derive(serde::Serialize)]
struct HarSecurityDetailsOut {
  #[serde(skip_serializing_if = "Option::is_none")]
  protocol: Option<String>,
  #[serde(rename = "subjectName", skip_serializing_if = "Option::is_none")]
  subject_name: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  issuer: Option<String>,
  #[serde(rename = "validFrom", skip_serializing_if = "Option::is_none")]
  valid_from: Option<f64>,
  #[serde(rename = "validTo", skip_serializing_if = "Option::is_none")]
  valid_to: Option<f64>,
}

#[derive(serde::Serialize)]
struct HarPostData {
  #[serde(rename = "mimeType")]
  mime_type: String,
  text: String,
}

#[derive(serde::Serialize)]
struct HarResponseOut {
  status: i64,
  #[serde(rename = "statusText")]
  status_text: String,
  #[serde(rename = "httpVersion")]
  http_version: String,
  cookies: Vec<HarCookieOut>,
  headers: Vec<HarHeaderOut>,
  content: HarContentOut,
  #[serde(rename = "redirectURL")]
  redirect_url: String,
  #[serde(rename = "headersSize")]
  headers_size: i64,
  #[serde(rename = "bodySize")]
  body_size: i64,
}

impl HarResponseOut {
  fn empty() -> Self {
    Self {
      status: 0,
      status_text: String::new(),
      http_version: "HTTP/1.1".to_string(),
      cookies: Vec::new(),
      headers: Vec::new(),
      content: HarContentOut {
        size: 0,
        mime_type: "x-unknown".to_string(),
        text: None,
        encoding: None,
        file: None,
      },
      redirect_url: String::new(),
      headers_size: -1,
      body_size: -1,
    }
  }
}

#[derive(serde::Serialize)]
struct HarContentOut {
  size: i64,
  #[serde(rename = "mimeType")]
  mime_type: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  text: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  encoding: Option<String>,
  /// `attach` policy: resource file name (`<sha1>.<ext>`) holding the
  /// body — a zip entry for `.zip` archives, a sibling file otherwise.
  #[serde(rename = "_file", skip_serializing_if = "Option::is_none")]
  file: Option<String>,
}

#[derive(serde::Serialize)]
struct HarHeaderOut {
  name: String,
  value: String,
}

#[derive(serde::Serialize)]
struct HarCache {}

#[derive(serde::Serialize)]
struct HarTimings {
  /// DNS lookup phase (`harTracer.ts:606`). `None` in minimal mode.
  #[serde(skip_serializing_if = "Option::is_none")]
  dns: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  connect: Option<f64>,
  #[serde(skip_serializing_if = "Option::is_none")]
  ssl: Option<f64>,
  send: f64,
  wait: f64,
  receive: f64,
}

#[cfg(test)]
mod har_cookie_tests {
  use super::har_parse_cookie;

  #[test]
  fn request_cookie_name_value_only() {
    let c = har_parse_cookie(" sid=abc").expect("cookie");
    assert_eq!(c.name, "sid");
    assert_eq!(c.value, "abc");
    assert!(c.path.is_none() && c.domain.is_none() && c.expires.is_none());
  }

  #[test]
  fn set_cookie_attributes_parsed() {
    let c = har_parse_cookie("sid=x; Domain=example.com; Path=/app; Secure; HttpOnly; SameSite=Lax").expect("cookie");
    assert_eq!(c.name, "sid");
    assert_eq!(c.domain.as_deref(), Some("example.com"));
    assert_eq!(c.path.as_deref(), Some("/app"));
    assert_eq!(c.secure, Some(true));
    assert_eq!(c.http_only, Some(true));
    assert_eq!(c.same_site.as_deref(), Some("Lax"));
  }

  #[test]
  fn expires_becomes_iso8601() {
    let c = har_parse_cookie("a=b; Expires=Wed, 01 Jan 2031 00:00:00 GMT").expect("cookie");
    assert_eq!(c.expires.as_deref(), Some("2031-01-01T00:00:00.000Z"));
  }

  #[test]
  fn max_age_is_relative_iso8601() {
    let c = har_parse_cookie("a=b; Max-Age=3600").expect("cookie");
    // Non-empty ISO string roughly one hour ahead of now.
    assert!(c.expires.is_some_and(|e| e.ends_with('Z') && e.contains('T')));
  }

  #[test]
  fn blank_segment_is_none() {
    assert!(har_parse_cookie("   ").is_none());
  }

  #[test]
  fn pre_flush_har_redaction_scrubs_static_secrets_and_ephemeral_otp_codes() {
    use super::{
      HarArchive, HarCache, HarContentOut, HarCreator, HarEntryOut, HarHeaderOut, HarLogOut, HarPostData,
      HarRequestOut, HarResponseOut, HarTimings, redact_body_bytes, serialize_har_redacted,
    };

    let mut store = crate::secret_fill::ScopedSecretStore::new();
    store.insert("AUTH_KEY", "bearer_secret_xyz", vec!["https://api.example.com".into()]);
    store.register_ephemeral_redaction("LOGIN_OTP", "618429");
    let extra = crate::response::Secrets::new([("EXTRA_TOK".to_string(), "tok_extra_777".to_string())]);

    let body = redact_body_bytes(
      br#"{"token":"bearer_secret_xyz","otp":"618429"}"#.to_vec(),
      "application/json; charset=utf-8",
      Some(&store),
    );
    let body_text = String::from_utf8(body).expect("utf8");
    assert!(!body_text.contains("bearer_secret_xyz"), "{body_text}");
    assert!(!body_text.contains("618429"), "{body_text}");

    // Binary payloads (e.g. PNG) are left untouched.
    let png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a];
    assert_eq!(redact_body_bytes(png.clone(), "image/png", Some(&store)), png);

    let archive = HarArchive {
      log: HarLogOut {
        version: "1.2",
        creator: HarCreator {
          name: "ferridriver",
          version: "0.0.0",
        },
        pages: None,
        entries: vec![HarEntryOut {
          started_date_time: "2026-01-01T00:00:00.000Z".into(),
          time: 10.0,
          pageref: None,
          request: HarRequestOut {
            method: "POST".into(),
            url: "https://api.example.com/verify?code=618429".into(),
            http_version: "HTTP/1.1".into(),
            cookies: Vec::new(),
            headers: vec![HarHeaderOut {
              name: "Authorization".into(),
              value: "Bearer bearer_secret_xyz".into(),
            }],
            query_string: vec![HarHeaderOut {
              name: "code".into(),
              value: "618429".into(),
            }],
            post_data: Some(HarPostData {
              mime_type: "application/json".into(),
              text: r#"{"otp":"618429","extra":"tok_extra_777"}"#.into(),
            }),
            headers_size: -1,
            body_size: -1,
          },
          response: HarResponseOut {
            status: 200,
            status_text: "OK".into(),
            http_version: "HTTP/1.1".into(),
            cookies: Vec::new(),
            headers: vec![HarHeaderOut {
              name: "X-Echo".into(),
              value: "tok_extra_777".into(),
            }],
            content: HarContentOut {
              size: i64::try_from(body_text.len()).unwrap_or(0),
              mime_type: "application/json".into(),
              text: Some(body_text),
              encoding: None,
              file: None,
            },
            redirect_url: String::new(),
            headers_size: -1,
            body_size: -1,
          },
          cache: HarCache {},
          timings: HarTimings {
            dns: None,
            connect: None,
            ssl: None,
            send: 0.0,
            wait: 10.0,
            receive: 0.0,
          },
          server_ip_address: None,
          server_port: None,
          security_details: None,
        }],
      },
    };

    let json = serialize_har_redacted(&archive, Some(&store), Some(&extra)).expect("serialize");
    assert!(!json.contains("bearer_secret_xyz"), "{json}");
    assert!(!json.contains("618429"), "{json}");
    assert!(!json.contains("tok_extra_777"), "{json}");
    assert!(json.contains("<secret>AUTH_KEY</secret>"), "{json}");
    assert!(json.contains("<secret>LOGIN_OTP</secret>"), "{json}");
    assert!(json.contains("<secret>EXTRA_TOK</secret>"), "{json}");
  }
}
