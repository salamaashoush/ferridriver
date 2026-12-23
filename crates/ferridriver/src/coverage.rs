//! Chromium's JavaScript and CSS coverage. Playwright: `class Coverage`
//! (`client/coverage.ts`), backed by `server/chromium/crCoverage.ts`.
//!
//! Each kind runs on a CDP session of its own attached to the page, so
//! enabling `Debugger` or `CSS` here leaves the page's own session as it
//! was. Other engines have no such domains; Playwright offers coverage on
//! Chromium only.

use std::sync::{Arc, Mutex};

use ferridriver_cdp_proto::CdpEvent;
use ferridriver_cdp_proto::css::{GetStyleSheetText, StartRuleUsageTracking, StopRuleUsageTracking};
use ferridriver_cdp_proto::debugger::{GetScriptSource, Resume, SetSkipAllPauses};
pub use ferridriver_cdp_proto::profiler::FunctionCoverage;
use ferridriver_cdp_proto::profiler::{StartPreciseCoverage, StopPreciseCoverage, TakePreciseCoverage};
use ferridriver_cdp_proto::{css, debugger, dom, profiler, runtime};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::backend::common::f64_to_u64_saturating;
use crate::cdp_session::{CdpListenerId, CdpSession};
use crate::error::{FerriError, Result};

/// Options for `coverage.startJSCoverage(options?)`.
#[derive(Debug, Clone, Default)]
pub struct JsCoverageOptions {
  /// Forget scripts when a navigation clears the execution contexts.
  /// Defaults to `true`.
  pub reset_on_navigation: Option<bool>,
  /// Report scripts that have no URL. Defaults to `false`.
  pub report_anonymous_scripts: Option<bool>,
}

/// Options for `coverage.startCSSCoverage(options?)`.
#[derive(Debug, Clone, Default)]
pub struct CssCoverageOptions {
  /// Forget stylesheets when a navigation clears the execution contexts.
  /// Defaults to `true`.
  pub reset_on_navigation: Option<bool>,
}

/// One script's coverage: V8's `ScriptCoverage` plus its source.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JsCoverageEntry {
  pub url: String,
  pub script_id: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub source: Option<String>,
  /// What of each function ran, as V8 reports it.
  pub functions: Vec<FunctionCoverage>,
}

impl JsCoverageEntry {
  /// Total byte length of the script.
  ///
  /// Uses `source.len()` when the script source was captured, falling back to
  /// the maximum `endOffset` reported across `functions` ranges otherwise.
  #[must_use]
  pub fn total_bytes(&self) -> usize {
    if let Some(ref source) = self.source {
      return source.len();
    }
    let max_end = self
      .collect_ranges()
      .into_iter()
      .map(|(_, end, _)| end)
      .max()
      .unwrap_or(0);
    usize::try_from(max_end).unwrap_or(usize::MAX)
  }

  /// Number of executed (used) bytes, computed by flattening V8's nested
  /// `FunctionCoverage` byte ranges so inner `count == 0` blocks punch holes
  /// out of outer executed functions and inner executed closures reclaim them.
  #[must_use]
  pub fn used_bytes(&self) -> usize {
    let total = self.total_bytes();
    if total == 0 {
      return 0;
    }
    let total_u64 = u64::try_from(total).unwrap_or(u64::MAX);
    let nested = self.collect_ranges();
    if nested.is_empty() {
      return 0;
    }
    let used: u64 = flatten_used_ranges(nested, 1)
      .into_iter()
      .map(|r| {
        let start = r.start.min(total_u64);
        let end = r.end.min(total_u64);
        end.saturating_sub(start)
      })
      .sum();
    usize::try_from(used).unwrap_or(total).min(total)
  }

  /// Number of unexecuted (unused) bytes: `total_bytes() - used_bytes()`.
  #[must_use]
  pub fn unused_bytes(&self) -> usize {
    self.total_bytes().saturating_sub(self.used_bytes())
  }

