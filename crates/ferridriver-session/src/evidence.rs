//! Unified secret-redacted evidence stream (`evidence.subscribe`).
//!
//! Subscribes to [`ferridriver::events::ContextEvent`]s across every page of a
//! context (`console`, `weberror`, `request`, `response`, `requestfinished`,
//! `requestfailed`, `page`, `pageclose`, `pageload`, `framenavigated`) and
//! streams [`EventPayload::Evidence`] entries scrubbed through the host's
//! [`Secrets`] redactor before crossing the wire.
//!
//! Event callbacks only enqueue onto an unbounded channel and never block the
//! browser backend's event loop.

use std::sync::Arc;

use ferridriver::events::{ContextEvent, ListenerId};
use ferridriver::response::Secrets;
use ferridriver::{Browser, Page};
use rustc_hash::FxHashMap;
use tokio::sync::mpsc;

use crate::dispatch::EventSink;
use crate::drive::{Outcome, key, now_millis, open_pages, parse};
use crate::protocol::{EventPayload, EvidenceEntry, EvidenceSubscribeRequest};

/// Upper bound on tracked in-flight network requests to prevent unbounded
/// memory growth if requests stall without finishing.
const MAX_PENDING_REQUESTS: usize = 2048;

/// Truncate `text` to at most `max_bytes` bytes on a valid UTF-8 boundary.
#[must_use]
pub(crate) fn truncate_utf8(text: &str, max_bytes: usize) -> String {
  if max_bytes == 0 {
    return String::new();
  }
  if text.len() <= max_bytes {
    return text.to_owned();
  }
  let mut end = max_bytes;
  while end > 0 && !text.is_char_boundary(end) {
    end -= 1;
  }
  text.get(..end).unwrap_or_default().to_owned()
}

fn redact_and_truncate(text: &str, secrets: &Secrets, max_bytes: usize) -> String {
  // Always redact BEFORE truncating so a secret straddling `max_bytes` cannot
  // leak a partial prefix.
  let redacted = secrets.redact(text);
  truncate_utf8(&redacted, max_bytes)
}

fn redact_headers(headers: &mut [(String, String)], secrets: &Secrets) {
  for (name, value) in headers {
    if let std::borrow::Cow::Owned(redacted) = secrets.redact(name) {
      *name = redacted;
    }
    if let std::borrow::Cow::Owned(redacted) = secrets.redact(value) {
      *value = redacted;
    }
  }
}

/// Scrub every string field of `entry` through `secrets` and enforce
/// `max_text_bytes` on free-form text fields.
pub(crate) fn redact_entry(entry: &mut EvidenceEntry, secrets: &Secrets, max_text_bytes: usize) {
  match entry {
    EvidenceEntry::Console { text, url, .. } => {
      *text = redact_and_truncate(text, secrets, max_text_bytes);
      if let Some(u) = url.as_mut()
        && let std::borrow::Cow::Owned(redacted) = secrets.redact(u)
      {
        *u = redacted;
      }
    },
    EvidenceEntry::Network {
      url,
      mime_type,
      failure,
      request_headers,
      response_headers,
      ..
    } => {
      if let std::borrow::Cow::Owned(redacted) = secrets.redact(url) {
        *url = redacted;
      }
      if let Some(mime) = mime_type.as_mut()
        && let std::borrow::Cow::Owned(redacted) = secrets.redact(mime)
      {
        *mime = redacted;
      }
      if let Some(err) = failure.as_mut() {
        *err = redact_and_truncate(err, secrets, max_text_bytes);
      }
      redact_headers(request_headers, secrets);
      redact_headers(response_headers, secrets);
    },
    EvidenceEntry::Navigation { url, title, .. } => {
      if let std::borrow::Cow::Owned(redacted) = secrets.redact(url) {
        *url = redacted;
      }
      *title = redact_and_truncate(title, secrets, max_text_bytes);
    },
  }
}

