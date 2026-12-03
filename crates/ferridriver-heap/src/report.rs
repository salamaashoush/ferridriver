//! High-level heap leak detection and summary reports with compact Markdown rendering.
//!
//! Built on [`Analysis`] to collapse multi-step heap investigations (summary,
//! class diffs, dominators, retaining paths, detached DOM, duplicate strings)
//! into a single structured call with an LLM- and CI-ready Markdown view.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::analysis::{Analysis, Statistics};
use crate::filters::RetainedByContextSummary;
use crate::paths::{PathLimits, RetainingEdge};
use crate::query::DuplicateStringGroup;

/// Alias for [`Statistics`] used in [`HeapSummaryReport`].
pub type HeapStatistics = Statistics;

const DEFAULT_TOP_CLASSES: usize = 10;
const DEFAULT_MIN_DELTA_BYTES: i64 = 10_000;
const DEFAULT_MAX_RETAINING_PATHS: usize = 2;
const DEFAULT_MAX_PATH_DEPTH: usize = 12;
const DEFAULT_TOP_DETACHED_NODES: usize = 10;
const DEFAULT_TOP_DUPLICATE_STRINGS: usize = 5;
const DEFAULT_REPORT_PATH_NODES: usize = 1000;
const DEFAULT_REPORT_PATH_SIBLINGS: usize = 20;

/// Tuning knobs for [`Analysis::detect_leaks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LeakOptions {
  /// Maximum number of growing classes to include in [`LeakReport::growing_classes`].
  pub top_classes: usize,
  /// Minimum net byte growth (`size_delta`) for a class to be reported as growing.
  pub min_delta_bytes: i64,
  /// Maximum retaining path chains to format per leaked class sample object.
  pub max_retaining_paths: usize,
  /// Maximum retaining-path depth (also bounds dominator chain display).
  pub max_path_depth: usize,
}

impl Default for LeakOptions {
  fn default() -> Self {
    Self {
      top_classes: DEFAULT_TOP_CLASSES,
      min_delta_bytes: DEFAULT_MIN_DELTA_BYTES,
      max_retaining_paths: DEFAULT_MAX_RETAINING_PATHS,
      max_path_depth: DEFAULT_MAX_PATH_DEPTH,
    }
  }
}

/// One class that grew between the baseline and current snapshot, annotated
/// with its heaviest newly allocated sample and why it is still retained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeakedClass {
  pub name: String,
  pub count_delta: i64,
  pub size_delta: i64,
  pub added_count: usize,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub sample_node_id: Option<u64>,
  pub dominator_chain: Vec<String>,
  pub retaining_paths: Vec<String>,
}

/// One detached DOM tree node and a compact retaining path keeping it alive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedDomItem {
  pub id: u64,
  pub name: String,
  pub retained_size: u64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub retaining_path: Option<String>,
}

/// Aggregate view of detached DOM nodes in a snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachedDomSummary {
  pub count: usize,
  /// Non-overlapping retained size held by detached DOM subtrees.
  pub retained_bytes: u64,
  pub top_nodes: Vec<DetachedDomItem>,
}

/// Compact per-class summary for [`HeapSummaryReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassAggregateSummary {
  pub class_key: String,
  pub name: String,
  pub count: usize,
  pub self_size: u64,
  pub retained_size: u64,
  pub distance: i64,
}

/// Single-call leak report comparing a current [`Analysis`] against a baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeakReport {
  pub v8_delta_bytes: i64,
  pub native_delta_bytes: i64,
  pub total_delta_bytes: i64,
  pub detached_dom_delta_count: i64,
  pub detached_dom_delta_bytes: i64,
  pub growing_classes: Vec<LeakedClass>,
  pub detached_dom: DetachedDomSummary,
  pub top_duplicate_strings: Vec<DuplicateStringGroup>,
}

/// Single-call overview of one heap snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeapSummaryReport {
  pub statistics: HeapStatistics,
  pub top_classes: Vec<ClassAggregateSummary>,
  pub detached_dom: DetachedDomSummary,
  pub context_summary: RetainedByContextSummary,
  pub top_duplicate_strings: Vec<DuplicateStringGroup>,
}