  fn collect_ranges(&self) -> Vec<(u64, u64, u64)> {
    let ranges = self.functions.iter().flat_map(|function| &function.ranges);
    ranges
      .filter_map(|range| {
        let [start, end, count] =
          [range.start_offset, range.end_offset, range.count].map(|number| u64::try_from(number).ok());
        Some((start?, end?, count?)).filter(|(start, end, _)| end > start)
      })
      .collect()
  }
}

/// A used range of a stylesheet, as offsets into its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct CoverageRange {
  pub start: u64,
  pub end: u64,
}

/// One stylesheet's coverage.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CssCoverageEntry {
  pub url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub text: Option<String>,
  pub ranges: Vec<CoverageRange>,
}

impl CssCoverageEntry {
  /// Total byte length of the stylesheet.
  ///
  /// Uses `text.len()` when stylesheet text was captured, falling back to the
  /// maximum `end` offset in `ranges` otherwise.
  #[must_use]
  pub fn total_bytes(&self) -> usize {
    if let Some(ref text) = self.text {
      return text.len();
    }
    let max_end = self.ranges.iter().map(|r| r.end).max().unwrap_or(0);
    usize::try_from(max_end).unwrap_or(usize::MAX)
  }

  /// Number of used bytes across `ranges`, safely merging any overlapping or
  /// unsorted intervals and clamping to [`Self::total_bytes`].
  #[must_use]
  pub fn used_bytes(&self) -> usize {
    let total = self.total_bytes();
    if total == 0 || self.ranges.is_empty() {
      return 0;
    }
    let total_u64 = u64::try_from(total).unwrap_or(u64::MAX);
    let mut intervals: Vec<(u64, u64)> = self
      .ranges
      .iter()
      .filter_map(|r| {
        let start = r.start.min(total_u64);
        let end = r.end.min(total_u64);
        (end > start).then_some((start, end))
      })
      .collect();
    if intervals.is_empty() {
      return 0;
    }
    intervals.sort_unstable_by_key(|&(start, end)| (start, end));
    let mut used: u64 = 0;
    let mut cur_start = intervals[0].0;
    let mut cur_end = intervals[0].1;
    for &(start, end) in intervals.iter().skip(1) {
      if start <= cur_end {
        cur_end = cur_end.max(end);
      } else {
        used = used.saturating_add(cur_end - cur_start);
        cur_start = start;
        cur_end = end;
      }
    }
    used = used.saturating_add(cur_end - cur_start);
    usize::try_from(used).unwrap_or(total).min(total)
  }

  /// Number of unused bytes in the stylesheet: `total_bytes() - used_bytes()`.
  #[must_use]
  pub fn unused_bytes(&self) -> usize {
    self.total_bytes().saturating_sub(self.used_bytes())
  }
}

/// What a coverage run has collected so far, filled from event callbacks.
#[derive(Default)]
struct Collected {
  ids: FxHashSet<String>,
  sources: FxHashMap<String, String>,
  urls: FxHashMap<String, String>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Run {
  session: CdpSession,
  listener: CdpListenerId,
  collected: Arc<Mutex<Collected>>,
  fetches: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
  report_anonymous: bool,
}

impl Run {
  /// Let every event that arrived before the last reply reach its
  /// listener, then wait for the source fetches those started, so an
  /// entry does not lose its text to a race with `stop`.
  async fn settle(&self) {
    self.session.flush().await;
    let fetches = std::mem::take(&mut *lock(&self.fetches));
    for fetch in fetches {
      let _ = fetch.await;
    }
  }

  async fn finish(self) {
    self.session.off(self.listener);
    let _ = self.session.detach().await;
  }
}

/// A page's coverage state: one run of each kind at a time.
#[derive(Default)]
pub(crate) struct CoverageState {
  js: Option<Run>,
  css: Option<Run>,
}

/// Playwright: `page.coverage`.
#[derive(Clone)]
pub struct Coverage {
  page: Arc<crate::page::Page>,
}

impl Coverage {
  pub(crate) fn new(page: Arc<crate::page::Page>) -> Self {
    Self { page }
  }

