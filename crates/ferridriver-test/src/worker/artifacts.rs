//! Per-attempt artifact capture (screenshots, videos, error context, traces)
//! and outcome classification helpers.

use std::sync::Arc;
use std::time::Duration;

use super::{AttemptEnd, AttemptRun, Cut, VideoHandle};
use crate::model::{Attachment, AttachmentBody, ExpectedStatus, TestFailure, TestInfo, TestStatus};

/// What the message of a `test.skip()` raised in a test starts with.
pub(super) const SKIP_SENTINEL: &str = "__FERRIDRIVER_SKIP__:";

/// Whether the attempt failed in a way `error-context.md` would carry
/// none of the page for: some error was recorded and none of them
/// brought the accessibility tree its assertion judged.
pub(super) fn wants_page_snapshot<E>(result: &Result<Result<(), TestFailure>, E>, test_info: &TestInfo) -> bool {
  if std::env::var_os("PLAYWRIGHT_NO_COPY_PROMPT").is_some() {
    return false;
  }
  let hard = match result {
    Ok(Ok(())) => None,
    Ok(Err(failure)) if failure.message.contains(SKIP_SENTINEL) => None,
    Ok(Err(failure)) => Some(failure.error_context.is_some()),
    Err(_) => Some(false),
  };
  let soft = test_info
    .soft_errors
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .iter()
    .map(|e| e.error_context.is_some())
    .collect::<Vec<_>>();
  let mut carried = hard.into_iter().chain(soft).peekable();
  carried.peek().is_some() && carried.all(|has_context| !has_context)
}

/// The first page of the test's context, as an AI-mode aria snapshot,
/// within the five seconds upstream gives it.
pub(super) async fn take_page_snapshot(context: Option<Arc<ferridriver::BrowserContext>>) -> Option<String> {
  let page = context?.discover_pages().await.ok()?.into_iter().next()?;
  let options = ferridriver::options::AriaSnapshotOptions {
    mode: Some(ferridriver::options::AriaSnapshotMode::Ai),
    timeout: Some(5000),
    ..Default::default()
  };
  match page.aria_snapshot().options(options).await {
    Ok(snapshot) => Some(snapshot),
    Err(e) => {
      tracing::debug!(target: "ferridriver::worker", "failed to capture aria snapshot: {e}");
      None
    },
  }
}

/// Write `error-context.md` for an attempt that recorded errors, and the
/// attachment that points at it.
/// Rewrite a finished trace without the run's `[secrets]`, so the zip that
/// leaves this machine does not carry them. A failure keeps the trace as
/// recorded rather than losing it, and says so.
pub(super) fn redact_trace(secrets: &[(String, String)], path: &std::path::Path) {
  let redactor = ferridriver_trace::redact::Redactor::new(secrets.iter().cloned());
  if redactor.is_empty() {
    return;
  }
  if let Err(e) = ferridriver_trace::redact::rewrite_zip(
    path,
    path,
    &redactor,
    ferridriver_trace::redact::RewriteOptions::default(),
  ) {
    tracing::warn!(target: "ferridriver::worker", "redacting secrets from the trace failed: {e}");
  }
}

pub(super) fn write_error_context(
  test_info: &TestInfo,
  attempt: u32,
  errors: &[&TestFailure],
  page_snapshot: Option<&str>,
  redactor: &ferridriver_trace::redact::Redactor,
) -> Option<Attachment> {
  if errors.is_empty() || errors.iter().any(|e| e.message.contains(SKIP_SENTINEL)) {
    return None;
  }
  let id = &test_info.test_id;
  let cwd = std::env::current_dir().unwrap_or_default();
  let content = crate::error_context::build(&crate::error_context::ErrorContextInput {
    title_path: &test_info.title_path,
    file: &id.file,
    line: id.line.and_then(|l| u32::try_from(l).ok()).unwrap_or_default(),
    column: id.column.and_then(|c| u32::try_from(c).ok()).unwrap_or_default(),
    errors,
    page_snapshot: page_snapshot.filter(|_| errors.iter().all(|e| e.error_context.is_none())),
    cwd: &cwd,
  })?;
  let _ = std::fs::create_dir_all(&test_info.output_dir);
  let path = test_info.output_dir.join(format!("error-context-attempt{attempt}.md"));
  if let Err(e) = std::fs::write(&path, redactor.redact(&content).as_bytes()) {
    tracing::warn!(target: "ferridriver::worker", "error context write failed: {e}");
    return None;
  }
  Some(Attachment {
    name: "error-context".into(),
    content_type: "text/markdown".into(),
    body: AttachmentBody::Path(path),
    step_id: None,
  })
}

