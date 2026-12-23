//! The seam a scripting host drives a core test through.
//!
//! The runner owns what a test IS — its fixtures, its `testInfo`, its
//! steps, its snapshot rules. A host (the `QuickJS` binding today, a NAPI
//! one tomorrow) owns only the language it is written in. This module is
//! the boundary between them: the data a host is handed to build one
//! test invocation, and the trait through which a running test reaches
//! back into the runner.
//!
//! Everything here is language-neutral on purpose — no `rquickjs`, no
//! `napi`, no JS values. A binding lowers its own values into these
//! types and calls core; it never re-decides what any of them mean.

pub mod bridge;

pub use bridge::{InfoBridge, WorldMeta, merge_use_options, static_annotation_pairs, world_data};
pub use ferrijs_test::host::{BridgeFuture, DeadlineControl, RunTestSpec, SourceMap, TestInfoData};

use std::sync::Arc;

/// Subject of a snapshot matcher, handed across the bridge as owned
/// core handles (no host-side values leave the host). Cloneable because
/// a screenshot matcher re-captures its subject while it retries.
#[derive(Clone)]
pub enum SnapshotTarget {
  Locator(ferridriver::Locator),
  Page(Arc<ferridriver::Page>),
  /// `expect(string).toMatchSnapshot(...)` — the serialized value.
  Value(String),
}

/// Runner-side services a running test reaches from a host
/// (`testInfo`, `test.step`, runtime modifiers, snapshot matchers).
///
/// [`bridge::InfoBridge`] is the implementation every host
/// uses; the trait exists so a host can be driven in a test with a
/// recorder in its place.
///
/// Steps come through [`crate::step::StepDriver`], which the runner
/// implements too: `test.step`'s options, its location rule and its
/// timeout are core rules, and a host only hands over a body to run.
pub trait TestHostBridge: crate::step::StepDriver {
  /// `testInfo.attach` / `stepInfo.attach` — `step_id` names the step
  /// the attachment belongs to, when a step made it.
  fn attach(&self, name: String, content_type: String, body: Vec<u8>, step_id: Option<String>) -> BridgeFuture<()>;
  fn attachment_count(&self) -> usize;
  fn annotate(&self, kind: String, description: Option<String>);
  fn annotations(&self) -> Vec<(String, Option<String>)>;
  /// Record a soft assertion failure. Synchronous: the value matchers
  /// have no `await` to spend, and the rule that a soft failure is
  /// recorded rather than thrown lives in `ferridriver_expect::soft`.
  fn record_soft_error(&self, message: String, diff: Option<String>, error_context: Option<String>);
  /// The `matcherResult.ariaSnapshot` the error that failed the test
  /// carried, or `None` when it carried none. A thrown value reaches the
  /// host as a message and a stack; this is the rest of what
  /// `error-context.md` needs from it.
  fn set_failure_context(&self, error_context: Option<String>);
  fn set_skip(&self, reason: Option<String>);
  fn set_expected_failure(&self);
  fn set_slow(&self);
  fn set_timeout_override(&self, ms: u64);
  fn output_path(&self, parts: &[String]) -> String;
  /// `testInfo.snapshotPath(...name, { kind })`. `kind` is Playwright's
  /// `'snapshot' | 'screenshot' | 'aria'`; an unknown one is an error
  /// the host throws.
  ///
  /// # Errors
  ///
  /// Returns the message the host throws when `kind` is not one of those.
  fn snapshot_path(&self, name: &[String], kind: &str) -> Result<String, String>;
  /// Record a hard error thrown during test or hook execution (including
  /// each flattened sub-error of an `AggregateError`).
  fn record_error(
    &self,
    _message: String,
    _stack: Option<String>,
    _diff: Option<String>,
    _error_context: Option<String>,
  ) {
  }
  /// Attachments recorded on this test so far, for `testInfo.attachments`.
  fn attachments(&self) -> Vec<crate::reporter::api::Attachment> {
    Vec::new()
  }
  /// Elapsed time since this attempt started in whole milliseconds, for
  /// `testInfo.duration`.
  fn duration_ms(&self) -> u64 {
    0
  }
  /// Current status of this attempt (`"passed" | "failed" | "timedOut" |
  /// "skipped" | "interrupted"`), or `None` while still running with no
  /// outcome yet, for `testInfo.status`.
  fn status(&self) -> Option<String> {
    None
  }
  /// Record the current attempt status once the body settles (before
  /// `afterEach` hooks observe `testInfo.status`).
  fn set_status(&self, _status: String) {}
  /// Stable test ID (`TestId::stable_id`), for `testInfo.testId`.
  fn test_id(&self) -> Option<String> {
    None
  }
  fn errors(&self) -> Vec<String>;
  /// The identity the test's calls are filed under, so a timeout can name
  /// the call it interrupted ([`crate::model::TestInfo::call_owner`]).
  fn call_owner(&self) -> Option<String> {
    None
  }
  /// Open a step now, from a host call that cannot await — an `expect`
  /// matcher, which may be synchronous. `nests` when what runs inside it
  /// is the test's own code (`toPass`, `expect.poll`, a custom matcher),
  /// so the steps it opens belong under it. `None` when the host has no
  /// test to report into.
  fn open_step_now(&self, _spec: crate::step::StepSpec, _nests: bool) -> Option<String> {
    None
  }
  /// Close a step [`Self::open_step_now`] opened.
  fn close_step_now(&self, _step_id: &str, _outcome: crate::step::StepOutcome) {}
  /// `expect(value).toMatchSnapshot(name?, options?)` — synchronous, as
  /// upstream: a `string` or a `Buffer` against its baseline, under the
  /// run's update mode. `Err(message)` = assertion failed.
  ///
  /// # Errors
  ///
  /// Returns the assertion's failure message.
  fn match_value_snapshot(
    &self,
    received: crate::snapshot::SnapshotValue,
    name: crate::snapshot_path::SnapshotName,
    options: serde_json::Value,
    is_not: bool,
  ) -> Result<(), String>;
  /// `toHaveScreenshot(name?, options?)` — PNG baseline compare.
  /// `options` is the raw Playwright option bag as JSON.
  fn match_screenshot(
    &self,
    target: SnapshotTarget,
    name: crate::snapshot_path::SnapshotName,
    options: serde_json::Value,
    is_not: bool,
  ) -> BridgeFuture<Result<(), String>>;
  /// `toMatchAriaSnapshot(yaml, { timeout? })`.
  fn match_aria_snapshot(
    &self,
    target: SnapshotTarget,
    expected: AriaExpectation,
    is_not: bool,
    timeout_ms: Option<u64>,
  ) -> BridgeFuture<Result<(), String>>;
}