impl Analysis {
  /// Compare `self` against an earlier `base` snapshot and produce a single
  /// structured leak report covering heap deltas, top growing classes with
  /// dominators and retaining paths, detached DOM growth, and duplicate strings.
  #[must_use]
  pub fn detect_leaks(&self, base: &Analysis, opts: &LeakOptions) -> LeakReport {
    let after_stats = self.statistics();
    let before_stats = base.statistics();

    let v8_delta_bytes = signed_diff(after_stats.v8heap.total, before_stats.v8heap.total);
    let native_delta_bytes = signed_diff(after_stats.native.total, before_stats.native.total);
    let total_delta_bytes = signed_diff(after_stats.total, before_stats.total);

    let detached_dom = self.detached_dom_summary(DEFAULT_TOP_DETACHED_NODES, opts.max_path_depth);
    let base_detached = base.detached_dom_summary(0, 0);
    let detached_dom_delta_count = signed_diff_usize(detached_dom.count, base_detached.count);
    let detached_dom_delta_bytes = signed_diff(detached_dom.retained_bytes, base_detached.retained_bytes);

    let diff = self.diff_since(base);
    let mut growing: Vec<(&str, &crate::ClassDiff)> = diff
      .iter()
      .filter(|(_, class)| {
        class.size_delta >= opts.min_delta_bytes
          && (class.size_delta > 0 || (opts.min_delta_bytes <= 0 && class.count_delta > 0))
      })
      .map(|(key, class)| (key.as_str(), class))
      .collect();
    growing.sort_by(|(key_a, a), (key_b, b)| {
      b.size_delta
        .cmp(&a.size_delta)
        .then_with(|| b.count_delta.cmp(&a.count_delta))
        .then_with(|| key_a.cmp(key_b))
    });
    growing.truncate(opts.top_classes);

    let field_count = self.snapshot.node_layout.field_count;
    let growing_classes = growing
      .into_iter()
      .map(|(_, class)| {
        let sample_ordinal = class
          .added_indexes
          .iter()
          .map(|&index| index / field_count)
          .max_by_key(|&ordinal| (self.retained_size(ordinal), self.snapshot.node_self_size(ordinal)));

        let sample_node_id = sample_ordinal.map(|ordinal| self.snapshot.node_id(ordinal));
        let dominator_chain = sample_ordinal.map_or_else(Vec::new, |ordinal| {
          self.format_dominator_chain(ordinal, opts.max_path_depth.max(1))
        });
        let retaining_paths = sample_ordinal.map_or_else(Vec::new, |ordinal| {
          if opts.max_retaining_paths == 0 || opts.max_path_depth == 0 {
            return Vec::new();
          }
          let paths = self.retaining_paths(
            ordinal,
            PathLimits {
              depth: opts.max_path_depth,
              nodes: DEFAULT_REPORT_PATH_NODES,
              siblings: DEFAULT_REPORT_PATH_SIBLINGS,
            },
          );
          let target_label = format!(
            "{} @{}",
            sanitize_inline(self.node_name_cow(ordinal).as_ref(), 48),
            self.snapshot.node_id(ordinal)
          );
          collect_retaining_path_strings(&paths.paths, &target_label, opts.max_retaining_paths)
        });

        LeakedClass {
          name: class.name.clone(),
          count_delta: class.count_delta,
          size_delta: class.size_delta,
          added_count: class.added_count,
          sample_node_id,
          dominator_chain,
          retaining_paths,
        }
      })
      .collect();

    let mut top_duplicate_strings = self.duplicate_strings();
    top_duplicate_strings.truncate(DEFAULT_TOP_DUPLICATE_STRINGS);

    LeakReport {
      v8_delta_bytes,
      native_delta_bytes,
      total_delta_bytes,
      detached_dom_delta_count,
      detached_dom_delta_bytes,
      growing_classes,
      detached_dom,
      top_duplicate_strings,
    }
  }

  /// Summarize a single snapshot: breakdown statistics, top classes by
  /// retained size, detached DOM nodes, closure context retention, and
  /// top duplicate strings.
  #[must_use]
  pub fn summary_report(&self, top_classes: usize) -> HeapSummaryReport {
    let statistics = self.statistics();

    let mut classes: Vec<ClassAggregateSummary> = self
      .cached_aggregates()
      .iter()
      .map(|(class_key, aggregate)| ClassAggregateSummary {
        class_key: class_key.clone(),
        name: aggregate.name.clone(),
        count: aggregate.count,
        self_size: aggregate.self_size,
        retained_size: aggregate.max_ret,
        distance: aggregate.distance,
      })
      .collect();
    classes.sort_by(|a, b| {
      b.retained_size
        .cmp(&a.retained_size)
        .then_with(|| a.class_key.cmp(&b.class_key))
    });
    classes.truncate(top_classes);

    let detached_dom = self.detached_dom_summary(DEFAULT_TOP_DETACHED_NODES, DEFAULT_MAX_PATH_DEPTH);
    let context_summary = self.retained_by_context_summary();
    let mut top_duplicate_strings = self.duplicate_strings();
    top_duplicate_strings.truncate(DEFAULT_TOP_DUPLICATE_STRINGS);

    HeapSummaryReport {
      statistics,
      top_classes: classes,
      detached_dom,
      context_summary,
      top_duplicate_strings,
    }
  }