  fn state(&self) -> &tokio::sync::Mutex<CoverageState> {
    self.page.coverage_state()
  }

  /// Do `work` on `session` for an event, without blocking the event
  /// pump, remembering the task so `stop` can wait for it.
  fn fetch_later(
    run_session: &CdpSession,
    fetches: &Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    work: impl FnOnce(CdpSession) -> futures::future::BoxFuture<'static, ()>,
  ) {
    let task = tokio::spawn(work(run_session.clone()));
    let mut fetches = lock(fetches);
    fetches.retain(|fetch| !fetch.is_finished());
    fetches.push(task);
  }

  /// Playwright: `coverage.startJSCoverage(options?)`.
  ///
  /// # Errors
  ///
  /// JavaScript coverage already running, a browser that is not
  /// Chromium, or a protocol failure.
  #[track_caller]
  pub fn start_js_coverage(&self) -> crate::action::Action<'_, JsCoverageOptions, ()> {
    crate::action::Action::new(move |opts| Box::pin(async move { self.start_js_coverage_impl(opts).await }))
  }

  async fn start_js_coverage_impl(&self, options: JsCoverageOptions) -> Result<()> {
    if self.page.inner().is_lightpanda() {
      return Err(FerriError::unsupported("JavaScript coverage needs Chromium"));
    }
    let mut state = self.state().lock().await;
    if state.js.is_some() {
      return Err(FerriError::invalid_argument(
        "coverage",
        "JSCoverage is already enabled",
      ));
    }
    let session = self.page.inner().new_cdp_session().await?;
    let reset = options.reset_on_navigation.unwrap_or(true);
    let report_anonymous = options.report_anonymous_scripts.unwrap_or(false);
    let collected = Arc::new(Mutex::new(Collected::default()));
    let fetches = Arc::new(Mutex::new(Vec::new()));
    let listener = {
      let (collected, fetches, pumped) = (Arc::clone(&collected), Arc::clone(&fetches), session.clone());
      session.listen(move |event| match event {
        CdpEvent::DebuggerScriptParsed(script) => {
          let id = script.script_id.clone();
          lock(&collected).ids.insert(id.clone());
          if script.url.is_empty() && !report_anonymous {
            return;
          }
          let collected = Arc::clone(&collected);
          Self::fetch_later(&pumped, &fetches, move |session| {
            Box::pin(async move {
              // The page may already have navigated away from the script.
              if let Ok(script) = session.execute(&GetScriptSource { script_id: &id }).await {
                lock(&collected).sources.insert(id, script.script_source);
              }
            })
          });
        },
        CdpEvent::RuntimeExecutionContextsCleared if reset => *lock(&collected) = Collected::default(),
        CdpEvent::DebuggerPaused(_) => Self::fetch_later(&pumped, &fetches, |session| {
          Box::pin(async move {
            let _ = session.execute(&Resume::default()).await;
          })
        }),
        _ => {},
      })
    };
    let started = async {
      session.execute(&runtime::Enable {}).await?;
      session.execute(&profiler::Enable {}).await?;
      let start = StartPreciseCoverage {
        call_count: Some(true),
        detailed: Some(true),
        ..StartPreciseCoverage::default()
      };
      session.execute(&start).await?;
      session.execute(&debugger::Enable::default()).await?;
      session.execute(&SetSkipAllPauses { skip: true }).await
    }
    .await;
    let run = Run {
      session,
      listener,
      collected,
      fetches,
      report_anonymous,
    };
    if let Err(error) = started {
      run.finish().await;
      return Err(error);
    }
    state.js = Some(run);
    Ok(())
  }