/// What `toMatchAriaSnapshot` compares against: a template written in
/// the test, or one kept in a snapshot file (`{ name? }`).
#[derive(Debug, Clone)]
pub enum AriaExpectation {
  Template {
    yaml: String,
    at: Option<crate::snapshot::rebaseline::WrittenAt>,
  },
  File(crate::snapshot_path::SnapshotName),
}

/// Per-test fixtures + config scalars the runner resolved before
/// dispatching into a host.
#[derive(Clone, Default)]
pub struct TestWorldData {
  pub page: Option<Arc<ferridriver::Page>>,
  pub context: Option<Arc<ferridriver::context::ContextRef>>,
  pub request: Option<Arc<ferridriver::http_client::HttpClient>>,
  pub browser: Option<Arc<ferridriver::Browser>>,
  pub browser_name: String,
  pub headless: bool,
  pub is_mobile: bool,
  pub has_touch: bool,
  /// Effective `baseURL` (test-level `use` override, else config) —
  /// exposed as the `baseURL` fixture, Playwright-style.
  pub base_url: Option<String>,
  /// Effective merged `use` options (config ⊕ suite/file bags ⊕
  /// project) — option fixtures read their overrides from here.
  pub use_options: serde_json::Value,
  /// The `expect` block this test's project resolved to
  /// (`TestConfig::resolved_expect`). A host mirrors it into its VM so a
  /// bare `expect(...)` there starts from the same defaults the Rust
  /// matchers use.
  pub expect: Arc<crate::config::ExpectConfig>,
  /// `testInfo.locks`: the named locks the test and its suites declare.
  pub locks: Vec<String>,
  pub info: TestInfoData,
}