pub(crate) fn test_artifact_dir_name(id: &crate::model::TestId, project: &str) -> String {
  let mut titles = id.title_path();
  let file = titles.remove(0);
  let name = artifact_dir_name(&file, &titles.join(" "), project);
  if id.repeat_each_index == 0 {
    name
  } else {
    format!("{name}-repeat{}", id.repeat_each_index)
  }
}

/// The name of a test's folder under `outputDir`, as Playwright's
/// `TestInfo.outputDir` builds it (`worker/testInfo.ts`): the spec path
/// without its `.spec`/`.test` extension and with its separators as `-`,
/// then the title path through `sanitizeForFilePath`, trimmed to a length
/// a Windows path can carry. No separator, `..`, or character a Windows
/// file name refuses survives, so every artifact stays inside `outputDir`.
pub(crate) fn artifact_dir_name(file: &str, title: &str, project: &str) -> String {
  let file = strip_test_extension(file).replace(['/', '\\', ':'], "-");
  let name = crate::snapshot_path::trim_long_string(
    &format!("{file}-{}", crate::snapshot_path::sanitize_for_file_path(title)),
    crate::snapshot_path::WINDOWS_FRIENDLY_LENGTH,
  );
  if project.is_empty() {
    name
  } else {
    format!(
      "{name}-{}",
      crate::model::hex_prefix(&ferridriver::tracing::sha1_hex(project.as_bytes()), 12)
    )
  }
}

pub(super) fn strip_test_extension(file: &str) -> &str {
  const KINDS: [&str; 2] = [".spec.", ".test."];
  const EXTENSIONS: [&str; 8] = ["js", "ts", "jsx", "tsx", "mjs", "mts", "cjs", "cts"];
  KINDS
    .iter()
    .flat_map(|kind| EXTENSIONS.iter().map(move |ext| (kind, ext)))
    .find_map(|(kind, ext)| file.strip_suffix(ext)?.strip_suffix(kind))
    .unwrap_or(file)
}

/// `TestInfo.outputDir` / `snapshotDir` are user-facing and absolute in
/// Playwright (`testInfo.outputDir: "Absolute path to a directory..."`);
/// the config keeps its relative form for display. A relative dir also
/// breaks consumers that resolve paths against a different working
/// directory — e.g. the browser stat'ing a `setInputFiles` path.
pub(super) fn absolutize(p: std::path::PathBuf) -> std::path::PathBuf {
  std::path::absolute(&p).unwrap_or(p)
}

/// Playwright's `snapshotDir`: the configured one, else `testDir`, else
/// the directory of the config file.
pub(super) fn snapshot_dir(config: &crate::config::TestConfig) -> std::path::PathBuf {
  let dir = config
    .snapshot_dir
    .as_ref()
    .or(config.test_dir.as_ref())
    .map(std::path::PathBuf::from)
    .or_else(|| config.config_dir.clone())
    .unwrap_or_else(|| std::path::PathBuf::from("."));
  absolutize(dir)
}

/// Where an attempt's video is written.
pub(super) fn video_file(test_info: &TestInfo, attempt: u32) -> std::path::PathBuf {
  let ext = ferridriver::video::video_extension();
  test_info.output_dir.join(format!(
    "{}-attempt{}.{ext}",
    sanitize_filename(&test_info.test_id.name),
    attempt
  ))
}

