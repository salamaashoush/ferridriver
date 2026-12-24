//! Console and page errors a change brought.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ferridriver::events::{ListenerId, PageEvent};
use ferridriver::observed::ObservedFilter;
use ferridriver::page::Page;

use super::probes::PageState;
use crate::types::{Annotation, AnnotationIntent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ObservedError {
  uncaught: bool,
  pub(super) signature: u32,
}

fn observed_error(event: &PageEvent) -> Option<ObservedError> {
  match event {
    PageEvent::Console(msg) => console_error(msg),
    PageEvent::PageError(error) => Some(page_error(error)),
    _ => None,
  }
}

fn console_error(msg: &ferridriver::console_message::ConsoleMessage) -> Option<ObservedError> {
  let counts =
    msg.type_str().eq_ignore_ascii_case("error") && !is_ignorable_favicon_error(msg.text(), &msg.location().url);
  counts.then(|| ObservedError {
    uncaught: false,
    signature: fnv1a(msg.text()),
  })
}

fn page_error(error: &ferridriver::web_error::WebError) -> ObservedError {
  ObservedError {
    uncaught: true,
    signature: fnv1a(&error.error().message),
  }
}

/// 32 bits, so the value survives a round trip through a JavaScript number.
fn fnv1a(text: &str) -> u32 {
  text.bytes().fold(0x811c_9dc5, |hash, byte| {
    (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
  })
}

/// Errors the current document has reported, as far as the page's history still holds them.
pub(super) fn document_errors(page: &Page) -> Vec<ObservedError> {
  let console = page.console_messages(ObservedFilter::SinceNavigation);
  let uncaught = page.page_errors(ObservedFilter::SinceNavigation);
  console
    .iter()
    .filter_map(console_error)
    .chain(uncaught.iter().map(page_error))
    .collect()
}

/// Collects errors as they happen. The page's own history is capped, so its length cannot tell how
/// many arrived.
pub(super) struct ErrorWatch<'a> {
  page: &'a Page,
  listeners: [ListenerId; 2],
  seen: Arc<Mutex<Vec<ObservedError>>>,
}

impl<'a> ErrorWatch<'a> {
  /// Watch from `since_ms` on the browser's clock: an error logged just before may still be on its
  /// way here.
  pub(super) fn start(page: &'a Page, since_ms: f64) -> Self {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let callback = Arc::new(move |event: PageEvent| {
      if let PageEvent::Console(ref msg) = event
        && Duration::from_millis(msg.timestamp()).as_secs_f64() * 1000.0 < since_ms
      {
        return;
      }
      if let Some(error) = observed_error(&event) {
        sink.lock().unwrap_or_else(PoisonError::into_inner).push(error);
      }
    });
    let watch = || {
      let callback = Arc::clone(&callback);
      move |event| callback(event)
    };
    Self {
      page,
      listeners: [page.on("console", watch()), page.on("pageerror", watch())],
      seen,
    }
  }

  pub(super) fn finish(self) -> Vec<ObservedError> {
    std::mem::take(&mut *self.seen.lock().unwrap_or_else(PoisonError::into_inner))
  }
}

impl Drop for ErrorWatch<'_> {
  fn drop(&mut self) {
    for id in self.listeners {
      self.page.off(id);
    }
  }
}

/// `(console errors, uncaught errors)` to hold against `pin`.
///
/// Errors raised while verifying always count. Older ones count only when the document was loaded
/// after capture: in a document patched in place they may stem from a half-finished edit that a
/// later one fixed, and no event ever retracts them. An error the page already reported at
/// capture is not a regression, except for a bug pin, which asks for it to be gone.
pub(super) fn new_errors(
  pin: &Annotation,
  state: &PageState,
  recent: &[ObservedError],
  document: &[ObservedError],
) -> (usize, usize) {
  let baseline = pin.baseline.as_ref();
  let reloaded = baseline.is_some_and(|before| (before.document_origin_ms - state.document_origin_ms).abs() > 1.0);
  let known = |error: &&ObservedError| {
    pin.intent != AnnotationIntent::Bug && baseline.is_some_and(|before| before.known_errors.contains(&error.signature))
  };
  let count = |errors: &[ObservedError], uncaught: bool| {
    errors
      .iter()
      .filter(|error| error.uncaught == uncaught && !known(error))
      .count()
  };
  let total = |uncaught: bool| {
    let since_load = if reloaded { count(document, uncaught) } else { 0 };
    count(recent, uncaught).max(since_load)
  };
  (total(false), total(true))
}

/// Returns `true` for harmless browser `/favicon.ico` 404 console errors that should
/// not fail Mode C post-settle verification guardrails.
#[must_use]
pub(crate) fn is_ignorable_favicon_error(text: &str, location_url: &str) -> bool {
  let url_lower = location_url.to_ascii_lowercase();
  let text_lower = text.to_ascii_lowercase();
  let is_favicon =
    url_lower.contains("/favicon.ico") || url_lower.ends_with("favicon.ico") || text_lower.contains("favicon.ico");
  if !is_favicon {
    return false;
  }
  text_lower.contains("404") || text_lower.contains("failed to load resource")
}