  fn format_dominator_chain(&self, ordinal: usize, max_steps: usize) -> Vec<String> {
    self
      .dominator_chain(ordinal)
      .into_iter()
      .take(max_steps)
      .map(|step| {
        format!(
          "{} @{} ({})",
          sanitize_inline(&step.node_name, 48),
          step.node_id,
          format_bytes(step.retained_size)
        )
      })
      .collect()
  }

  fn detached_dom_summary(&self, top_limit: usize, max_path_depth: usize) -> DetachedDomSummary {
    let snapshot = &self.snapshot;
    let mut detached: Vec<usize> = Vec::new();
    let mut retained_bytes = 0u64;

    for ordinal in 0..snapshot.node_count {
      if !self.is_detached_dom_tree_node(ordinal) {
        continue;
      }
      detached.push(ordinal);
      if !self.has_detached_dom_dominator(ordinal) {
        retained_bytes = retained_bytes.saturating_add(self.retained_size(ordinal));
      }
    }

    let count = detached.len();
    if top_limit == 0 || detached.is_empty() {
      return DetachedDomSummary {
        count,
        retained_bytes,
        top_nodes: Vec::new(),
      };
    }

    detached.sort_by(|&a, &b| {
      self
        .retained_size(b)
        .cmp(&self.retained_size(a))
        .then_with(|| snapshot.node_id(a).cmp(&snapshot.node_id(b)))
    });
    detached.truncate(top_limit);

    let top_nodes = detached
      .into_iter()
      .map(|ordinal| {
        let id = snapshot.node_id(ordinal);
        let name = self.node_name(ordinal);
        let retained_size = self.retained_size(ordinal);
        let retaining_path = if max_path_depth > 0 {
          let paths = self.retaining_paths(
            ordinal,
            PathLimits {
              depth: max_path_depth,
              nodes: DEFAULT_REPORT_PATH_NODES,
              siblings: DEFAULT_REPORT_PATH_SIBLINGS,
            },
          );
          let target_label = format!("{} @{id}", sanitize_inline(&name, 48));
          collect_retaining_path_strings(&paths.paths, &target_label, 1)
            .into_iter()
            .next()
        } else {
          None
        };
        DetachedDomItem {
          id,
          name,
          retained_size,
          retaining_path,
        }
      })
      .collect();

    DetachedDomSummary {
      count,
      retained_bytes,
      top_nodes,
    }
  }

  fn has_detached_dom_dominator(&self, ordinal: usize) -> bool {
    let mut current = ordinal;
    while self.dominators[current] != current {
      current = self.dominators[current];
      if self.is_detached_dom_tree_node(current) {
        return true;
      }
    }
    false
  }
}

impl LeakReport {
  /// Render a compact Markdown report suitable for LLM context windows and CI logs.
  #[must_use]
  pub fn to_markdown(&self) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Heap Leak Report");
    let _ = writeln!(out);
    let _ = writeln!(
      out,
      "- **Total delta:** {} (V8: {}, Native: {})",
      format_signed_bytes(self.total_delta_bytes),
      format_signed_bytes(self.v8_delta_bytes),
      format_signed_bytes(self.native_delta_bytes)
    );
    let _ = writeln!(
      out,
      "- **Detached DOM:** {} node(s), {} ({} nodes, {})",
      self.detached_dom.count,
      format_bytes(self.detached_dom.retained_bytes),
      format_signed_count(self.detached_dom_delta_count),
      format_signed_bytes(self.detached_dom_delta_bytes)
    );
    let _ = writeln!(out);