/// Stop the recording: an eager one is kept as it is, a buffered one is
/// encoded only when the attempt failed.
pub(super) async fn stop_video(
  handle: Option<VideoHandle>,
  test_info: &TestInfo,
  ended: &AttemptEnd,
) -> Option<std::path::PathBuf> {
  match handle? {
    VideoHandle::Eager(handle) => match handle.stop().await {
      Ok(path) => Some(path),
      Err(e) => {
        tracing::warn!(target: "ferridriver::worker", "video stop failed: {e}");
        None
      },
    },
    VideoHandle::Buffered(handle) => {
      if ended.test_failed {
        let video_path = video_file(test_info, ended.attempt);
        let _ = std::fs::create_dir_all(&test_info.output_dir);
        match handle.encode(video_path).await {
          Ok(path) => Some(path),
          Err(e) => {
            tracing::warn!(target: "ferridriver::worker", "video encode failed: {e}");
            None
          },
        }
      } else {
        handle.discard().await;
        None
      }
    },
  }
}

/// Record the attempt outcome into the trace: the failure error (when the
/// attempt failed) and any captured screenshot as an `attach` action beside it.
pub(super) fn record_failure_in_trace(run: &AttemptRun, ended: &AttemptEnd, screenshot: Option<&[u8]>) {
  let test_id = &run.test_info.test_id;
  // The failure itself goes into the trace, not just the call that
  // raised it: the viewer's Errors tab is built from these, and an
  // assertion message is what a reader is looking for first.
  if ended.test_failed {
    let message = match &ended.ended {
      Ok(Err(e)) => Some(e.message.clone()),
      Err(Cut::Interrupted) => Some(INTERRUPTED.to_string()),
      Err(Cut::TimedOut) => Some(format!(
        "Test timeout of {}ms exceeded{}.",
        ended.timeout_dur.as_millis(),
        ended.cut_while.map_or_default(|phase| format!(" while {phase}"))
      )),
      Ok(Ok(())) => None,
    };
    let composite = run
      .trace_composite
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone();
    if let (Some(composite), Some(message)) = (composite, message) {
      let stack = test_id
        .line
        .map(|line| ferridriver::trace::StackFrame {
          file: test_id.file.clone(),
          line: u32::try_from(line).unwrap_or_default(),
          column: 0,
        })
        .into_iter()
        .collect();
      ferridriver::trace::record_error(&composite, message, stack);
    }
  }

  // Mirror the screenshot into the trace as an `attach` action
  // (Playwright's test runner does the same), so the viewer's
  // Attachments tab carries it alongside the timeline.
  if let Some(png) = screenshot {
    let attachment_name = screenshot_attachment_name(ended.test_failed);
    let composite = run
      .trace_composite
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clone();
    if let Some(composite) = composite
      && let Some(mut span) = ferridriver::trace::begin_custom_action(
        &composite,
        ferridriver::trace::CustomAction {
          class: "Test",
          method: "attach",
          title: format!("attach \"{attachment_name}\""),
          params: serde_json::json!({}),
          parent_id: None,
          step_id: None,
          backdate_ms: 0.0,
          stack: Vec::new(),
        },
      )
    {
      span.attach(attachment_name, "image/png", png.to_vec());
      span.finish_message(None);
    }
  }
}

/// Attachment name for an automatic end-of-test screenshot.
pub(super) const fn screenshot_attachment_name(test_failed: bool) -> &'static str {
  if test_failed {
    "screenshot-on-failure"
  } else {
    "screenshot"
  }
}

/// File name for an automatic end-of-test screenshot written to the test's
/// output directory.
pub(super) fn screenshot_filename(test_failed: bool, attempt: u32) -> String {
  if test_failed {
    format!("test-failed-attempt{attempt}.png")
  } else {
    format!("test-passed-attempt{attempt}.png")
  }
}