struct PendingNetwork {
  started_ms: u64,
  status: Option<u16>,
  mime_type: Option<String>,
  request_headers: Vec<(String, String)>,
  response_headers: Vec<(String, String)>,
}

/// Keeps context event listeners active and holds page wrappers alive for the
/// lifetime of an `evidence.subscribe` stream.
struct EvidenceWatch {
  context: ferridriver::context::ContextRef,
  listeners: Vec<ListenerId>,
  rx: mpsc::UnboundedReceiver<ContextEvent>,
  held: Vec<Arc<Page>>,
}

impl EvidenceWatch {
  async fn start(browser: &Browser, composite_key: &str, request: &EvidenceSubscribeRequest) -> Self {
    let context = ferridriver::context::ContextRef::new_async(Arc::clone(browser.state()), composite_key.to_string())
      .await
      .with_browser(browser.clone());
    let (tx, rx) = mpsc::unbounded_channel();

    let mut names: Vec<&'static str> = vec!["page", "pageclose", "close"];
    if request.console {
      names.push("console");
      names.push("weberror");
    }
    if request.network {
      names.push("request");
      names.push("response");
      names.push("requestfinished");
      names.push("requestfailed");
    }
    if request.navigation {
      names.push("pageload");
      names.push("framenavigated");
    }

    let listeners = names
      .into_iter()
      .map(|name| {
        let tx = tx.clone();
        context.on(
          name,
          Arc::new(move |event| {
            let _ = tx.send(event);
          }),
        )
      })
      .collect();

    let held = context.pages();
    Self {
      context,
      listeners,
      rx,
      held,
    }
  }

  fn refresh_held(&mut self) {
    self.held = self.context.pages();
  }
}

impl Drop for EvidenceWatch {
  fn drop(&mut self) {
    for listener in self.listeners.drain(..) {
      self.context.off(listener);
    }
    self.held.clear();
  }
}

fn sorted_headers(map: &ferridriver::network::Headers) -> Vec<(String, String)> {
  let mut pairs: Vec<(String, String)> = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
  pairs.sort_by(|a, b| a.0.cmp(&b.0));
  pairs
}

fn compute_duration_ms(timing: ferridriver::network::RequestTiming, started_ms: u64, now_ms: u64) -> Option<u32> {
  if timing.response_end >= 0.0
    && let Ok(duration) = std::time::Duration::try_from_secs_f64(timing.response_end / 1000.0)
    && let Ok(ms) = u32::try_from(duration.as_millis())
  {
    return Some(ms);
  }
  u32::try_from(now_ms.saturating_sub(started_ms)).ok()
}

fn evict_if_full(pending: &mut FxHashMap<String, PendingNetwork>) {
  if pending.len() < MAX_PENDING_REQUESTS {
    return;
  }
  if let Some(oldest_key) = pending
    .iter()
    .min_by_key(|(_, entry)| entry.started_ms)
    .map(|(k, _)| k.clone())
  {
    pending.remove(&oldest_key);
  }
}

fn emit(events: &EventSink, mut entry: EvidenceEntry, secrets: &Secrets, max_text_bytes: usize) {
  redact_entry(&mut entry, secrets, max_text_bytes);
  events.send(EventPayload::Evidence { entry });
}

async fn emit_navigation(
  events: &EventSink,
  page: &Arc<Page>,
  event: &str,
  read_title: bool,
  secrets: &Secrets,
  max_text_bytes: usize,
) {
  let title = if read_title {
    page.inner().title().await.ok().flatten().unwrap_or_default()
  } else {
    String::new()
  };
  emit(
    events,
    EvidenceEntry::Navigation {
      page: page.main_frame().id().to_string(),
      ts_ms: now_millis(),
      event: event.to_owned(),
      url: page.url(),
      title,
    },
    secrets,
    max_text_bytes,
  );
}