  /// Playwright: `coverage.stopJSCoverage(): Promise<JSCoverageEntry[]>`.
  /// Empty when coverage was not running.
  ///
  /// # Errors
  ///
  /// A protocol failure while collecting.
  pub async fn stop_js_coverage(&self) -> Result<Vec<JsCoverageEntry>> {
    let Some(run) = self.state().lock().await.js.take() else {
      return Ok(Vec::new());
    };
    let profile = run.session.execute(&TakePreciseCoverage {}).await;
    // Sources are fetched through the Debugger, so they are collected
    // before it is turned off.
    run.settle().await;
    let _ = run.session.execute(&StopPreciseCoverage {}).await;
    let _ = run.session.execute(&profiler::Disable {}).await;
    let _ = run.session.execute(&debugger::Disable {}).await;
    let entries = profile.map(|profile| {
      let collected = lock(&run.collected);
      profile
        .result
        .into_iter()
        .filter(|script| collected.ids.contains(&script.script_id))
        .filter(|script| run.report_anonymous || !script.url.is_empty())
        .map(|script| JsCoverageEntry {
          source: collected.sources.get(&script.script_id).cloned(),
          url: script.url,
          script_id: script.script_id,
          functions: script.functions,
        })
        .collect()
    });
    run.finish().await;
    entries
  }

  /// Playwright: `coverage.startCSSCoverage(options?)`.
  ///
  /// # Errors
  ///
  /// CSS coverage already running, a browser that is not Chromium, or a
  /// protocol failure.
  #[track_caller]
  pub fn start_css_coverage(&self) -> crate::action::Action<'_, CssCoverageOptions, ()> {
    crate::action::Action::new(move |opts| Box::pin(async move { self.start_css_coverage_impl(opts).await }))
  }

  async fn start_css_coverage_impl(&self, options: CssCoverageOptions) -> Result<()> {
    let mut state = self.state().lock().await;
    if state.css.is_some() {
      return Err(FerriError::invalid_argument(
        "coverage",
        "CSSCoverage is already enabled",
      ));
    }
    let session = self.page.inner().new_cdp_session().await?;
    let reset = options.reset_on_navigation.unwrap_or(true);
    let collected = Arc::new(Mutex::new(Collected::default()));
    let fetches = Arc::new(Mutex::new(Vec::new()));
    let listener = {
      let (collected, fetches, pumped) = (Arc::clone(&collected), Arc::clone(&fetches), session.clone());
      session.listen(move |event| match event {
        CdpEvent::CSSStyleSheetAdded(added) if !added.header.source_url.is_empty() => {
          let (id, url) = (added.header.style_sheet_id.clone(), added.header.source_url.clone());
          let collected = Arc::clone(&collected);
          Self::fetch_later(&pumped, &fetches, move |session| {
            Box::pin(async move {
              if let Ok(sheet) = session.execute(&GetStyleSheetText { style_sheet_id: &id }).await {
                let mut collected = lock(&collected);
                collected.urls.insert(id.clone(), url);
                collected.sources.insert(id, sheet.text);
              }
            })
          });
        },
        CdpEvent::RuntimeExecutionContextsCleared if reset => *lock(&collected) = Collected::default(),
        _ => {},
      })
    };
    let started = async {
      if self.page.inner().is_lightpanda() {
        return Err(FerriError::unsupported("CSS coverage needs Chromium"));
      }
      session.execute(&runtime::Enable {}).await?;
      session.execute(&dom::Enable::default()).await?;
      session.execute(&css::Enable {}).await?;
      session.execute(&StartRuleUsageTracking {}).await
    }
    .await;
    let run = Run {
      session,
      listener,
      collected,
      fetches,
      report_anonymous: false,
    };
    if let Err(error) = started {
      run.finish().await;
      return Err(error);
    }
    state.css = Some(run);
    Ok(())
  }

  /// Playwright: `coverage.stopCSSCoverage(): Promise<CSSCoverageEntry[]>`.
  /// Empty when coverage was not running.
  ///
  /// # Errors
  ///
  /// A protocol failure while collecting.
  pub async fn stop_css_coverage(&self) -> Result<Vec<CssCoverageEntry>> {
    let Some(run) = self.state().lock().await.css.take() else {
      return Ok(Vec::new());
    };
    let usage = run.session.execute(&StopRuleUsageTracking {}).await;
    // Stylesheet text is fetched through the CSS domain, which forgets
    // every sheet once disabled.
    run.settle().await;
    let _ = run.session.execute(&css::Disable {}).await;
    let _ = run.session.execute(&dom::Disable {}).await;
    let entries = usage.map(|usage| {
      let mut by_sheet: FxHashMap<String, Vec<(u64, u64, u64)>> = FxHashMap::default();
      for rule in usage.rule_usage {
        let [start, end] = [rule.start_offset, rule.end_offset].map(f64_to_u64_saturating);
        by_sheet
          .entry(rule.style_sheet_id)
          .or_default()
          .push((start, end, u64::from(rule.used)));
      }
      let collected = lock(&run.collected);
      collected
        .urls
        .iter()
        .map(|(id, url)| CssCoverageEntry {
          url: url.clone(),
          text: collected.sources.get(id).cloned(),
          ranges: disjoint_ranges(by_sheet.remove(id).unwrap_or_default()),
        })
        .collect()
    });
    run.finish().await;
    entries
  }
}