/// The attempt screenshot, written beside the test's other output (or
/// carried inline when it cannot be), and the trace.
pub(super) fn failure_attachments(
  test_info: &TestInfo,
  attempt: u32,
  test_failed: bool,
  screenshot: Option<&[u8]>,
  trace_path: Option<std::path::PathBuf>,
) -> Vec<Attachment> {
  let mut attachments = Vec::new();
  if let Some(png) = screenshot {
    let attachment_name = screenshot_attachment_name(test_failed);
    let _ = std::fs::create_dir_all(&test_info.output_dir);
    let screenshot_path = test_info.output_dir.join(screenshot_filename(test_failed, attempt));
    match std::fs::write(&screenshot_path, png) {
      Ok(()) => attachments.push(Attachment {
        name: attachment_name.into(),
        content_type: "image/png".into(),
        body: AttachmentBody::Path(screenshot_path),
        step_id: None,
      }),
      Err(e) => {
        tracing::warn!(target: "ferridriver::worker", "screenshot write failed: {e}");
        attachments.push(Attachment {
          name: attachment_name.into(),
          content_type: "image/png".into(),
          body: AttachmentBody::Bytes(png.to_vec()),
          step_id: None,
        });
      },
    }
  }
  if let Some(path) = trace_path {
    attachments.push(Attachment {
      name: "trace".into(),
      content_type: "application/zip".into(),
      body: AttachmentBody::Path(path),
      step_id: None,
    });
  }
  attachments
}

/// What a test the run ended under fails with.
const INTERRUPTED: &str = "Test was interrupted.";

/// How the body ended, before soft assertions and `test.fail()`.
pub(super) enum RawResult {
  Ended(TestStatus, Option<TestFailure>),
  /// The body called `test.skip()`.
  SkippedAtRuntime,
}

/// The attempt's raw status: passed, failed (with the failure
/// screenshot when the failure brought none), timed out, or skipped from
/// inside the body.
pub(super) fn raw_result(
  ended: Result<Result<(), TestFailure>, Cut>,
  screenshot: Option<Vec<u8>>,
  timeout_dur: Duration,
  cut_while: Option<&'static str>,
  pending_calls: &str,
) -> RawResult {
  match ended {
    Ok(Ok(())) => RawResult::Ended(TestStatus::Passed, None),
    Ok(Err(failure)) => {
      // Runtime skip: test body called test.skip() — treat as skip, not failure.
      // This mirrors Playwright's TestSkipError thrown by test.skip() inside body.
      if failure.message.contains(SKIP_SENTINEL) {
        let reason = failure.message.split(SKIP_SENTINEL).nth(1).unwrap_or("");
        tracing::debug!(target: "ferridriver::worker", "test skipped at runtime: {reason}");
        return RawResult::SkippedAtRuntime;
      }

      let mut failure = failure;
      if failure.screenshot.is_none() {
        failure.screenshot = screenshot;
      }
      RawResult::Ended(TestStatus::Failed, Some(failure))
    },
    Err(Cut::Interrupted) => RawResult::Ended(
      TestStatus::Interrupted,
      Some(TestFailure {
        message: INTERRUPTED.to_string(),
        stack: None,
        diff: None,
        screenshot,
        error_context: None,
      }),
    ),
    Err(Cut::TimedOut) => RawResult::Ended(
      TestStatus::TimedOut,
      Some(TestFailure {
        message: format!(
          "test timed out after {timeout_dur:?}{}{pending_calls}",
          cut_while.map_or_default(|phase| format!(" while {phase}")),
        ),
        stack: None,
        diff: None,
        screenshot,
        error_context: None,
      }),
    ),
  }
}