fn record_request(pending: &mut FxHashMap<String, PendingNetwork>, req: &ferridriver::network::Request, headers: bool) {
  evict_if_full(pending);
  let request_headers = if headers {
    sorted_headers(&req.headers())
  } else {
    Vec::new()
  };
  pending.insert(
    req.id().to_owned(),
    PendingNetwork {
      started_ms: now_millis(),
      status: None,
      mime_type: None,
      request_headers,
      response_headers: Vec::new(),
    },
  );
}

fn record_response(
  pending: &mut FxHashMap<String, PendingNetwork>,
  response: &ferridriver::network::Response,
  include_headers: bool,
) {
  let req_id = response.request().id().to_owned();
  let headers = response.headers();
  let mime_type = headers
    .get("content-type")
    .map(|ct| ct.split(';').next().unwrap_or(ct).trim().to_owned());
  let response_headers = if include_headers {
    sorted_headers(&headers)
  } else {
    Vec::new()
  };
  let status = u16::try_from(response.status()).ok();
  let entry = pending.entry(req_id).or_insert_with(|| PendingNetwork {
    started_ms: now_millis(),
    status: None,
    mime_type: None,
    request_headers: Vec::new(),
    response_headers: Vec::new(),
  });
  entry.status = status;
  entry.mime_type = mime_type;
  entry.response_headers = response_headers;
}

async fn emit_network_terminal(
  pending: &mut FxHashMap<String, PendingNetwork>,
  events: &EventSink,
  page: &Arc<Page>,
  req: &ferridriver::network::Request,
  failed: bool,
  secrets: &Secrets,
  max_text_bytes: usize,
) {
  let now = now_millis();
  let tracked = pending.remove(req.id());
  let started_ms = tracked.as_ref().map_or(now, |t| t.started_ms);
  let duration_ms = compute_duration_ms(req.timing(), started_ms, now);
  let transfer_bytes = if failed {
    None
  } else {
    req.sizes().await.ok().map(|s| s.response_headers + s.response_body)
  };
  let failure = if failed {
    req.failure().or_else(|| Some("request failed".to_owned()))
  } else {
    None
  };
  let (status, mime_type, request_headers, response_headers) = match tracked {
    Some(t) => (t.status, t.mime_type, t.request_headers, t.response_headers),
    None => (None, None, Vec::new(), Vec::new()),
  };
  emit(
    events,
    EvidenceEntry::Network {
      page: page.main_frame().id().to_string(),
      request_id: req.id().to_owned(),
      ts_ms: now,
      method: req.method().to_owned(),
      url: req.url().to_owned(),
      status,
      duration_ms,
      mime_type,
      transfer_bytes,
      failure,
      request_headers,
      response_headers,
    },
    secrets,
    max_text_bytes,
  );
}

