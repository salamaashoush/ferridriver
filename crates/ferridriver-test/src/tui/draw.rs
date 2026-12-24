//! Draws the header, the list of tests, the footer and the help.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
  Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};

use super::model::{ActivePane, EntryStatus, StatusCounts, StatusFilter, TestEntry, WatchStatus, pass_rate_percent};
use super::state::TuiState;
use super::theme::{
  CLR_ACCENT, CLR_BADGE_FG, CLR_BORDER, CLR_BORDER_ACTIVE, CLR_BRAND_BG, CLR_BRAND_FG, CLR_CHIP_BG, CLR_CYAN, CLR_DIM,
  CLR_FAIL, CLR_FLAKY, CLR_PASS, CLR_RUN, CLR_SELECT_BG, ICON_FAIL, ICON_FLAKY, ICON_PASS, ICON_SELECT, ICON_SKIP,
  format_duration_short, status_icon, truncate_str,
};

pub(super) const WIDE_BREAKPOINT: u16 = 100;
impl TuiState {
  // ── Drawing ──────────────────────────────────────────────────────────

  /// Render the entire workbench into `frame`.
  pub fn draw(&mut self, frame: &mut Frame<'_>) {
    let area = frame.area();
    self.last_width = area.width;

    if area.width < 10 || area.height < 6 {
      let msg = Paragraph::new("Terminal too small for ferridriver Watch TUI");
      frame.render_widget(msg, area);
      return;
    }

    let [header_area, body_area, footer_area] =
      Layout::vertical([Constraint::Length(2), Constraint::Min(3), Constraint::Length(2)]).areas(area);

    self.draw_header(frame, header_area);
    self.draw_body(frame, body_area);
    self.draw_footer(frame, footer_area);

    if self.show_help {
      draw_help_modal(frame, area);
    }
  }

  fn draw_header(&self, frame: &mut Frame<'_>, area: Rect) {
    let [top_row, bar_row] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    let width = area.width as usize;
    let counts = self.counts();

    let header_line = build_header_line(
      &self.status,
      counts,
      self.num_workers,
      self.active_filter.as_deref(),
      self.spinner_glyph(),
      width,
    );
    frame.render_widget(Paragraph::new(header_line), top_row);

    let progress_line = build_progress_line(&self.status, counts, width);
    frame.render_widget(Paragraph::new(progress_line), bar_row);
  }

  fn draw_body(&mut self, frame: &mut Frame<'_>, area: Rect) {
    let is_wide = area.width >= WIDE_BREAKPOINT;

    if is_wide && self.show_inspector {
      let [left_area, right_area] =
        Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(area);
      self.draw_tests_pane(frame, left_area, self.active_pane == ActivePane::Tests);
      self.draw_inspector_pane(frame, right_area, self.active_pane == ActivePane::Inspector);
    } else if !is_wide && self.show_inspector && self.active_pane == ActivePane::Inspector {
      self.draw_inspector_pane(frame, area, true);
    } else {
      self.draw_tests_pane(frame, area, true);
    }
  }

  fn draw_tests_pane(&mut self, frame: &mut Frame<'_>, area: Rect, focused: bool) {
    self.ensure_cache();
    let visible_len = self.visible_cache.get_mut().len();
    let border_color = if focused { CLR_BORDER_ACTIVE } else { CLR_BORDER };
    let title = format!(
      " Tests ({}/{}) \u{00b7} Sort: {} ",
      visible_len,
      self.entries.len(),
      self.sort_order.label()
    );
    let block = Block::default()
      .borders(Borders::ALL)
      .border_type(BorderType::Rounded)
      .title(title)
      .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
      return;
    }