/// A teardown failure (from `afterEach`, test fixture `on_teardown`, or an
/// after-hooks timeout) fails a test that had passed or skipped itself, and
/// appends another error on one that had already failed.
pub(super) fn with_teardown_failure(
  status: TestStatus,
  error: Option<TestFailure>,
  errors: &mut Vec<TestFailure>,
  teardown_failure: Option<TestFailure>,
  is_timeout: bool,
) -> (TestStatus, Option<TestFailure>) {
  match teardown_failure {
    Some(failure) => {
      errors.push(failure.clone());
      if matches!(status, TestStatus::Passed | TestStatus::Skipped) {
        let next = if is_timeout {
          TestStatus::TimedOut
        } else {
          TestStatus::Failed
        };
        (next, Some(failure))
      } else {
        (status, error.or(Some(failure)))
      }
    },
    None => (status, error),
  }
}

/// The attempt's status and error once its soft assertions and
/// `test.fail()` are taken into account.
pub(super) fn judge(
  raw_status: TestStatus,
  raw_error: Option<TestFailure>,
  soft_errors: &[TestFailure],
  expected_status: ExpectedStatus,
) -> (TestStatus, Option<TestFailure>) {
  let (raw_status, raw_error) = if !soft_errors.is_empty() && raw_status == TestStatus::Passed {
    let msg = soft_errors
      .iter()
      .map(|e| format!("  - {}", e.message))
      .collect::<Vec<_>>()
      .join("\n");
    (
      TestStatus::Failed,
      Some(TestFailure {
        message: format!("{} soft assertion(s) failed:\n{msg}", soft_errors.len()),
        stack: None,
        diff: None,
        screenshot: None,
        error_context: None,
      }),
    )
  } else {
    (raw_status, raw_error)
  };

  // `test.fail()` does not rewrite what happened: the attempt keeps the
  // status it ended with, and `expected_status` says which one counts as
  // success. Every consumer compares the two through
  // `model::outcome_kind` — inverting here instead would report a
  // `test.fail` test as `passed` in the JSON report, where Playwright
  // reports `failed` with `expectedStatus: "failed"`.
  match (&raw_status, &expected_status) {
    (TestStatus::Passed, ExpectedStatus::Fail) => (
      TestStatus::Passed,
      Some(TestFailure {
        message: "Expected to fail, but passed.".into(),
        stack: None,
        diff: None,
        screenshot: None,
        error_context: None,
      }),
    ),
    _ => (raw_status, raw_error),
  }
}

/// What a timed-out test was waiting on, as Playwright reports the
/// interrupted action: each call that had not finished, with its call log.
pub(super) fn describe_pending_calls(calls: &[ferridriver::trace::PendingCall], root: &std::path::Path) -> String {
  use std::fmt::Write as _;
  let mut out = String::new();
  for call in calls {
    let _ = write!(out, "\n\n{} had not finished", call.title);
    if let Some(at) = &call.location {
      let file = std::path::Path::new(&at.file);
      let file = file.strip_prefix(root).unwrap_or(file);
      let _ = write!(out, " ({}:{})", file.display(), at.line);
    }
    if call.log.is_empty() {
      continue;
    }
    out.push_str("\nCall log:");
    // A retrying wait logs the same line on every attempt.
    let mut lines = call.log.iter().peekable();
    while let Some(line) = lines.next() {
      let mut repeats = 1;
      while lines.peek() == Some(&line) {
        lines.next();
        repeats += 1;
      }
      let _ = write!(out, "\n  - {line}");
      if repeats > 1 {
        let _ = write!(out, " (x{repeats})");
      }
    }
  }
  out
}

/// One teardown step on the after-hooks budget. Once a step has run the
/// budget out, the steps after it are skipped rather than started on
/// nothing.
pub(super) async fn after_hooks_step<F: std::future::Future>(
  budget: ferridriver::pause::BudgetStart,
  limit: &tokio::sync::watch::Receiver<Duration>,
  stuck: &mut Option<&'static str>,
  phase: &'static str,
  step: F,
) -> Option<F::Output> {
  if stuck.is_some() {
    return None;
  }
  if let Ok(output) = ferridriver::pause::run_within_updates_from(budget, limit.clone(), step).await {
    Some(output)
  } else {
    *stuck = Some(phase);
    None
  }
}

