//! Main-thread task analysis: TBT, TTI, Max Potential FID, long tasks,
//! work breakdown by category, script bootup time, and per-host CPU time.
//!
//! Mirrors Lighthouse v12's `total-blocking-time`, `interactive`,
//! `max-potential-fid`, `long-tasks`, `mainthread-work-breakdown`, and
//! `bootup-time` audits.

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::event::{Micro, TraceEvent};
use crate::handlers::SCHEDULABLE_TASKS;
use crate::handlers::meta::Meta;
use crate::units::micros_to_ms;

/// Tasks longer than 50 ms block user input.
const LONG_TASK_THRESHOLD_MS: f64 = 50.0;

/// Quiet window required after FCP to declare the page interactive (TTI).
const TTI_QUIET_WINDOW_MS: f64 = 5_000.0;

/// Cap reported script bootup entries to keep reports concise.
const MAX_BOOTUP_SCRIPTS: usize = 50;

/// Events whose `args.data` may carry a script or stylesheet URL.
/// Checked before touching `args` so non-script events are never parsed.
const URL_BEARING_EVENTS: [&str; 12] = [
  "EvaluateScript",
  "v8.compile",
  "v8.compileModule",
  "v8.evaluateModule",
  "FunctionCall",
  "V8.Execute",
  "EvaluateModule",
  "CompileScript",
  "CompileModule",
  "ParseAuthorStyleSheet",
  "TimerFire",
  "XHRReadyStateChange",
];

/// A top-level main-thread task exceeding 50 ms.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LongTask {
  pub start_ms: f64,
  pub duration_ms: f64,
  pub blocking_ms: f64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
}

/// Self-time attributed to one Lighthouse main-thread work category.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MainThreadCategory {
  pub category: String,
  pub duration_ms: f64,
}

/// JavaScript execution and parse/compile time attributed to one script URL.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptBootup {
  pub url: String,
  pub total_ms: f64,
  pub scripting_ms: f64,
  pub script_parse_compile_ms: f64,
}

/// Everything derived from scanning main-thread tasks.
#[derive(Debug, Clone, Default)]
pub struct MainThreadSummary {
  pub long_tasks: Vec<LongTask>,
  pub total_blocking_time_ms: Option<f64>,
  pub time_to_interactive_ms: Option<f64>,
  pub max_potential_fid_ms: Option<f64>,
  pub main_thread_breakdown: Vec<MainThreadCategory>,
  pub bootup_time: Vec<ScriptBootup>,
  pub cpu_by_host: FxHashMap<String, f64>,
}

struct Task<'a> {
  event: &'a TraceEvent<'a>,
  children: Vec<&'a TraceEvent<'a>>,
  end: Micro,
}

struct Frame<'a> {
  start: Micro,
  end: Micro,
  child_us: Micro,
  category: &'static str,
  url: Option<&'a str>,
}

#[derive(Default)]
struct BootupAccum {
  total: Micro,
  scripting: Micro,
  parse_compile: Micro,
}