    let (chips_area, sep_area, list_area) = if inner.height >= 4 {
      let [chips, sep, list] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
      (chips, Some(sep), list)
    } else if inner.height >= 2 {
      let [chips, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
      (chips, None, list)
    } else {
      (inner, None, Rect::default())
    };

    let chips_line = build_filter_chips(self.status_filter, self.counts(), inner.width as usize);
    frame.render_widget(Paragraph::new(chips_line), chips_area);

    if let Some(sep) = sep_area {
      frame.render_widget(
        Paragraph::new(Line::styled(
          "\u{2500}".repeat(sep.width as usize),
          Style::default().fg(CLR_DIM),
        )),
        sep,
      );
    }

    if list_area.height == 0 {
      return;
    }

    self.last_list_height = list_area.height as usize;
    self.sync_selection();
    self.ensure_cache();

    let spinner = self.spinner_glyph();
    let visible = self.visible_cache.get_mut().as_slice();
    if visible.is_empty() {
      let empty_msg = if self.entries.is_empty() {
        " Watching for changes... Press 'a' to run all tests."
      } else {
        " No tests match current filter. Press 'v' or 'c' to reset."
      };
      frame.render_widget(
        Paragraph::new(Line::styled(empty_msg, Style::default().fg(CLR_DIM))).wrap(Wrap { trim: false }),
        list_area,
      );
      return;
    }

    let needs_scrollbar = visible.len() > list_area.height as usize;
    let row_width = if needs_scrollbar {
      (list_area.width as usize).saturating_sub(1)
    } else {
      list_area.width as usize
    };

    let lines: Vec<Line<'static>> = visible
      .iter()
      .enumerate()
      .skip(self.list_scroll)
      .take(list_area.height as usize)
      .map(|(row_pos, &entry_idx)| {
        render_test_row(
          &self.entries[entry_idx],
          row_pos == self.selected_index,
          spinner,
          row_width,
        )
      })
      .collect();

    frame.render_widget(Paragraph::new(lines), list_area);

    if needs_scrollbar {
      let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight);
      let max_scroll = visible.len().saturating_sub(list_area.height as usize);
      let mut sb_state = ScrollbarState::new(max_scroll).position(self.list_scroll);
      frame.render_stateful_widget(scrollbar, list_area, &mut sb_state);
    }
  }

  fn draw_footer(&self, frame: &mut Frame<'_>, area: Rect) {
    let [top_row, hints_row] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    let width = area.width as usize;

    let top_line = if let Some(ref input) = self.filter_input {
      Line::from(vec![
        Span::styled(
          " / Filter: ",
          Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::raw(input.clone()),
        Span::styled("\u{2588}", Style::default().fg(CLR_ACCENT)),
        Span::styled("  (Enter to run, Esc to cancel)", Style::default().fg(CLR_DIM)),
      ])
    } else {
      build_footer_status_line(self, width)
    };
    frame.render_widget(Paragraph::new(top_line), top_row);

    let hints_line = build_hints_line(
      self.is_running,
      self.active_filter.is_some() || self.status_filter != StatusFilter::All,
      self.last_width < WIDE_BREAKPOINT,
      width,
    );
    frame.render_widget(Paragraph::new(hints_line), hints_row);
  }
}

