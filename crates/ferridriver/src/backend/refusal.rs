//! What the browsers say when they turn a command down.
//!
//! Their wording is all that tells one refusal from another, so this is
//! where it is read, one function for each protocol. An error of our own
//! has a variant of [`FerriError`] instead.

use crate::backend::common::ENGINE_MISSING;
use crate::error::FerriError;

/// Why a browser refused a command, where a caller can do something about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
  /// The document of the command had gone, so nothing of it ran.
  NoDocument,
  /// What the command was about is gone: a node, or the document while a
  /// script ran in it.
  Stale,
  /// The page went to another document while the command ran.
  Left,
  /// The browser has no such command.
  Unknown,
}

impl Refusal {
  /// Why `error` came, unless it is something else than a refusal of these.
  /// What a script threw never is: the page can put any words in it.
  pub(crate) fn of(error: &FerriError) -> Option<Self> {
    match error {
      FerriError::Detached(_) => Some(Self::Stale),
      FerriError::Protocol { message, .. } => bidi(message).or_else(|| cdp(message)).or_else(|| webdriver(message)),
      FerriError::TargetClosed { reason: Some(reason) } => cdp_session(reason).or_else(|| bidi(reason)),
      FerriError::Backend(message) => piped(message.strip_prefix("protocol error: ")?),
      _ => None,
    }
  }

  /// Whether the document or the node is not there any more.
  pub(crate) fn is_gone(self) -> bool {
    self != Self::Unknown
  }
}

/// Whether a script did not run because the document it was for has no
/// selector engine yet.
pub(crate) fn engine_missing(error: &FerriError) -> bool {
  matches!(error, FerriError::Evaluation(thrown) if thrown.contains(ENGINE_MISSING))
}

/// Whether the browser does not know a permission by the name it was given.
pub(crate) fn unknown_permission(error: &FerriError) -> bool {
  error.to_string().contains("Unknown permission")
}

/// Whether the history has no entry in the direction a page was to go.
#[cfg(any(feature = "webkit", feature = "webdriver"))]
pub(crate) fn no_history_entry(error: &FerriError) -> bool {
  let message = error.to_string();
  bidi_code(&message) == Some("no such history entry") || message.contains("Failed to go")
}

/// The code of a `WebDriver BiDi` error, as `BidiError` writes it.
pub(crate) fn bidi_code(message: &str) -> Option<&str> {
  let (_, rest) = message.split_once("BiDi error '")?;
  rest.split_once('\'').map(|(code, _)| code)
}

/// What the protocols call a node or a script's document that went away.
fn stale(message: &str) -> Option<Refusal> {
  [
    "not found",
    "not connected",
    "detached",
    "reference a Node",
    "Could not find node",
    "No node with given",
    "Node with given id",
    "belong to the document",
    "Execution context was destroyed",
    "no such node",
    "stale element",
  ]
  .iter()
  .any(|gone| message.contains(gone))
  .then_some(Refusal::Stale)
}

fn cdp(message: &str) -> Option<Refusal> {
  if message.contains("wasn't found") {
    Some(Refusal::Unknown)
  } else if message.contains("Cannot find context") {
    Some(Refusal::NoDocument)
  } else if message.contains("navigated or closed") {
    Some(Refusal::Left)
  } else {
    stale(message)
  }
}

/// The session of a frame in a process of its own goes with that process,
/// and the page stays.
fn cdp_session(reason: &str) -> Option<Refusal> {
  matches!(reason, "CDP session detached" | "Session with given id not found.").then_some(Refusal::Stale)
}

fn bidi(message: &str) -> Option<Refusal> {
  let code = bidi_code(message)?;
  if matches!(code, "no such frame" | "no such window")
    || message.contains("DiscardedBrowsingContextError")
    || message.contains("BrowsingContext does no longer exist")
  {
    return Some(Refusal::NoDocument);
  }
  stale(message)
}

fn webdriver(message: &str) -> Option<Refusal> {
  stale(message)
}

/// Playwright's builds of Firefox and `WebKit`, driven over a pipe.
fn piped(message: &str) -> Option<Refusal> {
  if message.contains("Failed to find execution context") {
    Some(Refusal::NoDocument)
  } else if message.contains("Missing injected script") {
    Some(Refusal::Left)
  } else {
    stale(message)
  }
}

#[cfg(test)]
mod tests {
  use super::Refusal::{Left, NoDocument, Stale, Unknown};
  use super::*;

  #[test]
  fn a_refusal_is_read_from_the_words_of_its_protocol() {
    for (message, refusal) in [
      ("Object id doesn't reference a Node", Some(Stale)),
      ("Could not find node with given id", Some(Stale)),
      ("No node with given id found", Some(Stale)),
      ("Node with given id does not belong to the document", Some(Stale)),
      ("Execution context was destroyed.", Some(Stale)),
      ("Cannot find context with specified id", Some(NoDocument)),
      ("Inspected target navigated or closed", Some(Left)),
      ("'WebMCP.enable' wasn't found", Some(Unknown)),
      (
        "BiDi error 'no such frame': Browsing Context with id 1 not found",
        Some(NoDocument),
      ),
      ("BiDi error 'no such node': gone", Some(Stale)),
      (
        "BiDi error 'unknown error': DiscardedBrowsingContextError",
        Some(NoDocument),
      ),
      (
        "server returned 404 Not Found, error stale element reference",
        Some(Stale),
      ),
      ("Invalid parameters", None),
    ] {
      assert_eq!(Refusal::of(&FerriError::protocol("M", message)), refusal, "{message}");
    }
    for (message, refusal) in [
      ("protocol error: Node was not found", Some(Stale)),
      ("protocol error: Failed to find execution context", Some(NoDocument)),
      ("protocol error: Missing injected script for given objectId", Some(Left)),
      ("Node was not found", None),
    ] {
      assert_eq!(Refusal::of(&FerriError::backend(message)), refusal, "{message}");
    }
  }

  #[test]
  fn what_a_page_throws_is_no_refusal() {
    assert_eq!(
      Refusal::of(&FerriError::evaluation("Error: Node was not found, detached")),
      None
    );
  }

  #[test]
  fn a_session_that_went_with_its_frame_is_no_closed_page() {
    let closed = |reason: &str| Refusal::of(&FerriError::target_closed(Some(reason.into())));
    assert_eq!(closed("CDP session detached"), Some(Stale));
    assert_eq!(closed("CDP transport closed"), None);
    assert_eq!(closed("JSHandle is disposed"), None);
  }
}