async fn handle_event(
  event: ContextEvent,
  request: &EvidenceSubscribeRequest,
  watch: &mut EvidenceWatch,
  pending: &mut FxHashMap<String, PendingNetwork>,
  events: &EventSink,
  secrets: &Secrets,
) -> bool {
  match event {
    ContextEvent::Close(_) => return false,
    ContextEvent::Page(page) => {
      watch.refresh_held();
      if request.navigation {
        emit_navigation(events, &page, "opened", true, secrets, request.max_text_bytes).await;
      }
    },
    ContextEvent::PageClose(page) => {
      watch.refresh_held();
      if request.navigation {
        emit_navigation(events, &page, "closed", false, secrets, request.max_text_bytes).await;
      }
    },
    ContextEvent::PageLoad(page) if request.navigation => {
      emit_navigation(events, &page, "load", true, secrets, request.max_text_bytes).await;
    },
    ContextEvent::FrameNavigated { page, frame_id } if request.navigation => {
      if **page.main_frame().id() == *frame_id {
        emit_navigation(events, &page, "navigated", true, secrets, request.max_text_bytes).await;
      }
    },
    ContextEvent::Console(msg) if request.console => {
      let page_id = msg.page().map_or_default(|p| p.main_frame().id().to_string());
      let loc = msg.location();
      let ts_ms = if msg.timestamp() > 0 {
        msg.timestamp()
      } else {
        now_millis()
      };
      emit(
        events,
        EvidenceEntry::Console {
          page: page_id,
          ts_ms,
          source: "console".to_owned(),
          level: msg.type_str().to_owned(),
          text: msg.text().to_owned(),
          url: (!loc.url.is_empty()).then(|| loc.url.clone()),
          line: (loc.line_number > 0).then_some(loc.line_number),
        },
        secrets,
        request.max_text_bytes,
      );
    },
    ContextEvent::WebError(err) if request.console => {
      let page_id = err.page().map_or_default(|p| p.main_frame().id().to_string());
      let details = err.error();
      let text = if !details.stack.is_empty() {
        details.stack.clone()
      } else if details.name.is_empty() {
        details.message.clone()
      } else {
        format!("{}: {}", details.name, details.message)
      };
      let loc = err.location();
      emit(
        events,
        EvidenceEntry::Console {
          page: page_id,
          ts_ms: now_millis(),
          source: "pageerror".to_owned(),
          level: "error".to_owned(),
          text,
          url: (!loc.url.is_empty()).then(|| loc.url.clone()),
          line: (loc.line_number > 0).then_some(loc.line_number),
        },
        secrets,
        request.max_text_bytes,
      );
    },
    ContextEvent::Request { request: req, .. } if request.network => {
      record_request(pending, &req, request.include_headers);
    },
    ContextEvent::Response { response, .. } if request.network => {
      record_response(pending, &response, request.include_headers);
    },
    ContextEvent::RequestFinished { page, request: req } if request.network => {
      emit_network_terminal(pending, events, &page, &req, false, secrets, request.max_text_bytes).await;
    },
    ContextEvent::RequestFailed { page, request: req } if request.network => {
      emit_network_terminal(pending, events, &page, &req, true, secrets, request.max_text_bytes).await;
    },
    _ => {},
  }
  true
}