fn header_status_badge(status: &WatchStatus, counts: StatusCounts, spinner: &'static str) -> Span<'static> {
  match status {
    WatchStatus::Idle => Span::styled(
      " WATCH ",
      Style::default()
        .fg(CLR_BADGE_FG)
        .bg(CLR_CYAN)
        .add_modifier(Modifier::BOLD),
    ),
    WatchStatus::Running { .. } => Span::styled(
      format!(" {spinner} RUNNING "),
      Style::default()
        .fg(CLR_BADGE_FG)
        .bg(CLR_RUN)
        .add_modifier(Modifier::BOLD),
    ),
    WatchStatus::Done { failed, .. } => {
      if *failed > 0 || counts.failed > 0 {
        Span::styled(
          " FAIL ",
          Style::default()
            .fg(Color::White)
            .bg(CLR_FAIL)
            .add_modifier(Modifier::BOLD),
        )
      } else {
        Span::styled(
          " PASS ",
          Style::default()
            .fg(CLR_BADGE_FG)
            .bg(CLR_PASS)
            .add_modifier(Modifier::BOLD),
        )
      }
    },
  }
}

fn build_header_line(
  status: &WatchStatus,
  counts: StatusCounts,
  workers: u32,
  active_filter: Option<&str>,
  spinner: &'static str,
  width: usize,
) -> Line<'static> {
  let mut left: Vec<Span<'static>> = vec![Span::styled(
    " ferridriver ",
    Style::default()
      .fg(CLR_BRAND_FG)
      .bg(CLR_BRAND_BG)
      .add_modifier(Modifier::BOLD),
  )];

  if width >= 76 {
    left.push(Span::styled(
      " WATCH TUI ",
      Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
    ));
  } else {
    left.push(Span::raw(" "));
  }

  left.push(header_status_badge(status, counts, spinner));
  left.push(Span::raw(" "));

  // Live counts.
  left.push(Span::styled(
    format!("{ICON_PASS}{}", counts.passed),
    Style::default().fg(CLR_PASS).add_modifier(Modifier::BOLD),
  ));
  left.push(Span::raw(" "));
  left.push(Span::styled(
    format!("{ICON_FAIL}{}", counts.failed),
    Style::default().fg(if counts.failed > 0 { CLR_FAIL } else { CLR_DIM }),
  ));
  if width >= 66 {
    left.push(Span::raw(" "));
    left.push(Span::styled(
      format!("{ICON_FLAKY}{}", counts.flaky),
      Style::default().fg(if counts.flaky > 0 { CLR_FLAKY } else { CLR_DIM }),
    ));
    left.push(Span::raw(" "));
    left.push(Span::styled(
      format!("{ICON_SKIP}{}", counts.skipped),
      Style::default().fg(CLR_DIM),
    ));
  }
  left.push(Span::styled(
    format!(" ({})", counts.total),
    Style::default().fg(CLR_DIM),
  ));

  if width >= 56
    && let Some(rate) = pass_rate_percent(counts)
  {
    let (fg, bg) = if counts.failed == 0 && counts.flaky == 0 {
      (CLR_BADGE_FG, CLR_PASS)
    } else if counts.failed == 0 || rate >= 80 {
      (CLR_BADGE_FG, CLR_FLAKY)
    } else {
      (Color::White, CLR_FAIL)
    };
    left.push(Span::raw(" "));
    left.push(Span::styled(
      format!(" {rate}% "),
      Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
    ));
  }

  if workers > 0 && width >= 88 {
    left.push(Span::styled(format!("  {workers}w"), Style::default().fg(CLR_DIM)));
  }

  if let Some(pattern) = active_filter {
    left.push(Span::raw(" "));
    let pill_text = format!(" /{} ", truncate_str(pattern, 16));
    left.push(Span::styled(
      pill_text,
      Style::default()
        .fg(Color::White)
        .bg(CLR_CHIP_BG)
        .add_modifier(Modifier::BOLD),
    ));
  }

  let timer_text = match status {
    WatchStatus::Idle => "idle".to_string(),
    WatchStatus::Running { start, .. } => format!("{:.1}s", start.elapsed().as_secs_f64()),
    WatchStatus::Done { duration, .. } => format!("{:.2}s", duration.as_secs_f64()),
  };
  let timer_span = Span::styled(
    format!(" {timer_text} "),
    Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
  );

  let left_len: usize = left.iter().map(|s| s.content.chars().count()).sum();
  let right_len = timer_span.content.chars().count();
  let pad = width.saturating_sub(left_len + right_len);
  if pad > 0 {
    left.push(Span::raw(" ".repeat(pad)));
    left.push(timer_span);
  }
  Line::from(left)
}