    let _ = writeln!(out, "## Growing Classes");
    if self.growing_classes.is_empty() {
      let _ = writeln!(out, "_No classes exceeded the growth threshold._");
    } else {
      let _ = writeln!(out, "| Class | Count Δ | Size Δ | Added | Sample ID |");
      let _ = writeln!(out, "| --- | ---: | ---: | ---: | ---: |");
      for class in &self.growing_classes {
        let sample = class
          .sample_node_id
          .map_or_else(|| "-".to_string(), |id| format!("@{id}"));
        let _ = writeln!(
          out,
          "| {} | {} | {} | {} | {} |",
          sanitize_table_cell(&class.name, 48),
          format_signed_count(class.count_delta),
          format_signed_bytes(class.size_delta),
          class.added_count,
          sample
        );
      }

      for class in &self.growing_classes {
        if class.dominator_chain.is_empty() && class.retaining_paths.is_empty() {
          continue;
        }
        let _ = writeln!(out);
        let _ = writeln!(
          out,
          "### {} ({}, {} objs)",
          sanitize_inline(&class.name, 64),
          format_signed_bytes(class.size_delta),
          format_signed_count(class.count_delta)
        );
        if !class.dominator_chain.is_empty() {
          let _ = writeln!(out, "- Dominators: {}", class.dominator_chain.join(" <- "));
        }
        for path in &class.retaining_paths {
          let _ = writeln!(out, "- Retainer: `{path}`");
        }
      }
    }

    write_detached_dom_markdown(&mut out, &self.detached_dom);
    write_duplicate_strings_markdown(&mut out, &self.top_duplicate_strings);
    out
  }
}

impl HeapSummaryReport {
  /// Render a compact Markdown summary suitable for LLM context windows and CI logs.
  #[must_use]
  pub fn to_markdown(&self) -> String {
    let mut out = String::new();
    let stats = &self.statistics;
    let ctx = &self.context_summary;

    let _ = writeln!(out, "# Heap Summary Report");
    let _ = writeln!(out);
    let _ = writeln!(
      out,
      "- **Total:** {} (V8: {}, Native: {}, TypedArrays: {})",
      format_bytes(stats.total),
      format_bytes(stats.v8heap.total),
      format_bytes(stats.native.total),
      format_bytes(stats.native.typed_arrays)
    );
    let _ = writeln!(
      out,
      "- **V8 breakdown:** strings {}, JS arrays {}, code {}, system {}",
      format_bytes(stats.v8heap.strings),
      format_bytes(stats.v8heap.js_arrays),
      format_bytes(stats.v8heap.code),
      format_bytes(stats.v8heap.system)
    );
    let _ = writeln!(
      out,
      "- **Closure contexts:** {} context(s), retaining {} across {} object(s)",
      ctx.context_count,
      format_bytes(ctx.retained_by_context_size),
      ctx.retained_by_context_count
    );
    let _ = writeln!(
      out,
      "- **Detached DOM:** {} node(s), {}",
      self.detached_dom.count,
      format_bytes(self.detached_dom.retained_bytes)
    );
    let _ = writeln!(out);

    let _ = writeln!(out, "## Top Classes");
    if self.top_classes.is_empty() {
      let _ = writeln!(out, "_No classes recorded._");
    } else {
      let _ = writeln!(out, "| Class | Count | Self Size | Retained Size | Distance |");
      let _ = writeln!(out, "| --- | ---: | ---: | ---: | ---: |");
      for class in &self.top_classes {
        let _ = writeln!(
          out,
          "| {} | {} | {} | {} | {} |",
          sanitize_table_cell(&class.name, 48),
          class.count,
          format_bytes(class.self_size),
          format_bytes(class.retained_size),
          class.distance
        );
      }
    }

    write_detached_dom_markdown(&mut out, &self.detached_dom);
    write_duplicate_strings_markdown(&mut out, &self.top_duplicate_strings);
    out
  }
}

fn write_detached_dom_markdown(out: &mut String, summary: &DetachedDomSummary) {
  if summary.count == 0 {
    return;
  }
  let _ = writeln!(out);
  let _ = writeln!(
    out,
    "## Detached DOM ({} nodes, {})",
    summary.count,
    format_bytes(summary.retained_bytes)
  );
  if summary.top_nodes.is_empty() {
    return;
  }
  let _ = writeln!(out, "| ID | Node | Retained Size | Retaining Path |");
  let _ = writeln!(out, "| ---: | --- | ---: | --- |");
  for item in &summary.top_nodes {
    let path = item
      .retaining_path
      .as_deref()
      .map_or_else(|| "-".to_string(), |p| format!("`{}`", sanitize_table_cell(p, 120)));
    let _ = writeln!(
      out,
      "| @{} | {} | {} | {} |",
      item.id,
      sanitize_table_cell(&item.name, 40),
      format_bytes(item.retained_size),
      path
    );
  }
}