/// Playwright's `convertToDisjointRanges`: nested `(start, end, count)`
/// rule ranges flattened into the disjoint ranges where the innermost
/// rule was used, dropping ranges of one character or less.
fn disjoint_ranges(nested: Vec<(u64, u64, u64)>) -> Vec<CoverageRange> {
  flatten_used_ranges(nested, 2)
}

/// Flatten nested `(start, end, count)` intervals into disjoint ranges where
/// the innermost covering interval has `count > 0`, retaining ranges whose
/// byte length is at least `min_len`.
fn flatten_used_ranges(nested: Vec<(u64, u64, u64)>, min_len: u64) -> Vec<CoverageRange> {
  // (offset, is_end, length, count)
  let mut points: Vec<(u64, bool, u64, u64)> = Vec::with_capacity(nested.len() * 2);
  for (start, end, count) in nested {
    if end <= start {
      continue;
    }
    let length = end - start;
    points.push((start, false, length, count));
    points.push((end, true, length, count));
  }
  points.sort_by(|a, b| {
    a.0
      .cmp(&b.0)
      // Ends go before starts at the same offset.
      .then_with(|| b.1.cmp(&a.1))
      .then_with(|| {
        if a.1 {
          // Two ends: shorter range closes first; for equal spans higher count closes first.
          a.2.cmp(&b.2).then_with(|| b.3.cmp(&a.3))
        } else {
          // Two starts: longer range opens first; for equal spans lower count opens first
          // so a non-zero count sits on top of the stack.
          b.2.cmp(&a.2).then_with(|| a.3.cmp(&b.3))
        }
      })
  });
  let mut stack: Vec<u64> = Vec::new();
  let mut results: Vec<CoverageRange> = Vec::new();
  let mut last = 0;
  for (offset, is_end, _, count) in points {
    if stack.last().is_some_and(|top| *top > 0) && last < offset {
      match results.last_mut() {
        Some(previous) if previous.end == last => previous.end = offset,
        _ => results.push(CoverageRange {
          start: last,
          end: offset,
        }),
      }
    }
    last = offset;
    if is_end {
      stack.pop();
    } else {
      stack.push(count);
    }
  }
  results.retain(|range| range.end.saturating_sub(range.start) >= min_len);
  results
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  fn functions(told: serde_json::Value) -> Vec<FunctionCoverage> {
    serde_json::from_value(told).unwrap()
  }

  #[test]
  fn nested_rule_ranges_flatten_to_where_the_innermost_rule_was_used() {
    // An unused rule [0, 50) holding a used rule [10, 20), next to a
    // used rule [20, 30): the used parts merge, the rest is dropped.
    let ranges = disjoint_ranges(vec![(0, 50, 0), (10, 20, 1), (20, 30, 1)]);
    assert_eq!(ranges, vec![CoverageRange { start: 10, end: 30 }]);
    // A used rule holding an unused one leaves a hole.
    let ranges = disjoint_ranges(vec![(0, 40, 1), (10, 20, 0)]);
    assert_eq!(
      ranges,
      vec![
        CoverageRange { start: 0, end: 10 },
        CoverageRange { start: 20, end: 40 }
      ]
    );
    assert!(disjoint_ranges(vec![(5, 6, 1)]).is_empty(), "one character is dropped");
  }

  #[test]
  fn js_coverage_entry_computes_nested_used_and_unused_bytes() {
    // 100-byte script:
    // - top-level [0, 100) executed (count 1)
    // - unused function [20, 60) not executed (count 0), EXCEPT nested closure [30, 40) executed (count 3)
    // - function [70, 90) executed (count 2) with dead branch [75, 85) (count 0)
    // Unused intervals: [20, 30) = 10, [40, 60) = 20, [75, 85) = 10 => 40 unused, 60 used.
    let entry = JsCoverageEntry {
      url: "https://example.test/app.js".into(),
      script_id: "1".into(),
      source: Some("a".repeat(100)),
      functions: functions(json!([
        {
          "functionName": "",
          "isBlockCoverage": true,
          "ranges": [{ "startOffset": 0, "endOffset": 100, "count": 1 }]
        },
        {
          "functionName": "unusedOuter",
          "isBlockCoverage": true,
          "ranges": [
            { "startOffset": 20, "endOffset": 60, "count": 0 },
            { "startOffset": 30, "endOffset": 40, "count": 3 }
          ]
        },
        {
          "functionName": "withDeadBranch",
          "isBlockCoverage": true,
          "ranges": [
            { "startOffset": 70, "endOffset": 90, "count": 2 },
            { "startOffset": 75, "endOffset": 85, "count": 0 }
          ]
        },
      ])),
    };
    assert_eq!(entry.total_bytes(), 100);
    assert_eq!(entry.used_bytes(), 60);
    assert_eq!(entry.unused_bytes(), 40);

    // Without source text, total_bytes falls back to max endOffset.
    let no_source = JsCoverageEntry {
      url: "https://example.test/chunk.js".into(),
      script_id: "2".into(),
      source: None,
      functions: functions(json!([{
        "functionName": "",
        "ranges": [
          { "startOffset": 0, "endOffset": 80, "count": 1 },
          { "startOffset": 50, "endOffset": 80, "count": 0 }
        ]
      }])),
    };
    assert_eq!(no_source.total_bytes(), 80);
    assert_eq!(no_source.used_bytes(), 50);
    assert_eq!(no_source.unused_bytes(), 30);

    // Script with zero functions executed is 100% unused.
    let never_run = JsCoverageEntry {
      url: "https://example.test/lazy.js".into(),
      script_id: "3".into(),
      source: Some("x".repeat(42)),
      functions: Vec::new(),
    };
    assert_eq!(never_run.total_bytes(), 42);
    assert_eq!(never_run.used_bytes(), 0);
    assert_eq!(never_run.unused_bytes(), 42);
  }

  #[test]
  fn css_coverage_entry_computes_total_used_and_unused_bytes() {
    let entry = CssCoverageEntry {
      url: "https://example.test/site.css".into(),
      text: Some("b".repeat(200)),
      // Deliberately unsorted and overlapping ranges: [10, 40) U [30, 60) = [10, 60) (50 bytes)
      // plus [100, 125) (25 bytes) => 75 used, 125 unused.
      ranges: vec![
        CoverageRange { start: 100, end: 125 },
        CoverageRange { start: 10, end: 40 },
        CoverageRange { start: 30, end: 60 },
      ],
    };
    assert_eq!(entry.total_bytes(), 200);
    assert_eq!(entry.used_bytes(), 75);
    assert_eq!(entry.unused_bytes(), 125);

    // Missing text falls back to max range end.
    let no_text = CssCoverageEntry {
      url: "https://example.test/inline.css".into(),
      text: None,
      ranges: vec![CoverageRange { start: 20, end: 50 }],
    };
    assert_eq!(no_text.total_bytes(), 50);
    assert_eq!(no_text.used_bytes(), 30);
    assert_eq!(no_text.unused_bytes(), 20);
  }
}