fn build_progress_line(status: &WatchStatus, counts: StatusCounts, width: usize) -> Line<'static> {
  if matches!(status, WatchStatus::Idle) && counts.total == 0 {
    return Line::styled("\u{2500}".repeat(width), Style::default().fg(CLR_DIM));
  }

  let total = counts.total.max(1);
  let finished = (counts.passed + counts.failed + counts.flaky + counts.skipped).min(total);
  let pct = f64::from(u32::try_from(finished).unwrap_or(u32::MAX))
    / f64::from(u32::try_from(total).unwrap_or(u32::MAX))
    * 100.0;

  let suffix = format!(" {pct:3.0}% ({finished}/{total})");
  let suffix_len = suffix.chars().count();
  let bar_w = width.saturating_sub(suffix_len + 2).max(4);

  let (pass_w, fail_w, flaky_w, skip_w, rem_w) =
    allocate_progress_segments(bar_w, counts.passed, counts.failed, counts.flaky, counts.skipped, total);

  let mut spans = vec![Span::raw(" ")];
  if pass_w > 0 {
    spans.push(Span::styled("\u{2588}".repeat(pass_w), Style::default().fg(CLR_PASS)));
  }
  if fail_w > 0 {
    spans.push(Span::styled("\u{2588}".repeat(fail_w), Style::default().fg(CLR_FAIL)));
  }
  if flaky_w > 0 {
    spans.push(Span::styled("\u{2588}".repeat(flaky_w), Style::default().fg(CLR_FLAKY)));
  }
  if skip_w > 0 {
    spans.push(Span::styled("\u{2593}".repeat(skip_w), Style::default().fg(CLR_DIM)));
  }
  if rem_w > 0 {
    spans.push(Span::styled("\u{2591}".repeat(rem_w), Style::default().fg(CLR_DIM)));
  }
  spans.push(Span::styled(suffix, Style::default().fg(CLR_DIM)));
  Line::from(spans)
}

fn allocate_progress_segments(
  bar_w: usize,
  passed: usize,
  failed: usize,
  flaky: usize,
  skipped: usize,
  total: usize,
) -> (usize, usize, usize, usize, usize) {
  let denom = total.max(1);
  let mut pass_w = (passed * bar_w) / denom;
  let mut fail_w = (failed * bar_w) / denom;
  let mut flaky_w = (flaky * bar_w) / denom;
  let mut skip_w = (skipped * bar_w) / denom;

  if passed > 0 && pass_w == 0 {
    pass_w = 1;
  }
  if failed > 0 && fail_w == 0 {
    fail_w = 1;
  }
  if flaky > 0 && flaky_w == 0 {
    flaky_w = 1;
  }
  if skipped > 0 && skip_w == 0 {
    skip_w = 1;
  }

  let mut used = pass_w + fail_w + flaky_w + skip_w;
  while used > bar_w {
    if pass_w > 1 {
      pass_w -= 1;
    } else if fail_w > 1 {
      fail_w -= 1;
    } else if flaky_w > 1 {
      flaky_w -= 1;
    } else if skip_w > 0 {
      skip_w -= 1;
    } else if flaky_w > 0 {
      flaky_w -= 1;
    } else if fail_w > 0 {
      fail_w -= 1;
    } else {
      pass_w = pass_w.saturating_sub(1);
    }
    used = pass_w + fail_w + flaky_w + skip_w;
  }

  let finished = passed + failed + flaky + skipped;
  if finished >= denom && used < bar_w {
    let extra = bar_w - used;
    if passed > 0 {
      pass_w += extra;
    } else if failed > 0 {
      fail_w += extra;
    } else if flaky > 0 {
      flaky_w += extra;
    } else if skipped > 0 {
      skip_w += extra;
    }
    used = pass_w + fail_w + flaky_w + skip_w;
  }

  (pass_w, fail_w, flaky_w, skip_w, bar_w.saturating_sub(used))
}

fn build_filter_chips(active: StatusFilter, counts: StatusCounts, width: usize) -> Line<'static> {
  let chips = [
    (StatusFilter::All, counts.total, CLR_ACCENT),
    (StatusFilter::Failed, counts.failed, CLR_FAIL),
    (StatusFilter::Passed, counts.passed, CLR_PASS),
    (StatusFilter::Flaky, counts.flaky, CLR_FLAKY),
    (StatusFilter::Skipped, counts.skipped, CLR_DIM),
  ];

  let mut spans = vec![Span::raw(" ")];
  let mut used = 1usize;

  for (filter, count, color) in chips {
    let text = if width >= 48 {
      format!("[{} {}]", filter.label(), count)
    } else {
      format!("[{}]", filter.label())
    };
    let len = text.chars().count();
    if used + len + 1 > width && filter != StatusFilter::All {
      break;
    }
    let style = if active == filter {
      Style::default()
        .fg(Color::White)
        .bg(CLR_CHIP_BG)
        .add_modifier(Modifier::BOLD)
    } else {
      Style::default().fg(color)
    };
    spans.push(Span::styled(text, style));
    spans.push(Span::raw(" "));
    used += len + 1;
  }

  Line::from(spans)
}