impl MainThreadSummary {
  /// Analyse main-thread work in a single pass over the renderer main thread.
  #[must_use]
  pub fn from_events(events: &[TraceEvent<'_>], meta: &Meta, first_paint_ts: Option<Micro>) -> Self {
    let Some((pid, tid)) = resolve_main_thread(events) else {
      return Self::default();
    };

    let main_events: Vec<&TraceEvent<'_>> = events.iter().filter(|e| e.pid == pid && e.tid == tid).collect();
    let tasks = collect_tasks(&main_events);
    if tasks.is_empty() {
      return Self::default();
    }

    let origin = meta.time_origin();
    let mut category_us: FxHashMap<&'static str, Micro> = FxHashMap::default();
    let mut bootup_by_url: FxHashMap<&str, BootupAccum> = FxHashMap::default();
    let mut cpu_us_by_host: FxHashMap<String, Micro> = FxHashMap::default();

    // (start_ms, end_ms, duration_ms, attributed_url)
    let mut task_spans: Vec<(f64, f64, f64, Option<String>)> = Vec::with_capacity(tasks.len());

    for task in &tasks {
      let mut task_url_us: FxHashMap<&str, Micro> = FxHashMap::default();
      account_task(
        task,
        &mut category_us,
        &mut bootup_by_url,
        &mut cpu_us_by_host,
        &mut task_url_us,
      );

      let dur_us = (task.end - task.event.ts).max(0);
      let start_ms = micros_to_ms(task.event.ts - origin);
      let end_ms = micros_to_ms(task.end - origin);
      let duration_ms = micros_to_ms(dur_us);

      let attributed_url = task_url_us
        .into_iter()
        .max_by(|(url_a, dur_a), (url_b, dur_b)| dur_a.cmp(dur_b).then_with(|| url_b.cmp(url_a)))
        .map(|(url, _)| url.to_string());

      task_spans.push((start_ms, end_ms, duration_ms, attributed_url));
    }

    task_spans.sort_by(|a, b| a.0.total_cmp(&b.0));

    let long_tasks: Vec<LongTask> = task_spans
      .iter()
      .filter(|(_, _, dur, _)| *dur > LONG_TASK_THRESHOLD_MS)
      .map(|(start_ms, _, duration_ms, url)| LongTask {
        start_ms: *start_ms,
        duration_ms: *duration_ms,
        blocking_ms: (*duration_ms - LONG_TASK_THRESHOLD_MS).max(0.0),
        url: url.clone(),
      })
      .collect();

    let (total_blocking_time_ms, time_to_interactive_ms, max_potential_fid_ms) = if let Some(fp_ts) = first_paint_ts {
      let fcp_ms = micros_to_ms(fp_ts - origin);
      let trace_end_ms = micros_to_ms(meta.trace_end - origin).max(fcp_ms);
      let tti_ms = compute_tti(&task_spans, fcp_ms, trace_end_ms);
      let tbt_ms = compute_tbt(&task_spans, fcp_ms, tti_ms);
      let max_fid_ms = compute_max_potential_fid(&task_spans, fcp_ms);
      (Some(tbt_ms), Some(tti_ms), max_fid_ms)
    } else {
      (None, None, None)
    };

    let mut main_thread_breakdown: Vec<MainThreadCategory> = category_us
      .into_iter()
      .filter(|(_, us)| *us > 0)
      .map(|(cat, us)| MainThreadCategory {
        category: cat.to_string(),
        duration_ms: micros_to_ms(us),
      })
      .collect();
    main_thread_breakdown.sort_by(|a, b| {
      b.duration_ms
        .total_cmp(&a.duration_ms)
        .then_with(|| a.category.cmp(&b.category))
    });

    let mut bootup_time: Vec<ScriptBootup> = bootup_by_url
      .into_iter()
      .filter(|(_, acc)| acc.total > 0 && (acc.scripting > 0 || acc.parse_compile > 0))
      .map(|(url, acc)| ScriptBootup {
        url: url.to_string(),
        total_ms: micros_to_ms(acc.total),
        scripting_ms: micros_to_ms(acc.scripting),
        script_parse_compile_ms: micros_to_ms(acc.parse_compile),
      })
      .collect();
    bootup_time.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms).then_with(|| a.url.cmp(&b.url)));
    bootup_time.truncate(MAX_BOOTUP_SCRIPTS);

    let cpu_by_host: FxHashMap<String, f64> = cpu_us_by_host
      .into_iter()
      .filter(|(_, us)| *us > 0)
      .map(|(host, us)| (host, micros_to_ms(us)))
      .collect();

    Self {
      long_tasks,
      total_blocking_time_ms,
      time_to_interactive_ms,
      max_potential_fid_ms,
      main_thread_breakdown,
      bootup_time,
      cpu_by_host,
    }
  }
}