std::thread_local! {
  /// Location + backtrace captured by the panic hook, read by
  /// `run_caught` right after `catch_unwind` returns on the same thread
  /// (unwinding resolves within the poll that panicked).
  static LAST_PANIC_STACK: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
  /// True while polling a future inside [`run_caught`] / [`with_panic_capture`].
  /// Keeps the panic hook from forcing expensive backtraces or suppressing
  /// stderr output for panics outside caught test execution.
  static IN_CAUGHT_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct PanicScopeGuard(bool);

impl Drop for PanicScopeGuard {
  fn drop(&mut self) {
    IN_CAUGHT_TEST.with(|cell| cell.set(self.0));
  }
}

struct InCaughtTest<F> {
  inner: std::pin::Pin<Box<F>>,
}

impl<F: std::future::Future> std::future::Future for InCaughtTest<F> {
  type Output = F::Output;

  fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
    let prev = IN_CAUGHT_TEST.with(|cell| cell.replace(true));
    let _guard = PanicScopeGuard(prev);
    self.inner.as_mut().poll(cx)
  }
}

/// Chain a capture step onto the process panic hook (once) so caught test
/// failures carry the panic's location and backtrace, not just its message,
/// without spamming stderr. Panics outside caught test scopes delegate to
/// the previous hook unchanged.
pub(super) fn install_panic_capture() {
  static HOOK: std::sync::Once = std::sync::Once::new();
  HOOK.call_once(|| {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
      if IN_CAUGHT_TEST.with(std::cell::Cell::get) {
        let location = info.location().map_or_else(
          || "<unknown>".to_string(),
          |l| format!("{}:{}:{}", l.file(), l.line(), l.column()),
        );
        let backtrace = std::backtrace::Backtrace::force_capture();
        LAST_PANIC_STACK
          .with(|cell| *cell.borrow_mut() = Some(format!("at {location}\n{}", own_frames(&backtrace.to_string()))));
      } else {
        previous(info);
      }
    }));
  });
}

/// Poll `fut` inside the panic-capture scope, returning `Ok(output)` on
/// normal completion or `Err((message, stack))` if it panicked.
pub(crate) async fn with_panic_capture<F, T>(fut: F) -> Result<T, (String, Option<String>)>
where
  F: std::future::Future<Output = T>,
{
  use futures::FutureExt;
  install_panic_capture();
  let scoped = InCaughtTest { inner: Box::pin(fut) };
  match std::panic::AssertUnwindSafe(scoped).catch_unwind().await {
    Ok(result) => Ok(result),
    Err(payload) => {
      let message = panic_message(payload.as_ref()).to_string();
      let stack = LAST_PANIC_STACK.with(|cell| cell.borrow_mut().take());
      Err((message, stack))
    },
  }
}

/// The frames of `backtrace` that are the user's: not those of the runner,
/// of a dependency or of the standard library, which are the same for every
/// panic and bury the one that matters.
pub(super) fn own_frames(backtrace: &str) -> String {
  const FOREIGN_CODE: [&str; 8] = [
    "std::",
    "core::",
    "alloc::",
    "tokio::",
    "futures",
    "ferridriver::",
    "ferridriver_test::",
    "ferridriver_expect::",
  ];
  const FOREIGN_FILES: [&str; 3] = ["/rustc/", "/.cargo/registry/", "/.cargo/git/"];
  let mut own = String::new();
  let mut lines = backtrace.lines().peekable();
  while let Some(line) = lines.next() {
    let Some(place) = lines.next_if(|next| next.trim_start().starts_with("at ")) else {
      continue;
    };
    let symbol = line.split_once(": ").map_or(line, |(_, symbol)| symbol);
    let code = symbol.trim_start_matches(['<', '&']);
    let foreign = FOREIGN_CODE.iter().any(|root| code.starts_with(root))
      || FOREIGN_FILES.iter().any(|root| place.contains(root))
      || place.contains("/library/")
      || symbol.ends_with("::main");
    if !foreign && !own.ends_with(place) {
      if !own.is_empty() {
        own.push('\n');
      }
      own.push_str("  ");
      own.push_str(symbol.trim());
      own.push('\n');
      own.push_str(place);
    }
  }
  own
}