fn render_test_row(entry: &TestEntry, selected: bool, spinner: &'static str, width: usize) -> Line<'static> {
  let (icon, icon_color) = status_icon(entry.status, spinner);
  let marker = if selected { ICON_SELECT } else { " " };

  let dur_text = match entry.duration {
    Some(d) => format_duration_short(d),
    None if entry.status == EntryStatus::Running => "...".to_string(),
    None => String::new(),
  };

  let pill_text = if width >= 48 {
    entry
      .project
      .as_ref()
      .map(|p| format!("[{}]", truncate_str(p, 10)))
      .or_else(|| entry.tags.first().map(|t| format!("@{}", truncate_str(t, 10))))
  } else {
    None
  };

  let prefix_len = 5usize; // "▸ ✓ " + leading space
  let dur_len = if dur_text.is_empty() {
    0
  } else {
    dur_text.chars().count() + 1
  };
  let pill_len = pill_text.as_ref().map_or(0, |p| p.chars().count() + 1);
  let max_name = width.saturating_sub(prefix_len + dur_len + pill_len + 1).max(4);
  let display_name = truncate_str(&entry.name, max_name);
  let name_len = display_name.chars().count();

  let row_bg = if selected { Some(CLR_SELECT_BG) } else { None };
  let with_bg = |mut style: Style| {
    if let Some(bg) = row_bg {
      style = style.bg(bg);
    }
    style
  };

  let name_style = match entry.status {
    EntryStatus::Failed => {
      with_bg(
        Style::default()
          .fg(CLR_FAIL)
          .add_modifier(if selected { Modifier::BOLD } else { Modifier::empty() }),
      )
    },
    EntryStatus::Skipped | EntryStatus::Pending => {
      with_bg(Style::default().fg(if selected { Color::White } else { CLR_DIM }))
    },
    EntryStatus::Running => with_bg(Style::default().fg(CLR_RUN).add_modifier(Modifier::BOLD)),
    EntryStatus::Flaky => with_bg(Style::default().fg(CLR_FLAKY)),
    EntryStatus::Passed => {
      let base = if selected {
        Style::default().fg(Color::White).add_modifier(Modifier::BOLD)
      } else {
        Style::default()
      };
      with_bg(base)
    },
  };

  let mut spans = vec![
    Span::styled(
      format!("{marker} "),
      with_bg(Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD)),
    ),
    Span::styled(format!("{icon} "), with_bg(Style::default().fg(icon_color))),
    Span::styled(display_name, name_style),
  ];

  if let Some(pill) = pill_text {
    spans.push(Span::styled(" ", with_bg(Style::default())));
    spans.push(Span::styled(
      pill,
      with_bg(Style::default().fg(if selected { CLR_ACCENT } else { CLR_CYAN })),
    ));
  }

  let used = prefix_len - 1 + name_len + pill_len;
  let right_len = dur_text.chars().count();
  let pad = width.saturating_sub(used + right_len + 1);
  if pad > 0 {
    spans.push(Span::styled(" ".repeat(pad), with_bg(Style::default())));
  }
  if !dur_text.is_empty() {
    spans.push(Span::styled(
      format!(" {dur_text}"),
      with_bg(Style::default().fg(if selected { Color::Gray } else { CLR_DIM })),
    ));
  }

  Line::from(spans)
}

fn build_footer_status_line(state: &TuiState, width: usize) -> Line<'static> {
  if let Some(entry) = state.selected_entry() {
    let loc = match (entry.file.is_empty(), entry.line) {
      (true, _) => entry.id.clone(),
      (false, Some(line)) => format!("{}:{line}", entry.file),
      (false, None) => entry.file.clone(),
    };
    let label = format!(" Selected: {}", truncate_str(&loc, width.saturating_sub(14)));
    Line::from(vec![Span::styled(label, Style::default().fg(CLR_DIM))])
  } else {
    Line::from(vec![Span::styled(
      " Watching for changes...",
      Style::default().fg(CLR_DIM),
    )])
  }
}