/// Prefer the named `CrRendererMain` thread; fall back to whichever thread
/// ran the most schedulable tasks so synthetic traces without `thread_name`
/// metadata still work.
fn resolve_main_thread(events: &[TraceEvent<'_>]) -> Option<(i64, i64)> {
  if let Some(main) = crate::handlers::main_thread(events) {
    return Some(main);
  }
  let mut counts: FxHashMap<(i64, i64), usize> = FxHashMap::default();
  for event in events {
    if SCHEDULABLE_TASKS.contains(&event.name.as_ref()) && event.dur.is_some() {
      *counts.entry((event.pid, event.tid)).or_default() += 1;
    }
  }
  counts
    .into_iter()
    .max_by(|(k_a, c_a), (k_b, c_b)| c_a.cmp(c_b).then_with(|| k_b.cmp(k_a)))
    .map(|(key, _)| key)
}

/// Collect top-level schedulable tasks with their child events.
fn collect_tasks<'a>(events: &[&'a TraceEvent<'a>]) -> Vec<Task<'a>> {
  let mut tasks = Vec::new();
  let mut index = 0;

  while index < events.len() {
    let event = events[index];
    index += 1;
    if !SCHEDULABLE_TASKS.contains(&event.name.as_ref()) || event.dur.is_none() {
      continue;
    }

    let declared_end = event.end();
    let mut end = declared_end;
    let mut children = Vec::new();
    while index < events.len() && events[index].ts < declared_end {
      let child = events[index];
      if SCHEDULABLE_TASKS.contains(&child.name.as_ref()) && child.dur.is_some() {
        end = child.ts - 1;
        break;
      }
      children.push(child);
      index += 1;
    }
    if end >= event.ts {
      tasks.push(Task { event, children, end });
    }
  }
  tasks
}

/// Compute non-overlapping self-time for every nested event in one task.
fn account_task<'a>(
  task: &Task<'a>,
  category_us: &mut FxHashMap<&'static str, Micro>,
  bootup_by_url: &mut FxHashMap<&'a str, BootupAccum>,
  cpu_us_by_host: &mut FxHashMap<String, Micro>,
  task_url_us: &mut FxHashMap<&'a str, Micro>,
) {
  let mut stack: Vec<Frame<'a>> = Vec::with_capacity(8);
  stack.push(Frame {
    start: task.event.ts,
    end: task.end,
    child_us: 0,
    category: "other",
    url: None,
  });

  for &child in &task.children {
    if child.dur.is_none_or(|d| d <= 0) {
      continue;
    }
    let child_end = child.end().min(task.end);
    if child_end <= child.ts {
      continue;
    }

    while stack.len() > 1 && stack.last().is_some_and(|f| f.end <= child.ts) {
      if let Some(frame) = stack.pop() {
        flush_frame(
          &frame,
          stack.last_mut(),
          category_us,
          bootup_by_url,
          cpu_us_by_host,
          task_url_us,
        );
      }
    }

    let Some(parent) = stack.last() else {
      continue;
    };
    let clamped_start = child.ts.max(parent.start);
    let clamped_end = child_end.min(parent.end);
    if clamped_end <= clamped_start {
      continue;
    }

    let category = classify_event(&child.name);
    let url = extract_event_url(child).or(parent.url);
    stack.push(Frame {
      start: clamped_start,
      end: clamped_end,
      child_us: 0,
      category,
      url,
    });
  }

  while let Some(frame) = stack.pop() {
    flush_frame(
      &frame,
      stack.last_mut(),
      category_us,
      bootup_by_url,
      cpu_us_by_host,
      task_url_us,
    );
  }
}