/// Stream secret-redacted [`EventPayload::Evidence`] entries for `context`
/// until the client disconnects or the context closes.
pub(crate) async fn subscribe(
  browser: &Browser,
  context: &str,
  args: serde_json::Value,
  events: &EventSink,
  secrets: &Secrets,
) -> Outcome<()> {
  let request: EvidenceSubscribeRequest = parse("evidence.subscribe", args)?;
  let composite_key = key(browser, context)?;
  let mut watch = EvidenceWatch::start(browser, &composite_key, &request).await;

  if request.navigation {
    let (pages, _) = open_pages(browser, &composite_key).await?;
    for p in &pages {
      emit_navigation(events, p, "opened", true, secrets, request.max_text_bytes).await;
    }
  }

  let mut pending: FxHashMap<String, PendingNetwork> = FxHashMap::default();
  loop {
    let event = tokio::select! {
      () = events.closed() => break,
      ev = watch.rx.recv() => match ev {
        Some(ev) => ev,
        None => break,
      },
    };
    if !handle_event(event, &request, &mut watch, &mut pending, events, secrets).await {
      break;
    }
  }

  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn test_secrets() -> Secrets {
    Secrets::new([
      ("API_TOKEN".to_owned(), "tok_live_987654321".to_owned()),
      ("DB_PASS".to_owned(), "Sup3rS3cret!".to_owned()),
    ])
  }

  #[test]
  fn redacts_console_network_and_navigation_evidence_entries() {
    let secrets = test_secrets();

    let mut console = EvidenceEntry::Console {
      page: "P1".into(),
      ts_ms: 10,
      source: "console".into(),
      level: "error".into(),
      text: "auth failed with tok_live_987654321 and Sup3rS3cret!".into(),
      url: Some("https://app.example.com/login?token=tok_live_987654321".into()),
      line: Some(42),
    };
    redact_entry(&mut console, &secrets, 4000);
    let EvidenceEntry::Console { text, url, .. } = console else {
      panic!("expected console entry");
    };
    assert_eq!(
      text,
      "auth failed with <secret>API_TOKEN</secret> and <secret>DB_PASS</secret>"
    );
    assert_eq!(
      url.as_deref(),
      Some("https://app.example.com/login?token=<secret>API_TOKEN</secret>")
    );

    let mut network = EvidenceEntry::Network {
      page: "P1".into(),
      request_id: "r1".into(),
      ts_ms: 20,
      method: "GET".into(),
      url: "https://api.example.com/v1?key=tok_live_987654321".into(),
      status: Some(401),
      duration_ms: Some(12),
      mime_type: Some("application/json".into()),
      transfer_bytes: Some(128),
      failure: Some("rejected Sup3rS3cret!".into()),
      request_headers: vec![("authorization".into(), "Bearer tok_live_987654321".into())],
      response_headers: vec![("x-debug".into(), "Sup3rS3cret!".into())],
    };
    redact_entry(&mut network, &secrets, 4000);
    let EvidenceEntry::Network {
      url,
      failure,
      request_headers,
      response_headers,
      ..
    } = network
    else {
      panic!("expected network entry");
    };
    assert_eq!(url, "https://api.example.com/v1?key=<secret>API_TOKEN</secret>");
    assert_eq!(failure.as_deref(), Some("rejected <secret>DB_PASS</secret>"));
    assert_eq!(
      request_headers,
      vec![("authorization".into(), "Bearer <secret>API_TOKEN</secret>".into())]
    );
    assert_eq!(
      response_headers,
      vec![("x-debug".into(), "<secret>DB_PASS</secret>".into())]
    );

    let mut nav = EvidenceEntry::Navigation {
      page: "P1".into(),
      ts_ms: 30,
      event: "navigated".into(),
      url: "https://app.example.com/?t=tok_live_987654321".into(),
      title: "Welcome Sup3rS3cret!".into(),
    };
    redact_entry(&mut nav, &secrets, 4000);
    let EvidenceEntry::Navigation { url, title, .. } = nav else {
      panic!("expected navigation entry");
    };
    assert_eq!(url, "https://app.example.com/?t=<secret>API_TOKEN</secret>");
    assert_eq!(title, "Welcome <secret>DB_PASS</secret>");
  }

  #[test]
  fn redacts_before_truncating_so_secrets_straddling_limit_never_leak() {
    let secrets = test_secrets();
    let mut entry = EvidenceEntry::Console {
      page: "P1".into(),
      ts_ms: 1,
      source: "console".into(),
      level: "log".into(),
      // Secret starts at byte 8 and straddles a 16-byte truncation boundary.
      text: "prefix: tok_live_987654321 suffix".into(),
      url: None,
      line: None,
    };
    redact_entry(&mut entry, &secrets, 16);
    let EvidenceEntry::Console { text, .. } = entry else {
      panic!("expected console entry");
    };
    assert!(!text.contains("tok_live"), "secret prefix leaked: {text}");
    assert!(text.len() <= 16);
  }

  #[test]
  fn truncate_utf8_respects_multibyte_char_boundaries() {
    let s = "abc€def"; // '€' is 3 bytes (bytes 3..6)
    assert_eq!(truncate_utf8(s, 4), "abc");
    assert_eq!(truncate_utf8(s, 5), "abc");
    assert_eq!(truncate_utf8(s, 6), "abc€");
    assert_eq!(truncate_utf8(s, 0), "");
  }

  #[test]
  fn evicts_oldest_pending_request_when_at_capacity() {
    let mut map = FxHashMap::default();
    for i in 0..MAX_PENDING_REQUESTS {
      map.insert(
        format!("req-{i}"),
        PendingNetwork {
          started_ms: u64::try_from(i).unwrap() + 100,
          status: None,
          mime_type: None,
          request_headers: Vec::new(),
          response_headers: Vec::new(),
        },
      );
    }
    evict_if_full(&mut map);
    assert_eq!(map.len(), MAX_PENDING_REQUESTS - 1);
    assert!(!map.contains_key("req-0"));
    assert!(map.contains_key("req-1"));
  }
}