fn build_hints_line(is_running: bool, has_filter: bool, narrow: bool, width: usize) -> Line<'static> {
  let pairs: Vec<(&'static str, &'static str)> = if is_running {
    vec![
      ("\u{2191}\u{2193}/jk", "select"),
      ("J/K", "scroll"),
      ("1-4", "tabs"),
      ("w", "inspector"),
      ("?", "help"),
      ("q", "cancel"),
    ]
  } else {
    let mut items = vec![
      ("Enter", "run"),
      ("a", "all"),
      ("f", "failed"),
      ("r", "rerun"),
      ("/", "filter"),
      ("v", "status"),
      ("s", "sort"),
      ("n/N", "fail"),
    ];
    if has_filter {
      items.push(("c", "clear"));
    }
    if narrow {
      items.push(("Tab/w", "inspector"));
    } else {
      items.push(("Tab/1-4", "tabs"));
      items.push(("w", "pane"));
    }
    items.push(("?", "help"));
    items.push(("q", "quit"));
    items
  };

  let mut spans = vec![Span::raw(" ")];
  let mut used = 1usize;
  for (key, desc) in pairs {
    let seg_len = key.chars().count() + 1 + desc.chars().count() + 2;
    if used + seg_len > width {
      break;
    }
    spans.push(Span::styled(
      key,
      Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::styled(format!(" {desc}  "), Style::default().fg(CLR_DIM)));
    used += seg_len;
  }
  Line::from(spans)
}

fn draw_help_modal(frame: &mut Frame<'_>, area: Rect) {
  let modal_w = area.width.saturating_sub(4).clamp(10, 68).min(area.width);
  let modal_h = area.height.saturating_sub(2).clamp(6, 22).min(area.height);
  let x = area.x + (area.width.saturating_sub(modal_w)) / 2;
  let y = area.y + (area.height.saturating_sub(modal_h)) / 2;
  let rect = Rect::new(x, y, modal_w, modal_h);

  frame.render_widget(Clear, rect);

  let block = Block::default()
    .borders(Borders::ALL)
    .border_type(BorderType::Rounded)
    .title(" Keyboard Shortcuts ")
    .border_style(Style::default().fg(CLR_ACCENT));

  let rows = [
    ("Navigation", ""),
    ("  Up / Down, j / k", "Move test selection"),
    ("  J / K, PgUp / PgDn", "Scroll inspector pane"),
    ("  n / N", "Jump to next / previous failed test"),
    ("Inspector", ""),
    ("  1 / 2 / 3 / 4", "Steps / Error & Diff / Output / Attachments"),
    ("  Tab", "Next inspector tab (narrow: toggle pane)"),
    ("  w", "Toggle inspector pane visibility"),
    ("Filter & Sort", ""),
    ("  v", "Cycle status filter (All/Fail/Pass/Flaky/Skip)"),
    ("  s", "Cycle sort (Order/Slowest/Failed/Name)"),
    ("  / or p", "Inline name/regex filter"),
    ("  c", "Clear active filter and status chip"),
    ("Execution", ""),
    ("  Enter", "Run selected test (or rerun filter)"),
    ("  a / f / r", "Run all / failed / rerun current filter"),
    ("  ? / q / Ctrl+C", "Toggle help / cancel run or quit"),
  ];

  let lines: Vec<Line<'static>> = rows
    .iter()
    .map(|(k, desc)| {
      if desc.is_empty() {
        Line::styled(
          format!(" {k}"),
          Style::default().fg(CLR_ACCENT).add_modifier(Modifier::BOLD),
        )
      } else {
        Line::from(vec![
          Span::styled(
            format!("{k:<22}"),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
          ),
          Span::raw((*desc).to_string()),
        ])
      }
    })
    .collect();

  let paragraph = Paragraph::new(lines).block(block).wrap(Wrap { trim: false });
  frame.render_widget(paragraph, rect);
}
