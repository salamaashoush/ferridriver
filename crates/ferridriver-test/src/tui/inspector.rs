//! Draws the selected test: its steps, error, output and attachments.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap};

use super::model::{EntryStatus, InspectorTab, TestEntry};
use super::state::TuiState;
use super::theme::{
  CLR_ACCENT, CLR_BORDER, CLR_BORDER_ACTIVE, CLR_CHIP_BG, CLR_CYAN, CLR_DIM, CLR_FAIL, CLR_FLAKY, CLR_PASS, CLR_RUN,
  ICON_PASS, format_duration_short, format_ms_tabular, status_badge_parts, status_icon, truncate_str,
};

impl TuiState {
  pub(super) fn draw_inspector_pane(&mut self, frame: &mut Frame<'_>, area: Rect, focused: bool) {
    let border_color = if focused { CLR_BORDER_ACTIVE } else { CLR_BORDER };
    let block = Block::default()
      .borders(Borders::ALL)
      .border_type(BorderType::Rounded)
      .title(" Inspector ")
      .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
      return;
    }

    let Some(entry_idx) = self.selected_entry_idx().filter(|&idx| idx < self.entries.len()) else {
      frame.render_widget(
        Paragraph::new(Line::styled(
          " Select a test to inspect steps, errors, output, and attachments.",
          Style::default().fg(CLR_DIM),
        ))
        .wrap(Wrap { trim: false }),
        inner,
      );
      self.inspector_max_scroll = 0;
      return;
    };

    let active_tab = self.effective_inspector_tab();
    let spinner = self.spinner_glyph();

    if inner.height < 5 {
      let header = build_inspector_title_line(&self.entries[entry_idx], inner.width as usize, spinner);
      frame.render_widget(Paragraph::new(header), inner);
      self.inspector_max_scroll = 0;
      return;
    }

    let [meta_area, tab_area, sep_area, content_area] = Layout::vertical([
      Constraint::Length(2),
      Constraint::Length(1),
      Constraint::Length(1),
      Constraint::Min(1),
    ])
    .areas(inner);

    let (title_line, meta_line, tab_line, content_lines) = {
      let entry = &self.entries[entry_idx];
      let title_line = build_inspector_title_line(entry, meta_area.width as usize, spinner);
      let meta_line = build_inspector_meta_line(entry, meta_area.width as usize);
      let tab_line = build_inspector_tabs(entry, active_tab, tab_area.width as usize);
      let content_width = (content_area.width as usize).saturating_sub(1).max(1);
      let content_lines = match active_tab {
        InspectorTab::Steps => build_steps_lines(entry, spinner, content_width),
        InspectorTab::ErrorDiff => build_error_diff_lines(entry),
        InspectorTab::Output => build_output_lines(entry),
        InspectorTab::Attachments => build_attachments_lines(entry),
      };
      (title_line, meta_line, tab_line, content_lines)
    };

    frame.render_widget(Paragraph::new(vec![title_line, meta_line]), meta_area);
    frame.render_widget(Paragraph::new(tab_line), tab_area);

    frame.render_widget(
      Paragraph::new(Line::styled(
        "\u{2500}".repeat(sep_area.width as usize),
        Style::default().fg(CLR_DIM),
      )),
      sep_area,
    );

    let viewport_h = content_area.height as usize;
    self.last_inspector_height = viewport_h;
    let total_lines = content_lines.len();
    self.inspector_max_scroll = total_lines.saturating_sub(viewport_h);
    if self.inspector_scroll > self.inspector_max_scroll {
      self.inspector_scroll = self.inspector_max_scroll;
    }

    let scroll_y = u16::try_from(self.inspector_scroll).unwrap_or(u16::MAX);
    let paragraph = Paragraph::new(content_lines)
      .wrap(Wrap { trim: false })
      .scroll((scroll_y, 0));
    frame.render_widget(paragraph, content_area);

    if total_lines > viewport_h {
      let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight);
      let mut sb_state = ScrollbarState::new(self.inspector_max_scroll).position(self.inspector_scroll);
      frame.render_stateful_widget(scrollbar, content_area, &mut sb_state);
    }
  }
}