/// Await a test, fixture, or hook future, converting a panic (`assert!`,
/// `unwrap`, ...) into a [`TestFailure`] so std assertion macros fail the
/// single test/hook instead of unwinding through the worker.
pub(crate) async fn run_caught<F>(fut: F) -> Result<(), TestFailure>
where
  F: std::future::Future<Output = Result<(), TestFailure>>,
{
  match with_panic_capture(fut).await {
    Ok(result) => result,
    Err((message, stack)) => Err(TestFailure {
      message: format!("panicked: {message}"),
      stack,
      diff: None,
      screenshot: None,
      error_context: None,
    }),
  }
}

/// Independent upper bound for failure-screenshot capture so a wedged page
/// never starves video stop, trace stop, or context teardown.
const FAILURE_SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(5);

/// Sanitize a test name for use as a filename.
pub(super) fn sanitize_filename(name: &str) -> String {
  name
    .chars()
    .map(|c| {
      if c.is_alphanumeric() || c == '-' || c == '_' {
        c
      } else {
        '_'
      }
    })
    .collect()
}

/// The end-of-test screenshot, taken the way `use: { screenshot }` asks
/// for it. `fullPage` defaults to true here — Playwright's own default
/// is the viewport, but a failure artifact nobody asked to crop is more
/// useful whole; an explicit `fullPage: false` gets the viewport.
///
/// Bounded independently to [`FAILURE_SCREENSHOT_TIMEOUT`] so a hung page
/// does not consume the whole after-hooks budget.
pub(super) async fn capture_screenshot(
  page: &ferridriver::Page,
  wanted: &crate::config::ScreenshotOption,
) -> Option<Vec<u8>> {
  let opts = ferridriver::options::ScreenshotOptions {
    full_page: Some(wanted.full_page.unwrap_or(true)),
    omit_background: wanted.omit_background,
    format: Some(ferridriver::options::ScreenshotFormat::Png),
    timeout: Some(u64::try_from(FAILURE_SCREENSHOT_TIMEOUT.as_millis()).unwrap_or(5_000)),
    ..Default::default()
  };
  ferridriver::pause::run_within(
    FAILURE_SCREENSHOT_TIMEOUT,
    std::future::IntoFuture::into_future(page.screenshot().options(opts)),
  )
  .await
  .ok()
  .and_then(Result::ok)
}

/// The text a caught panic was raised with.
pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
  payload
    .downcast_ref::<&str>()
    .copied()
    .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
    .unwrap_or("panic with non-string payload")
}