fn write_duplicate_strings_markdown(out: &mut String, groups: &[DuplicateStringGroup]) {
  if groups.is_empty() {
    return;
  }
  let _ = writeln!(out);
  let _ = writeln!(out, "## Top Duplicate Strings");
  let _ = writeln!(out, "| String | Copies | Self Size | Retained Size |");
  let _ = writeln!(out, "| --- | ---: | ---: | ---: |");
  for group in groups {
    let _ = writeln!(
      out,
      "| `{}` | {} | {} | {} |",
      sanitize_table_cell(&group.value, 48),
      group.count,
      format_bytes(group.total_self_size),
      format_bytes(group.total_retained_size)
    );
  }
}

/// Flatten up to `max_paths` root-to-target chains iteratively from a retaining forest.
fn collect_retaining_path_strings(roots: &[RetainingEdge], target_label: &str, max_paths: usize) -> Vec<String> {
  if max_paths == 0 || roots.is_empty() {
    return Vec::new();
  }
  let mut out = Vec::with_capacity(max_paths);
  let mut stack: Vec<(&[RetainingEdge], usize)> = vec![(roots, 0)];
  let mut trail: Vec<&RetainingEdge> = Vec::new();

  while let Some((slice, idx)) = stack.last_mut() {
    if *idx >= slice.len() {
      stack.pop();
      trail.pop();
      continue;
    }
    let edge = &slice[*idx];
    *idx += 1;

    if edge.children.is_empty() {
      let mut line = String::new();
      let _ = write!(
        line,
        "{} @{} --[{}]--> ",
        sanitize_inline(&edge.node_name, 40),
        edge.node_id,
        sanitize_inline(&edge.edge_name, 32)
      );
      for prev in trail.iter().rev() {
        let _ = write!(
          line,
          "{} @{} --[{}]--> ",
          sanitize_inline(&prev.node_name, 40),
          prev.node_id,
          sanitize_inline(&prev.edge_name, 32)
        );
      }
      line.push_str(target_label);
      out.push(line);
      if out.len() >= max_paths {
        break;
      }
    } else {
      trail.push(edge);
      stack.push((&edge.children, 0));
    }
  }

  out
}

fn signed_diff(after: u64, before: u64) -> i64 {
  if after >= before {
    i64::try_from(after - before).unwrap_or(i64::MAX)
  } else {
    i64::try_from(before - after).map_or(i64::MIN, |mag| -mag)
  }
}

fn signed_diff_usize(after: usize, before: usize) -> i64 {
  if after >= before {
    i64::try_from(after - before).unwrap_or(i64::MAX)
  } else {
    i64::try_from(before - after).map_or(i64::MIN, |mag| -mag)
  }
}

fn format_bytes(bytes: u64) -> String {
  const KIB: u64 = 1024;
  const MIB: u64 = 1024 * 1024;
  const GIB: u64 = 1024 * 1024 * 1024;
  if bytes >= GIB {
    format!("{}.{} GiB", bytes / GIB, (bytes % GIB) * 10 / GIB)
  } else if bytes >= MIB {
    format!("{}.{} MiB", bytes / MIB, (bytes % MIB) * 10 / MIB)
  } else if bytes >= KIB {
    format!("{}.{} KiB", bytes / KIB, (bytes % KIB) * 10 / KIB)
  } else {
    format!("{bytes} B")
  }
}

fn format_signed_bytes(delta: i64) -> String {
  let sign = match delta.cmp(&0) {
    std::cmp::Ordering::Greater => "+",
    std::cmp::Ordering::Less => "-",
    std::cmp::Ordering::Equal => "",
  };
  format!("{sign}{}", format_bytes(delta.unsigned_abs()))
}

fn format_signed_count(delta: i64) -> String {
  if delta > 0 {
    format!("+{delta}")
  } else {
    delta.to_string()
  }
}

fn sanitize_inline(text: &str, max_chars: usize) -> String {
  let mut out = String::new();
  for (count, ch) in text.chars().enumerate() {
    if count >= max_chars {
      out.push('…');
      break;
    }
    match ch {
      '\n' | '\r' | '\t' => out.push(' '),
      _ => out.push(ch),
    }
  }
  out
}