fn build_inspector_title_line(entry: &TestEntry, width: usize, spinner: &'static str) -> Line<'static> {
  let (label, fg, bg) = status_badge_parts(entry.status);
  let badge_text = if entry.status == EntryStatus::Running {
    format!(" {spinner} RUN ")
  } else {
    label.to_string()
  };
  let dur_text = entry.duration.map_or_default(format_duration_short);

  let badge_len = badge_text.chars().count();
  let dur_len = if dur_text.is_empty() {
    0
  } else {
    dur_text.chars().count() + 1
  };
  let max_title = width.saturating_sub(badge_len + dur_len + 3).max(4);
  let title = truncate_str(&entry.name, max_title);
  let title_len = title.chars().count();

  let mut spans = vec![
    Span::raw(" "),
    Span::styled(badge_text, Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD)),
    Span::raw(" "),
    Span::styled(title, Style::default().add_modifier(Modifier::BOLD)),
  ];

  if !dur_text.is_empty() {
    let pad = width.saturating_sub(2 + badge_len + title_len + dur_len);
    if pad > 0 {
      spans.push(Span::raw(" ".repeat(pad)));
    }
    spans.push(Span::styled(format!(" {dur_text}"), Style::default().fg(CLR_DIM)));
  }

  Line::from(spans)
}

fn build_inspector_meta_line(entry: &TestEntry, width: usize) -> Line<'static> {
  let mut spans = vec![Span::raw(" ")];
  let location = match (entry.file.is_empty(), entry.line) {
    (true, _) => String::new(),
    (false, Some(line)) => format!("{}:{line}", entry.file),
    (false, None) => entry.file.clone(),
  };

  if !location.is_empty() {
    let max_loc = width.saturating_sub(24).max(12);
    spans.push(Span::styled(
      truncate_str(&location, max_loc),
      Style::default().fg(CLR_CYAN),
    ));
  }

  if let Some(ref project) = entry.project {
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
      format!("[{project}]"),
      Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
    ));
  }

  if entry.attempt > 1 {
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
      format!("attempt #{}", entry.attempt),
      Style::default().fg(CLR_FLAKY).add_modifier(Modifier::BOLD),
    ));
  }

  for tag in entry.tags.iter().take(3) {
    spans.push(Span::raw(" "));
    spans.push(Span::styled(format!("@{tag}"), Style::default().fg(CLR_DIM)));
  }

  Line::from(spans)
}

fn build_inspector_tabs(entry: &TestEntry, active: InspectorTab, width: usize) -> Line<'static> {
  let err_mark = if entry.error.is_some() || entry.diff.is_some() {
    " !"
  } else {
    ""
  };
  let out_mark = if !entry.stdout.is_empty() || !entry.stderr.is_empty() {
    " *"
  } else {
    ""
  };

  let tabs = [
    (InspectorTab::Steps, format!("[1] Steps ({})", entry.steps.len())),
    (InspectorTab::ErrorDiff, format!("[2] Error & Diff{err_mark}")),
    (InspectorTab::Output, format!("[3] Output{out_mark}")),
    (
      InspectorTab::Attachments,
      format!("[4] Attachments ({})", entry.attachments.len()),
    ),
  ];

  let mut spans = vec![Span::raw(" ")];
  let mut used = 1usize;

  for (tab, label) in tabs {
    let compact = if width < 56 {
      match tab {
        InspectorTab::Steps => format!("[1]Steps({})", entry.steps.len()),
        InspectorTab::ErrorDiff => format!("[2]Err{err_mark}"),
        InspectorTab::Output => format!("[3]Out{out_mark}"),
        InspectorTab::Attachments => format!("[4]Att({})", entry.attachments.len()),
      }
    } else {
      label
    };
    let len = compact.chars().count();
    if used + len > width && tab != InspectorTab::Steps {
      break;
    }
    let style = if tab == active {
      Style::default()
        .fg(Color::White)
        .bg(CLR_CHIP_BG)
        .add_modifier(Modifier::BOLD)
    } else if tab == InspectorTab::ErrorDiff && !err_mark.is_empty() {
      Style::default().fg(CLR_FAIL)
    } else {
      Style::default().fg(CLR_DIM)
    };
    spans.push(Span::styled(compact, style));
    spans.push(Span::raw("  "));
    used += len + 2;
  }

  Line::from(spans)
}