/// Evaluate an annotation condition string against the current environment.
///
/// Mirrors Playwright's fixture-based condition system. Conditions match against
/// the browser config (equivalent to Playwright's `browserName`, `headless`,
/// `isMobile`, etc. fixtures from the `use` block).
///
/// ## Supported conditions
///
/// `#[ferritest]` refuses any other at compile time, from a list of its own
/// (`CONDITIONS` in `ferridriver-test-macros`).
///
/// **Browser name** (Playwright's `browserName` fixture):
/// - `"chromium"`, `"chrome"` — matches browser name "chromium"
/// - `"firefox"` — matches browser name "firefox"
/// - `"webkit"` — matches browser name "webkit"
/// - `"safari"`, `"ladybird"`, `"lightpanda"` — likewise
///
/// **Browser channel** (Playwright's `channel` fixture):
/// - `"msedge"`, `"chrome-beta"`, `"chrome-canary"`
///
/// **OS / platform:**
/// - `"linux"`, `"macos"` / `"darwin"`, `"windows"` / `"win32"`
///
/// **Browser mode** (Playwright's `headless` fixture):
/// - `"headed"`, `"headless"`
///
/// **Context options** (Playwright's `use` block fixtures):
/// - `"mobile"` — `isMobile` is true
/// - `"touch"` — `hasTouch` is true
/// - `"dark"` — `colorScheme` is "dark"
/// - `"light"` — `colorScheme` is "light", which it is unless set otherwise
/// - `"offline"` — offline network mode
/// - `"bypass-csp"` — CSP bypass enabled
///
/// **Environment:**
/// - `"ci"` — `CI` env var is set
/// - `"debug"` — debug build (`cfg!(debug_assertions)`)
/// - `"env:VAR_NAME"` — generic env var check, true if set and non-empty
///
/// **Operators:**
/// - `"!condition"` — negation (invert any condition)
/// - `"cond1+cond2"` — conjunction (AND), all must match
pub(super) fn evaluate_condition(condition: &str, browser: &crate::config::BrowserConfig) -> bool {
  let condition = condition.trim();

  // Negation: !condition
  if let Some(inner) = condition.strip_prefix('!') {
    return !evaluate_condition(inner, browser);
  }

  // Conjunction: condition1+condition2+...
  if condition.contains('+') {
    return condition.split('+').all(|part| evaluate_condition(part, browser));
  }

  holds(condition, browser).unwrap_or(false)
}

/// The first part of `condition` that the runner does not know, so that what
/// it is written on would never apply.
#[must_use]
pub fn unknown_condition(condition: &str) -> Option<&str> {
  let browser = crate::config::BrowserConfig::default();
  condition
    .split('+')
    .map(|part| part.trim().trim_start_matches('!').trim_start())
    .find(|part| *part == "env:" || holds(part, &browser).is_none())
}

/// Whether one condition holds, or `None` for one that is not known.
fn holds(condition: &str, browser: &crate::config::BrowserConfig) -> Option<bool> {
  let holds = match condition {
    // OS conditions.
    "linux" => cfg!(target_os = "linux"),
    "macos" | "darwin" => cfg!(target_os = "macos"),
    "windows" | "win32" => cfg!(target_os = "windows"),

    // Browser name (Playwright's browserName fixture).
    "chromium" | "chrome" => browser.browser == "chromium",
    "webkit" => browser.browser == "webkit",
    "firefox" | "safari" | "ladybird" | "lightpanda" => browser.browser == condition,

    // Browser channel (Playwright's channel fixture).
    "msedge" => browser.channel.as_deref() == Some("msedge"),
    "chrome-beta" => browser.channel.as_deref() == Some("chrome-beta"),
    "chrome-canary" => browser.channel.as_deref() == Some("chrome-canary"),

    // Browser mode.
    "headed" => !browser.headless,
    "headless" => browser.headless,

    // Context options (Playwright's use block fixtures).
    "mobile" => browser.use_options.is_mobile == Some(true),
    "touch" => browser.use_options.has_touch == Some(true),
    "dark" => browser.use_options.color_scheme_fixture() == Some("dark"),
    "light" => browser.use_options.color_scheme_fixture() == Some("light"),
    "offline" => browser.use_options.offline == Some(true),
    "bypass-csp" => browser.use_options.bypass_csp == Some(true),

    // Environment.
    "ci" => std::env::var("CI").is_ok(),
    "debug" => cfg!(debug_assertions),

    // Generic env var: `env:VAR_NAME` — true if the env var is set and non-empty.
    // Example: `@skip(env:SKIP_SLOW_TESTS)`, `#[ferritest(skip = "env:NO_GPU")]`
    other if let Some(var_name) = other.strip_prefix("env:") => std::env::var(var_name).is_ok_and(|v| !v.is_empty()),

    _ => return None,
  };
  Some(holds)
}