fn flush_frame<'a>(
  frame: &Frame<'a>,
  parent: Option<&mut Frame<'a>>,
  category_us: &mut FxHashMap<&'static str, Micro>,
  bootup_by_url: &mut FxHashMap<&'a str, BootupAccum>,
  cpu_us_by_host: &mut FxHashMap<String, Micro>,
  task_url_us: &mut FxHashMap<&'a str, Micro>,
) {
  let total_us = (frame.end - frame.start).max(0);
  let self_us = (total_us - frame.child_us).max(0);

  if let Some(parent) = parent {
    parent.child_us = parent.child_us.saturating_add(total_us);
  }
  if self_us <= 0 {
    return;
  }

  *category_us.entry(frame.category).or_default() += self_us;

  if let Some(url) = frame.url {
    *task_url_us.entry(url).or_default() += self_us;
    let entry = bootup_by_url.entry(url).or_default();
    entry.total += self_us;
    match frame.category {
      "scriptEvaluation" => entry.scripting += self_us,
      "scriptParseCompile" => entry.parse_compile += self_us,
      _ => {},
    }
    if let Some(host) = host_of(url) {
      *cpu_us_by_host.entry(host).or_default() += self_us;
    }
  }
}

/// First 5-second quiet window without >50ms tasks after FCP, falling back
/// to the end of the trace when the trace never stayed quiet that long.
fn compute_tti(task_spans: &[(f64, f64, f64, Option<String>)], fcp_ms: f64, trace_end_ms: f64) -> f64 {
  let mut window_start = fcp_ms;
  for &(start_ms, end_ms, duration_ms, _) in task_spans {
    if end_ms <= fcp_ms || duration_ms <= LONG_TASK_THRESHOLD_MS {
      continue;
    }
    if start_ms - window_start >= TTI_QUIET_WINDOW_MS {
      return window_start;
    }
    window_start = window_start.max(end_ms);
  }
  if trace_end_ms - window_start >= TTI_QUIET_WINDOW_MS {
    window_start
  } else {
    trace_end_ms.max(window_start)
  }
}

/// Sum of blocking time (`(dur - 50ms).max(0)`) for top-level tasks between
/// FCP and TTI.
fn compute_tbt(task_spans: &[(f64, f64, f64, Option<String>)], fcp_ms: f64, tti_ms: f64) -> f64 {
  let mut tbt = 0.0;
  for &(start_ms, end_ms, _, _) in task_spans {
    if end_ms <= fcp_ms || start_ms >= tti_ms {
      continue;
    }
    let clipped_start = start_ms.max(fcp_ms);
    let clipped_end = end_ms.min(tti_ms);
    let clipped_dur = (clipped_end - clipped_start).max(0.0);
    tbt += (clipped_dur - LONG_TASK_THRESHOLD_MS).max(0.0);
  }
  tbt
}

/// Longest top-level main-thread task duration overlapping after FCP.
fn compute_max_potential_fid(task_spans: &[(f64, f64, f64, Option<String>)], fcp_ms: f64) -> Option<f64> {
  let mut max_dur: Option<f64> = None;
  for &(start_ms, end_ms, _, _) in task_spans {
    if end_ms <= fcp_ms {
      continue;
    }
    let clipped_dur = (end_ms - start_ms.max(fcp_ms)).max(0.0);
    max_dur = Some(max_dur.map_or(clipped_dur, |prev| prev.max(clipped_dur)));
  }
  max_dur
}