fn build_steps_lines(entry: &TestEntry, spinner: &'static str, width: usize) -> Vec<Line<'static>> {
  if entry.steps.is_empty() {
    return vec![Line::styled(
      " No steps recorded for this test.",
      Style::default().fg(CLR_DIM),
    )];
  }

  let max_ms = entry
    .steps
    .iter()
    .filter_map(|s| s.duration_ms)
    .max()
    .unwrap_or(1)
    .max(1);
  let bar_w: usize = if width >= 54 { 10 } else { 6 };

  let mut lines = Vec::new();
  for step in &entry.steps {
    let (icon, icon_color) = status_icon(step.status, spinner);
    let indent = "  ".repeat(step.depth.min(6));
    let title_style = match step.status {
      EntryStatus::Failed => Style::default().fg(CLR_FAIL).add_modifier(Modifier::BOLD),
      EntryStatus::Running => Style::default().fg(CLR_RUN),
      EntryStatus::Skipped | EntryStatus::Pending => Style::default().fg(CLR_DIM),
      EntryStatus::Passed | EntryStatus::Flaky => Style::default(),
    };

    let dur_ms = step.duration_ms;
    let dur_label = dur_ms.map_or_else(|| "   ...".to_string(), format_ms_tabular);
    let right_width = bar_w + 3 + dur_label.chars().count();
    let prefix_width = 1 + indent.chars().count() + 2;
    let avail_title = width.saturating_sub(prefix_width + right_width + 1).max(6);

    let combined_title = match &step.subtitle {
      Some(sub) if !sub.is_empty() => format!("{} \u{00b7} {sub}", step.title),
      _ => step.title.clone(),
    };
    let display = truncate_str(&combined_title, avail_title);
    let used = prefix_width + display.chars().count();
    let pad = width.saturating_sub(used + right_width);

    let mut spans = vec![
      Span::raw(format!(" {indent}")),
      Span::styled(format!("{icon} "), Style::default().fg(icon_color)),
    ];

    if let Some(sub) = &step.subtitle
      && !sub.is_empty()
      && display.contains(" \u{00b7} ")
      && let Some((head, tail)) = display.split_once(" \u{00b7} ")
    {
      spans.push(Span::styled(head.to_string(), title_style));
      spans.push(Span::styled(format!(" \u{00b7} {tail}"), Style::default().fg(CLR_DIM)));
    } else {
      spans.push(Span::styled(display, title_style));
    }

    if pad > 0 {
      spans.push(Span::raw(" ".repeat(pad)));
    }

    // Proportional mini horizontal duration bar.
    let (filled, bar_color) = match dur_ms {
      Some(ms) => {
        let ratio = (u128::from(ms) * (bar_w as u128)) / u128::from(max_ms);
        let cells = usize::try_from(ratio).unwrap_or(bar_w);
        let filled = if ms > 0 { cells.max(1) } else { 0 }.min(bar_w);
        let color = match step.status {
          EntryStatus::Failed => CLR_FAIL,
          EntryStatus::Running => CLR_RUN,
          _ => CLR_ACCENT,
        };
        (filled, color)
      },
      None => (0, CLR_RUN),
    };

    spans.push(Span::raw(" "));
    spans.push(Span::styled("\u{2588}".repeat(filled), Style::default().fg(bar_color)));
    spans.push(Span::styled(
      "\u{2591}".repeat(bar_w.saturating_sub(filled)),
      Style::default().fg(CLR_DIM),
    ));
    spans.push(Span::styled(format!(" {dur_label}"), Style::default().fg(CLR_DIM)));
    lines.push(Line::from(spans));

    if let Some(ref err) = step.error {
      for err_line in err.lines() {
        lines.push(Line::from(vec![
          Span::raw(format!(" {indent}  ")),
          Span::styled(err_line.to_string(), Style::default().fg(CLR_FAIL)),
        ]));
      }
    }
  }

  lines
}

fn build_error_diff_lines(entry: &TestEntry) -> Vec<Line<'static>> {
  if entry.error.is_none() && entry.diff.is_none() && entry.stack.is_none() {
    let msg = if entry.status == EntryStatus::Passed {
      Line::from(vec![
        Span::raw(" "),
        Span::styled(format!("{ICON_PASS} "), Style::default().fg(CLR_PASS)),
        Span::styled("No errors for this test.", Style::default().fg(CLR_DIM)),
      ])
    } else {
      Line::styled(" No error details recorded.", Style::default().fg(CLR_DIM))
    };
    return vec![msg];
  }

  let mut lines = Vec::new();

  if let Some(ref err) = entry.error {
    lines.push(Line::from(vec![Span::styled(
      " Error",
      Style::default().fg(CLR_FAIL).add_modifier(Modifier::BOLD),
    )]));
    for l in err.lines() {
      lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(l.to_string(), Style::default().fg(CLR_FAIL)),
      ]));
    }
    lines.push(Line::raw(""));
  }

  if let Some(ref diff) = entry.diff {
    lines.push(Line::from(vec![Span::styled(
      " Diff",
      Style::default().fg(CLR_CYAN).add_modifier(Modifier::BOLD),
    )]));
    for l in diff.lines() {
      let style = if l.starts_with("@@") {
        Style::default().fg(CLR_CYAN).add_modifier(Modifier::BOLD)
      } else if l.starts_with("+++") || l.starts_with("---") {
        Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD)
      } else if l.starts_with('+') {
        Style::default().fg(CLR_PASS)
      } else if l.starts_with('-') {
        Style::default().fg(CLR_FAIL)
      } else {
        Style::default().fg(CLR_DIM)
      };
      lines.push(Line::from(vec![Span::raw("  "), Span::styled(l.to_string(), style)]));
    }
    lines.push(Line::raw(""));
  }

  if let Some(ref stack) = entry.stack {
    lines.push(Line::from(vec![Span::styled(
      " Stack Trace",
      Style::default().fg(CLR_FLAKY).add_modifier(Modifier::BOLD),
    )]));
    for l in stack.lines() {
      lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(l.to_string(), Style::default().fg(CLR_DIM)),
      ]));
    }
  }

  lines
}