fn sanitize_table_cell(text: &str, max_chars: usize) -> String {
  let mut out = String::new();
  for (count, ch) in text.chars().enumerate() {
    if count >= max_chars {
      out.push('…');
      break;
    }
    match ch {
      '\n' | '\r' | '\t' => out.push(' '),
      '|' => out.push_str("\\|"),
      '`' => out.push('\''),
      _ => out.push(ch),
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use std::io::Read;
  use std::path::PathBuf;

  use super::{LeakOptions, format_bytes, format_signed_bytes};
  use crate::{Analysis, Snapshot};

  fn load_fixture(name: &str) -> crate::Result<Analysis> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let plain = dir.join(format!("{name}.heapsnapshot"));
    let text = if plain.exists() {
      std::fs::read_to_string(&plain).map_err(|e| crate::HeapError::Format(e.to_string()))?
    } else {
      let gz = dir.join(format!("{name}.heapsnapshot.gz"));
      let bytes = std::fs::read(&gz).map_err(|e| crate::HeapError::Format(e.to_string()))?;
      let mut text = String::new();
      flate2::read::GzDecoder::new(&bytes[..])
        .read_to_string(&mut text)
        .map_err(|e| crate::HeapError::Format(e.to_string()))?;
      text
    };
    Ok(Analysis::new(Snapshot::parse(&text)?))
  }

  #[test]
  fn format_helpers_handle_boundaries() {
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(1024), "1.0 KiB");
    assert_eq!(format_bytes(1536), "1.5 KiB");
    assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
    assert_eq!(format_signed_bytes(0), "0 B");
    assert_eq!(format_signed_bytes(2048), "+2.0 KiB");
    assert_eq!(format_signed_bytes(-2048), "-2.0 KiB");
  }

  #[test]
  fn detect_leaks_finds_growing_classes_and_renders_markdown() -> crate::Result<()> {
    let base = load_fixture("leaky")?;
    let grown = load_fixture("leaky-grown")?;

    let opts = LeakOptions {
      top_classes: 5,
      min_delta_bytes: 1,
      max_retaining_paths: 2,
      max_path_depth: 12,
    };
    let report = grown.detect_leaks(&base, &opts);

    assert!(report.total_delta_bytes > 0);
    assert_ne!(report.growing_classes.len(), 0);
    assert!(report.growing_classes.len() <= 5);
    assert!(
      report
        .growing_classes
        .windows(2)
        .all(|pair| pair[0].size_delta >= pair[1].size_delta)
    );
    assert!(
      report
        .growing_classes
        .iter()
        .any(|class| class.sample_node_id.is_some() && !class.dominator_chain.is_empty())
    );

    let md = report.to_markdown();
    assert!(md.contains("# Heap Leak Report"));
    assert!(md.contains("## Growing Classes"));
    assert!(md.contains("| Class | Count Δ | Size Δ | Added | Sample ID |"));

    // Wire-format round-trip check.
    let json = serde_json::to_string(&report)?;
    let decoded: super::LeakReport = serde_json::from_str(&json)?;
    assert_eq!(decoded, report);
    Ok(())
  }

  #[test]
  fn summary_report_covers_stats_classes_detached_dom_and_markdown() -> crate::Result<()> {
    let analysis = load_fixture("handmade")?;
    let report = analysis.summary_report(5);

    assert_eq!(report.statistics, analysis.statistics());
    assert!(report.top_classes.len() <= 5);
    assert!(
      report
        .top_classes
        .windows(2)
        .all(|pair| pair[0].retained_size >= pair[1].retained_size)
    );
    assert_eq!(report.detached_dom.count, 2);
    assert!(report.detached_dom.retained_bytes > 0);
    assert_eq!(report.detached_dom.top_nodes.len(), 2);
    assert!(report.context_summary.context_count > 0);
    assert_ne!(report.top_duplicate_strings.len(), 0);

    let md = report.to_markdown();
    assert!(md.contains("# Heap Summary Report"));
    assert!(md.contains("## Top Classes"));
    assert!(md.contains("## Detached DOM"));
    assert!(md.contains("## Top Duplicate Strings"));

    let json = serde_json::to_string(&report)?;
    let decoded: super::HeapSummaryReport = serde_json::from_str(&json)?;
    assert_eq!(decoded, report);
    Ok(())
  }
}
