//! Usage reporter: tracks step definition usage statistics.

use std::io::Write as _;
use std::time::Duration;

use rustc_hash::FxHashMap;

use crate::reporter::{Reporter, ReporterEvent};

pub struct UsageReporter {
  /// Map from step expression -> (`call_count`, `total_duration`).
  stats: FxHashMap<String, (usize, Duration)>,
}

impl UsageReporter {
  #[must_use]
  pub fn new() -> Self {
    Self {
      stats: FxHashMap::default(),
    }
  }

  /// The tally so far, sorted by expression. Read-only view for callers
  /// that want the numbers without the printed table.
  #[must_use]
  pub fn stats_snapshot(&self) -> Vec<(String, (usize, Duration))> {
    let mut entries: Vec<(String, (usize, Duration))> = self.stats.iter().map(|(k, v)| (k.clone(), *v)).collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
  }

  fn format_duration(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1000 {
      format!("{ms}ms")
    } else {
      format!("{:.1}s", d.as_secs_f64())
    }
  }
}

impl Default for UsageReporter {
  fn default() -> Self {
    Self::new()
  }
}

#[async_trait::async_trait]
impl Reporter for UsageReporter {
  async fn on_event(&mut self, event: &ReporterEvent) {
    if let ReporterEvent::StepFinished(ev) = event {
      if !ev.category.is_visible() {
        return;
      }

      let key = ev
        .metadata
        .as_ref()
        .and_then(|m| {
          m.get("bdd_expression")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| m.get("bdd_text").and_then(serde_json::Value::as_str))
        })
        .unwrap_or(ev.title.as_str());

      if let Some(entry) = self.stats.get_mut(key) {
        entry.0 += 1;
        entry.1 += ev.duration;
      } else {
        self.stats.insert(key.to_owned(), (1, ev.duration));
      }
    }
  }

  async fn finalize(&mut self) -> ferridriver::error::Result<()> {
    if self.stats.is_empty() {
      return Ok(());
    }

    let mut entries: Vec<_> = self.stats.drain().collect();
    entries.sort_by_key(|a| std::cmp::Reverse(a.1.1));

    let mut out = std::io::stdout().lock();
    writeln!(out)?;
    writeln!(out, "  Step Usage Statistics:")?;
    writeln!(
      out,
      "    {:<50} {:>5}   {:>8}   {:>8}",
      "Expression", "Count", "Total", "Avg"
    )?;

    for (expression, (count, total)) in &entries {
      let avg = total
        .checked_div(u32::try_from(*count).unwrap_or(u32::MAX))
        .unwrap_or(Duration::ZERO);
      writeln!(
        out,
        "    {:<50} {:>5}   {:>8}   {:>8}",
        expression,
        count,
        Self::format_duration(*total),
        Self::format_duration(avg),
      )?;
    }
    writeln!(out)?;
    out.flush()?;

    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::time::Duration;

  use super::*;
  use crate::model::{StepCategory, TestId};

  #[tokio::test]
  async fn calls_are_counted_per_step_expression() {
    let mut reporter = UsageReporter::new();
    for _ in 0..3 {
      reporter
        .on_event(&ReporterEvent::StepFinished(Arc::new(
          crate::reporter::StepFinishedEvent {
            project: String::new(),
            test_id: TestId::default(),
            step_id: "s".into(),
            title: "Given a user named Bob".into(),
            category: StepCategory::TestStep,
            duration: Duration::from_millis(10),
            error: None,
            metadata: Some(serde_json::json!({ "bdd_text": "a user named {word}" })),
            annotations: Vec::new(),
          },
        )))
        .await;
    }
    let stats = reporter.stats_snapshot();
    assert_eq!(stats.len(), 1, "the expression groups the calls, not the rendered text");
    let (expression, (count, total)) = stats.into_iter().next().expect("one entry");
    assert_eq!(expression, "a user named {word}");
    assert_eq!(count, 3);
    assert_eq!(total, Duration::from_millis(30));
  }

  #[tokio::test]
  async fn a_step_without_bdd_metadata_falls_back_to_its_title() {
    let mut reporter = UsageReporter::new();
    reporter
      .on_event(&ReporterEvent::StepFinished(Arc::new(
        crate::reporter::StepFinishedEvent {
          project: String::new(),
          test_id: TestId::default(),
          step_id: "s".into(),
          title: "plain step".into(),
          category: StepCategory::TestStep,
          duration: Duration::from_millis(5),
          error: None,
          metadata: None,
          annotations: Vec::new(),
        },
      )))
      .await;
    assert_eq!(reporter.stats_snapshot()[0].0, "plain step");
  }

  #[tokio::test]
  async fn prefers_bdd_expression_over_rendered_bdd_text_and_falls_back_when_absent() {
    let mut reporter = UsageReporter::new();
    for (rendered, ms) in [("a user named Alice", 12_u64), ("a user named Bob", 18_u64)] {
      reporter
        .on_event(&ReporterEvent::StepFinished(Arc::new(
          crate::reporter::StepFinishedEvent {
            project: String::new(),
            test_id: TestId::default(),
            step_id: "s".into(),
            title: format!("Given {rendered}"),
            category: StepCategory::TestStep,
            duration: Duration::from_millis(ms),
            error: None,
            metadata: Some(serde_json::json!({
              "bdd_expression": "a user named {word}",
              "bdd_text": rendered,
            })),
            annotations: Vec::new(),
          },
        )))
        .await;
    }

    // Absent `bdd_expression` falls back to `bdd_text`.
    reporter
      .on_event(&ReporterEvent::StepFinished(Arc::new(
        crate::reporter::StepFinishedEvent {
          project: String::new(),
          test_id: TestId::default(),
          step_id: "s2".into(),
          title: "When they click login".into(),
          category: StepCategory::TestStep,
          duration: Duration::from_millis(7),
          error: None,
          metadata: Some(serde_json::json!({ "bdd_text": "they click login" })),
          annotations: Vec::new(),
        },
      )))
      .await;

    let stats = reporter.stats_snapshot();
    assert_eq!(stats.len(), 2);
    assert_eq!(
      stats[0],
      ("a user named {word}".to_string(), (2, Duration::from_millis(30)))
    );
    assert_eq!(
      stats[1],
      ("they click login".to_string(), (1, Duration::from_millis(7)))
    );
  }
}