fn build_output_lines(entry: &TestEntry) -> Vec<Line<'static>> {
  if entry.stdout.is_empty() && entry.stderr.is_empty() {
    return vec![Line::styled(
      " No stdout or stderr captured for this test.",
      Style::default().fg(CLR_DIM),
    )];
  }

  let mut lines = Vec::new();
  if !entry.stdout.is_empty() {
    lines.push(Line::styled(
      " stdout",
      Style::default().fg(CLR_CYAN).add_modifier(Modifier::BOLD),
    ));
    for l in entry.stdout.lines() {
      lines.push(Line::from(vec![Span::raw("  "), Span::raw(l.to_string())]));
    }
    lines.push(Line::raw(""));
  }

  if !entry.stderr.is_empty() {
    lines.push(Line::styled(
      " stderr",
      Style::default().fg(CLR_FAIL).add_modifier(Modifier::BOLD),
    ));
    for l in entry.stderr.lines() {
      lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(l.to_string(), Style::default().fg(CLR_FLAKY)),
      ]));
    }
  }

  lines
}

fn build_attachments_lines(entry: &TestEntry) -> Vec<Line<'static>> {
  if entry.attachments.is_empty() {
    return vec![Line::styled(
      " No attachments recorded for this test.",
      Style::default().fg(CLR_DIM),
    )];
  }

  let mut lines = Vec::new();
  for (idx, att) in entry.attachments.iter().enumerate() {
    lines.push(Line::from(vec![
      Span::styled(format!(" {}. ", idx + 1), Style::default().fg(CLR_ACCENT)),
      Span::styled(att.name.clone(), Style::default().add_modifier(Modifier::BOLD)),
      Span::styled(format!("  [{}]", att.content_type), Style::default().fg(CLR_DIM)),
    ]));

    if let Some(ref path) = att.path {
      lines.push(Line::from(vec![
        Span::raw("    "),
        Span::styled(path.clone(), Style::default().fg(CLR_CYAN)),
      ]));
      let is_trace = att.name.to_lowercase().contains("trace")
        || att.content_type == "application/zip"
        || std::path::Path::new(path)
          .extension()
          .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
      if is_trace {
        lines.push(Line::from(vec![
          Span::raw("    "),
          Span::styled("View: ", Style::default().fg(CLR_DIM)),
          Span::styled(
            format!("ferridriver trace view {path}"),
            Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
          ),
        ]));
      }
    } else {
      lines.push(Line::from(vec![
        Span::raw("    "),
        Span::styled("(inline attachment bytes)", Style::default().fg(CLR_DIM)),
      ]));
    }
    lines.push(Line::raw(""));
  }

  lines
}