/// Map a Blink/V8 trace event name to Lighthouse's main-thread work category.
fn classify_event(name: &str) -> &'static str {
  match name {
    "EvaluateScript"
    | "v8.evaluateModule"
    | "EvaluateModule"
    | "FunctionCall"
    | "EventDispatch"
    | "TimerFire"
    | "FireAnimationFrame"
    | "FireIdleCallback"
    | "RunMicrotasks"
    | "V8.Execute"
    | "v8.callFunction"
    | "V8.RunMicrotasks"
    | "XHRReadyStateChange"
    | "XHRLoad" => "scriptEvaluation",
    "v8.compile"
    | "v8.compileModule"
    | "v8.parseOnBackground"
    | "V8.CompileScript"
    | "V8.CompileCode"
    | "V8.ParseFunction"
    | "V8.ParseProgram"
    | "CompileScript"
    | "CompileModule"
    | "ParseScriptOnBackground" => "scriptParseCompile",
    "Layout"
    | "UpdateLayoutTree"
    | "RecalculateStyles"
    | "ParseAuthorStyleSheet"
    | "ScheduleStyleRecalculation"
    | "InvalidateLayout"
    | "UpdateLayerTree" => "styleLayout",
    "Paint" | "CompositeLayers" | "PaintImage" | "Decode Image" | "ResizeImage" | "RasterTask" | "Rasterize"
    | "Commit" | "Layerize" | "PrePaint" | "HitTest" | "ScrollLayer" | "UpdateLayer" => "paintCompositeRender",
    "ParseHTML" | "ParseCSS" => "parseHTML",
    "MajorGC" | "MinorGC" | "GCEvent" => "garbageCollection",
    _ if name.starts_with("V8.GC") || name.starts_with("BlinkGC") || name.starts_with("CppGC") => "garbageCollection",
    _ => "other",
  }
}

fn extract_event_url<'a>(event: &'a TraceEvent<'a>) -> Option<&'a str> {
  if !URL_BEARING_EVENTS.contains(&event.name.as_ref()) {
    return None;
  }
  let data = event.data()?;
  for key in ["url", "scriptName", "styleSheetUrl"] {
    if let Some(url) = data.get(key).and_then(serde_json::Value::as_str)
      && !url.is_empty()
    {
      return Some(url);
    }
  }
  data
    .get("stackTrace")
    .and_then(serde_json::Value::as_array)
    .and_then(|frames| {
      frames
        .iter()
        .filter_map(|f| f.get("url").and_then(serde_json::Value::as_str))
        .find(|u| !u.is_empty())
    })
}

