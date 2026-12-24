//! Colours, icons and how times and long texts are written.

use std::time::Duration;

use ratatui::style::Color;

use super::model::EntryStatus;

pub(super) const CLR_ACCENT: Color = Color::Rgb(122, 162, 247); // #7aa2f7
pub(super) const CLR_BRAND_BG: Color = Color::Rgb(122, 162, 247);
pub(super) const CLR_BRAND_FG: Color = Color::Rgb(21, 22, 30);
pub(super) const CLR_CYAN: Color = Color::Cyan;
pub(super) const CLR_PASS: Color = Color::Green;
pub(super) const CLR_FAIL: Color = Color::Red;
pub(super) const CLR_FLAKY: Color = Color::Yellow;
pub(super) const CLR_RUN: Color = Color::Rgb(224, 175, 104); // Amber #e0af68
pub(super) const CLR_DIM: Color = Color::DarkGray;
pub(super) const CLR_BORDER: Color = Color::DarkGray;
pub(super) const CLR_BORDER_ACTIVE: Color = CLR_ACCENT;
pub(super) const CLR_SELECT_BG: Color = Color::Rgb(41, 46, 66);
pub(super) const CLR_CHIP_BG: Color = Color::Rgb(59, 66, 97);
pub(super) const CLR_BADGE_FG: Color = Color::Black;
pub(super) const ICON_PASS: &str = "\u{2713}"; // ✓
pub(super) const ICON_FAIL: &str = "\u{2717}"; // ✗
pub(super) const ICON_FLAKY: &str = "\u{25ce}"; // ◎
pub(super) const ICON_SKIP: &str = "\u{2212}"; // −
const ICON_PEND: &str = "\u{25cb}"; // ○
pub(super) const ICON_SELECT: &str = "\u{25b8}"; // ▸

pub(super) fn status_icon(status: EntryStatus, spinner: &'static str) -> (&'static str, Color) {
  match status {
    EntryStatus::Pending => (ICON_PEND, CLR_DIM),
    EntryStatus::Running => (spinner, CLR_RUN),
    EntryStatus::Passed => (ICON_PASS, CLR_PASS),
    EntryStatus::Failed => (ICON_FAIL, CLR_FAIL),
    EntryStatus::Skipped => (ICON_SKIP, CLR_DIM),
    EntryStatus::Flaky => (ICON_FLAKY, CLR_FLAKY),
  }
}

pub(super) fn status_badge_parts(status: EntryStatus) -> (&'static str, Color, Color) {
  match status {
    EntryStatus::Passed => (" PASS ", CLR_BADGE_FG, CLR_PASS),
    EntryStatus::Failed => (" FAIL ", Color::White, CLR_FAIL),
    EntryStatus::Flaky => (" FLAKY ", CLR_BADGE_FG, CLR_FLAKY),
    EntryStatus::Running => (" RUN ", CLR_BADGE_FG, CLR_RUN),
    EntryStatus::Skipped => (" SKIP ", Color::White, CLR_DIM),
    EntryStatus::Pending => (" PEND ", Color::White, CLR_DIM),
  }
}

pub(super) fn format_duration_short(duration: Duration) -> String {
  let ms = duration.as_millis();
  if ms < 1_000 {
    format!("{ms}ms")
  } else {
    format!("{:.2}s", duration.as_secs_f64())
  }
}

pub(super) fn format_ms_tabular(ms: u64) -> String {
  if ms < 1_000 {
    format!("{ms:>4}ms")
  } else {
    let secs = f64::from(u32::try_from(ms).unwrap_or(u32::MAX)) / 1_000.0;
    format!("{secs:>5.2}s")
  }
}

pub(super) fn truncate_str(s: &str, max_len: usize) -> String {
  if max_len == 0 {
    return String::new();
  }
  if s.chars().nth(max_len).is_none() {
    s.to_string()
  } else if max_len == 1 {
    "\u{2026}".to_string()
  } else {
    let mut out: String = s.chars().take(max_len.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
  }
}