fn host_of(url: &str) -> Option<String> {
  let (_, rest) = url.split_once("://")?;
  let authority = rest.split(['/', '?', '#']).next()?;
  let host = authority.split('@').next_back()?.split(':').next()?;
  if host.is_empty() { None } else { Some(host.to_string()) }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn computes_observed_tbt_tti_max_fid_long_tasks_breakdown_and_bootup() {
    // Navigation at 0 us, FCP at 100 ms (100_000 us).
    // Task 1: 50ms..80ms (30ms, before FCP -> not in TBT, not a long task)
    // Task 2: 120ms..240ms (120ms -> 70ms blocking, attributed to app.js: 40ms compile, 60ms eval, 20ms layout inside eval)
    // Task 3: 300ms..390ms (90ms -> 40ms blocking, attributed to tracker.other/t.js)
    // Quiet window starts at 390ms; trace ends at 6000ms (> 5000ms quiet -> TTI = 390ms).
    let raw = br#"[
      {"name":"thread_name","ph":"M","ts":0,"pid":1,"tid":10,"args":{"name":"CrRendererMain"}},
      {"name":"TracingStartedInBrowser","ph":"I","ts":0,"pid":1,"tid":1,
       "args":{"data":{"frames":[{"frame":"F1","url":"https://site.example/","isInPrimaryMainFrame":true,"isOutermostMainFrame":true}]}}},
      {"name":"navigationStart","ph":"I","ts":0,"pid":1,"tid":10,
       "args":{"frame":"F1","data":{"navigationId":"N1","documentLoaderURL":"https://site.example/","frame":"F1"}}},
      {"name":"RunTask","ph":"X","ts":50000,"dur":30000,"pid":1,"tid":10,"args":{}},
      {"name":"ParseHTML","ph":"X","ts":52000,"dur":20000,"pid":1,"tid":10,"args":{}},
      {"name":"RunTask","ph":"X","ts":120000,"dur":120000,"pid":1,"tid":10,"args":{}},
      {"name":"v8.compile","ph":"X","ts":120000,"dur":40000,"pid":1,"tid":10,
       "args":{"data":{"url":"https://site.example/app.js"}}},
      {"name":"EvaluateScript","ph":"X","ts":160000,"dur":80000,"pid":1,"tid":10,
       "args":{"data":{"url":"https://site.example/app.js"}}},
      {"name":"Layout","ph":"X","ts":200000,"dur":20000,"pid":1,"tid":10,"args":{}},
      {"name":"RunTask","ph":"X","ts":300000,"dur":90000,"pid":1,"tid":10,"args":{}},
      {"name":"FunctionCall","ph":"X","ts":305000,"dur":80000,"pid":1,"tid":10,
       "args":{"data":{"url":"https://tracker.other/t.js"}}},
      {"name":"MajorGC","ph":"X","ts":370000,"dur":10000,"pid":1,"tid":10,"args":{}},
      {"name":"RunTask","ph":"X","ts":5990000,"dur":10000,"pid":1,"tid":10,"args":{}}
    ]"#;
    let events = crate::event::parse(raw).unwrap_or_default();
    let meta = Meta::from_events(&events);
    let summary = MainThreadSummary::from_events(&events, &meta, Some(100_000));

    // Long tasks: 120ms (70ms blocking) and 90ms (40ms blocking) -> TBT = 110ms.
    assert_eq!(summary.long_tasks.len(), 2);
    assert!((summary.long_tasks[0].duration_ms - 120.0).abs() < 1e-6);
    assert!((summary.long_tasks[0].blocking_ms - 70.0).abs() < 1e-6);
    assert_eq!(
      summary.long_tasks[0].url.as_deref(),
      Some("https://site.example/app.js")
    );
    assert!((summary.long_tasks[1].duration_ms - 90.0).abs() < 1e-6);
    assert!((summary.long_tasks[1].blocking_ms - 40.0).abs() < 1e-6);
    assert_eq!(summary.long_tasks[1].url.as_deref(), Some("https://tracker.other/t.js"));

    assert_eq!(summary.total_blocking_time_ms, Some(110.0));
    assert_eq!(summary.time_to_interactive_ms, Some(390.0));
    assert_eq!(summary.max_potential_fid_ms, Some(120.0));

    // Verify self-time breakdown sums to total task duration (30 + 120 + 90 + 10 = 250 ms) with zero double counting.
    let total_breakdown: f64 = summary.main_thread_breakdown.iter().map(|c| c.duration_ms).sum();
    assert!((total_breakdown - 250.0).abs() < 1e-6, "got {total_breakdown}");

    let cat_ms = |name: &str| {
      summary
        .main_thread_breakdown
        .iter()
        .find(|c| c.category == name)
        .map_or(0.0, |c| c.duration_ms)
    };
    assert!((cat_ms("scriptParseCompile") - 40.0).abs() < 1e-6);
    // 60ms self in EvaluateScript (80 - 20 Layout) + 70ms self in FunctionCall (80 - 10 MajorGC) = 130ms
    assert!((cat_ms("scriptEvaluation") - 130.0).abs() < 1e-6);
    assert!((cat_ms("styleLayout") - 20.0).abs() < 1e-6);
    assert!((cat_ms("garbageCollection") - 10.0).abs() < 1e-6);
    assert!((cat_ms("parseHTML") - 20.0).abs() < 1e-6);

    // Bootup time & per-host CPU attribution
    assert_eq!(summary.bootup_time.len(), 2);
    assert_eq!(summary.bootup_time[0].url, "https://site.example/app.js");
    assert!((summary.bootup_time[0].total_ms - 120.0).abs() < 1e-6);
    assert!((summary.bootup_time[0].scripting_ms - 60.0).abs() < 1e-6);
    assert!((summary.bootup_time[0].script_parse_compile_ms - 40.0).abs() < 1e-6);
    assert!((summary.cpu_by_host.get("tracker.other").copied().unwrap_or(0.0) - 80.0).abs() < 1e-6);
  }
}
