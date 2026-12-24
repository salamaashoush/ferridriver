use std::cmp::Ordering;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;

use super::model::{
  ActivePane, EntryStatus, InspectorTab, KeyAction, SortOrder, StatusCounts, StatusFilter, StepEntry, TestEntry,
  TuiAttachment, TuiMessage, WatchStatus, pass_rate_percent,
};
use super::state::{TuiState, cmp_ascii_ci};
use crate::interactive::WatchCommand;

use ratatui::backend::TestBackend;

fn key(code: KeyCode) -> KeyEvent {
  KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl_c() -> KeyEvent {
  KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
}

fn render_to_string(state: &mut TuiState, width: u16, height: u16) -> String {
  let backend = TestBackend::new(width, height);
  let mut terminal = Terminal::new(backend).expect("create test terminal");
  terminal.draw(|frame| state.draw(frame)).expect("draw frame");
  let buf = terminal.backend().buffer();
  let mut out = String::new();
  for y in 0..height {
    for x in 0..width {
      out.push_str(buf[(x, y)].symbol());
    }
    out.push('\n');
  }
  out
}

fn sample_passed_entry() -> TestEntry {
  TestEntry {
    id: "tests/auth.spec.ts > auth > logs in successfully".into(),
    name: "auth > logs in successfully".into(),
    file: "tests/auth.spec.ts".into(),
    line: Some(14),
    suite: Some("auth".into()),
    project: Some("chromium".into()),
    tags: vec!["smoke".into(), "auth".into()],
    attempt: 1,
    status: EntryStatus::Passed,
    duration: Some(Duration::from_millis(240)),
    steps: vec![
      StepEntry {
        step_id: Some("s1".into()),
        parent_step_id: None,
        title: "Open login page".into(),
        subtitle: Some("/login".into()),
        status: EntryStatus::Passed,
        duration_ms: Some(120),
        error: None,
        depth: 0,
      },
      StepEntry {
        step_id: Some("s2".into()),
        parent_step_id: Some("s1".into()),
        title: "Submit credentials".into(),
        subtitle: None,
        status: EntryStatus::Passed,
        duration_ms: Some(80),
        error: None,
        depth: 1,
      },
    ],
    error: None,
    stack: None,
    diff: None,
    stdout: "logged in user=alice\n".into(),
    stderr: String::new(),
    attachments: vec![TuiAttachment {
      name: "trace".into(),
      content_type: "application/zip".into(),
      path: Some("test-results/auth-login/trace.zip".into()),
    }],
  }
}

fn sample_failed_entry() -> TestEntry {
  TestEntry {
    id: "tests/checkout.spec.ts > checkout > charges card".into(),
    name: "checkout > charges card".into(),
    file: "tests/checkout.spec.ts".into(),
    line: Some(42),
    suite: Some("checkout".into()),
    project: Some("firefox".into()),
    tags: vec!["payments".into()],
    attempt: 2,
    status: EntryStatus::Failed,
    duration: Some(Duration::from_millis(1_450)),
    steps: vec![StepEntry {
      step_id: Some("f1".into()),
      parent_step_id: None,
      title: "Verify receipt total".into(),
      subtitle: Some("expect(locator).toHaveText".into()),
      status: EntryStatus::Failed,
      duration_ms: Some(1_100),
      error: Some("Timed out waiting for '$42.00'".into()),
      depth: 0,
    }],
    error: Some("Expected receipt total to equal $42.00".into()),
    stack: Some("    at tests/checkout.spec.ts:42:5\n    at runner.rs:120".into()),
    diff: Some("@@ -1,2 +1,2 @@\n-Expected: $42.00\n+Received: $40.00".into()),
    stdout: "starting checkout\n".into(),
    stderr: "payment gateway warning\n".into(),
    attachments: vec![
      TuiAttachment {
        name: "screenshot".into(),
        content_type: "image/png".into(),
        path: Some("test-results/checkout/failure.png".into()),
      },
      TuiAttachment {
        name: "trace".into(),
        content_type: "application/zip".into(),
        path: Some("test-results/checkout/trace.zip".into()),
      },
    ],
  }
}

fn sample_state_with_results() -> TuiState {
  let mut state = TuiState::new();
  let mut flaky = sample_passed_entry();
  flaky.id = "tests/search.spec.ts > search > debounce".into();
  flaky.name = "search > debounce".into();
  flaky.status = EntryStatus::Flaky;
  flaky.attempt = 2;
  flaky.duration = Some(Duration::from_millis(620));

  let mut skipped = sample_passed_entry();
  skipped.id = "tests/legacy.spec.ts > legacy > old flow".into();
  skipped.name = "legacy > old flow".into();
  skipped.status = EntryStatus::Skipped;
  skipped.duration = Some(Duration::from_millis(0));

  state.entries = vec![sample_passed_entry(), sample_failed_entry(), flaky, skipped];
  state.total_tests = 4;
  state.num_workers = 4;
  state.status = WatchStatus::Done {
    passed: 1,
    failed: 1,
    skipped: 1,
    flaky: 1,
    duration: Duration::from_millis(2_310),
  };
  state
}

#[test]
fn empty_idle_render_shows_brand_and_watch_badge() {
  let mut state = TuiState::new();
  let rendered = render_to_string(&mut state, 140, 40);
  assert!(rendered.contains("ferridriver"));
  assert!(rendered.contains("WATCH TUI"));
  assert!(rendered.contains("WATCH"));
  assert!(rendered.contains("Watching for changes"));
  assert!(rendered.contains("Tests (0/0)"));
  assert!(rendered.contains("Inspector"));
}

#[test]
fn running_render_animates_spinner_and_shows_progress_bar() {
  let mut state = TuiState::new();
  state.handle_message(TuiMessage::RunStarted {
    total: 3,
    workers: 2,
    names: Vec::new(),
  });
  state.handle_message(TuiMessage::TestStarted {
    id: "a.spec.ts > first".into(),
    name: "first".into(),
    file: "a.spec.ts".into(),
    line: Some(10),
    suite: None,
    project: Some("chromium".into()),
    attempt: 1,
  });
  state.handle_message(TuiMessage::TestFinished {
    id: "a.spec.ts > first".into(),
    name: "first".into(),
    file: "a.spec.ts".into(),
    line: Some(10),
    suite: None,
    project: Some("chromium".into()),
    tags: vec![],
    attempt: 1,
    status: EntryStatus::Passed,
    duration: Duration::from_millis(50),
    steps: vec![],
    error: None,
    stack: None,
    diff: None,
    stdout: String::new(),
    stderr: String::new(),
    attachments: vec![],
  });
  state.handle_message(TuiMessage::TestStarted {
    id: "a.spec.ts > second".into(),
    name: "second".into(),
    file: "a.spec.ts".into(),
    line: Some(20),
    suite: None,
    project: Some("chromium".into()),
    attempt: 1,
  });

  let first_spinner = state.spinner_glyph();
  let frame1 = render_to_string(&mut state, 140, 40);
  assert!(frame1.contains("RUNNING"));
  assert!(frame1.contains(first_spinner));
  assert!(frame1.contains("(1/3)"));

  state.tick();
  let second_spinner = state.spinner_glyph();
  assert_ne!(first_spinner, second_spinner);
  let frame2 = render_to_string(&mut state, 140, 40);
  assert!(frame2.contains(second_spinner));

  // Pressing q while running cancels rather than quitting.
  assert_eq!(state.handle_key(key(KeyCode::Char('q'))), KeyAction::CancelRun);
  assert_eq!(state.handle_key(ctrl_c()), KeyAction::CancelRun);
}

#[test]
fn inspector_renders_all_tabs_and_auto_selects_error_for_failed_test() {
  let mut state = sample_state_with_results();

  // First entry is passed -> auto-selects Steps tab.
  assert_eq!(state.effective_inspector_tab(), InspectorTab::Steps);
  let steps_screen = render_to_string(&mut state, 140, 40);
  assert!(steps_screen.contains("Open login page"));
  assert!(steps_screen.contains("/login"));
  assert!(steps_screen.contains("Submit credentials"));

  // Move to second entry (failed) -> auto-selects Error & Diff tab.
  assert_eq!(state.handle_key(key(KeyCode::Char('j'))), KeyAction::Redraw);
  assert_eq!(state.effective_inspector_tab(), InspectorTab::ErrorDiff);
  let err_screen = render_to_string(&mut state, 140, 40);
  assert!(err_screen.contains("Expected receipt total to equal $42.00"));
  assert!(err_screen.contains("@@ -1,2 +1,2 @@"));
  assert!(err_screen.contains("-Expected: $42.00"));
  assert!(err_screen.contains("+Received: $40.00"));
  assert!(err_screen.contains("Stack Trace"));
  assert!(err_screen.contains("attempt #2"));

  // Manually pick Output tab ('3') -> stays on Output even when moving selection.
  assert_eq!(state.handle_key(key(KeyCode::Char('3'))), KeyAction::Redraw);
  assert_eq!(state.effective_inspector_tab(), InspectorTab::Output);
  let out_screen = render_to_string(&mut state, 140, 40);
  assert!(out_screen.contains("stdout"));
  assert!(out_screen.contains("starting checkout"));
  assert!(out_screen.contains("stderr"));
  assert!(out_screen.contains("payment gateway warning"));

  // Attachments tab ('4') shows paths and trace viewer hint.
  assert_eq!(state.handle_key(key(KeyCode::Char('4'))), KeyAction::Redraw);
  let att_screen = render_to_string(&mut state, 140, 40);
  assert!(att_screen.contains("screenshot"));
  assert!(att_screen.contains("image/png"));
  assert!(att_screen.contains("ferridriver trace view test-results/checkout/trace.zip"));

  // Manual tab preference is preserved when navigating back to passed test.
  assert_eq!(state.handle_key(key(KeyCode::Char('k'))), KeyAction::Redraw);
  assert_eq!(state.effective_inspector_tab(), InspectorTab::Attachments);
}

#[test]
fn status_filtering_sorting_and_failure_navigation_work() {
  let mut state = sample_state_with_results();

  // Filter cycling with 'v': All -> Failed -> Passed -> Flaky -> Skipped -> All.
  assert_eq!(state.visible_indices().len(), 4);
  state.handle_key(key(KeyCode::Char('v')));
  assert_eq!(state.status_filter, StatusFilter::Failed);
  assert_eq!(state.visible_indices().len(), 1);
  assert_eq!(state.selected_entry().map(|e| e.status), Some(EntryStatus::Failed));

  state.handle_key(key(KeyCode::Char('v')));
  assert_eq!(state.status_filter, StatusFilter::Passed);
  assert_eq!(state.visible_indices().len(), 1);

  // Clear status chip with 'c'.
  assert_eq!(state.handle_key(key(KeyCode::Char('c'))), KeyAction::Redraw);
  assert_eq!(state.status_filter, StatusFilter::All);
  assert_eq!(state.visible_indices().len(), 4);

  // Sort cycling with 's': RunOrder -> Slowest -> FailedFirst -> Name.
  state.handle_key(key(KeyCode::Char('s')));
  assert_eq!(state.sort_order, SortOrder::Slowest);
  let slowest = state.visible_indices();
  assert_eq!(state.entries[slowest[0]].name, "checkout > charges card");

  state.handle_key(key(KeyCode::Char('s')));
  assert_eq!(state.sort_order, SortOrder::FailedFirst);
  let failed_first = state.visible_indices();
  assert_eq!(state.entries[failed_first[0]].status, EntryStatus::Failed);

  state.handle_key(key(KeyCode::Char('s')));
  assert_eq!(state.sort_order, SortOrder::Name);
  let by_name = state.visible_indices();
  assert_eq!(state.entries[by_name[0]].name, "auth > logs in successfully");

  // Reset to RunOrder and test n/N failure jumping.
  state.handle_key(key(KeyCode::Char('s')));
  assert_eq!(state.sort_order, SortOrder::RunOrder);
  let mut second_fail = sample_failed_entry();
  second_fail.id = "tests/z.spec.ts > z > fails last".into();
  second_fail.name = "z > fails last".into();
  state.entries.push(second_fail);
  state.selected_index = 0;

  state.handle_key(key(KeyCode::Char('n')));
  assert_eq!(
    state.selected_entry().map(|e| e.name.as_str()),
    Some("checkout > charges card")
  );
  state.handle_key(key(KeyCode::Char('n')));
  assert_eq!(state.selected_entry().map(|e| e.name.as_str()), Some("z > fails last"));
  // Wraps back to first failure.
  state.handle_key(key(KeyCode::Char('n')));
  assert_eq!(
    state.selected_entry().map(|e| e.name.as_str()),
    Some("checkout > charges card")
  );
  // Previous failure wraps backwards.
  state.handle_key(key(KeyCode::Char('N')));
  assert_eq!(state.selected_entry().map(|e| e.name.as_str()), Some("z > fails last"));
}

#[test]
fn single_test_run_filter_input_and_help_modal_work() {
  let mut state = sample_state_with_results();

  // Enter runs the currently selected test by its execution key.
  assert_eq!(
    state.handle_key(key(KeyCode::Enter)),
    KeyAction::Command(WatchCommand::RunTest(
      "tests/auth.spec.ts > auth > logs in successfully".into()
    ))
  );

  // Inline filter input with '/'.
  assert_eq!(state.handle_key(key(KeyCode::Char('/'))), KeyAction::Redraw);
  state.handle_key(key(KeyCode::Char('c')));
  state.handle_key(key(KeyCode::Char('h')));
  state.handle_key(key(KeyCode::Char('e')));
  let typing_screen = render_to_string(&mut state, 140, 40);
  assert!(typing_screen.contains("/ Filter: che"));
  assert_eq!(
    state.handle_key(key(KeyCode::Enter)),
    KeyAction::Command(WatchCommand::FilterByName("che".into()))
  );
  assert_eq!(state.active_filter.as_deref(), Some("che"));

  // Clearing active filter emits RunAll.
  assert_eq!(
    state.handle_key(key(KeyCode::Char('c'))),
    KeyAction::Command(WatchCommand::RunAll)
  );
  assert!(state.active_filter.is_none());

  // Help modal '?' renders centered overlay and closes with Esc or q without quitting.
  assert_eq!(state.handle_key(key(KeyCode::Char('?'))), KeyAction::Redraw);
  assert!(state.show_help);
  let help_screen = render_to_string(&mut state, 140, 40);
  assert!(help_screen.contains("Keyboard Shortcuts"));
  assert!(help_screen.contains("Move test selection"));
  assert_eq!(state.handle_key(key(KeyCode::Char('q'))), KeyAction::Redraw);
  assert!(!state.show_help);

  // Now 'q' quits cleanly when idle.
  assert_eq!(
    state.handle_key(key(KeyCode::Char('q'))),
    KeyAction::Command(WatchCommand::Quit)
  );
}

#[test]
fn narrow_terminal_60x18_renders_and_toggles_inspector_without_panic() {
  let mut state = sample_state_with_results();

  // Narrow render defaults to full-width Tests List.
  let list_screen = render_to_string(&mut state, 60, 18);
  assert!(list_screen.contains("ferridriver"));
  assert!(list_screen.contains("Tests (4/4)"));
  assert!(!list_screen.contains("Inspector"));

  // Pressing Tab or 'w' in narrow mode toggles full-width Inspector.
  assert_eq!(state.handle_key(key(KeyCode::Tab)), KeyAction::Redraw);
  assert_eq!(state.active_pane, ActivePane::Inspector);
  let inspector_screen = render_to_string(&mut state, 60, 18);
  assert!(inspector_screen.contains("Inspector"));
  assert!(inspector_screen.contains("Open login page"));

  // Help modal also fits safely at 60x18.
  state.handle_key(key(KeyCode::Char('?')));
  let modal_screen = render_to_string(&mut state, 60, 18);
  assert!(modal_screen.contains("Keyboard Shortcuts"));
  state.handle_key(key(KeyCode::Esc));

  // Toggle back to Tests List with 'w'.
  state.handle_key(key(KeyCode::Char('w')));
  assert_eq!(state.active_pane, ActivePane::Tests);
  let back_to_list = render_to_string(&mut state, 60, 18);
  assert!(back_to_list.contains("Tests (4/4)"));

  // Even ultra-tiny terminal sizes never panic.
  let _ = render_to_string(&mut state, 20, 8);
  let _ = render_to_string(&mut state, 8, 4);
}

#[test]
fn pass_rate_and_ascii_ci_helpers_handle_edge_cases() {
  assert_eq!(pass_rate_percent(StatusCounts::default()), None);
  assert_eq!(
    pass_rate_percent(StatusCounts {
      total: 5,
      skipped: 5,
      ..StatusCounts::default()
    }),
    None
  );
  assert_eq!(
    pass_rate_percent(StatusCounts {
      total: 1000,
      passed: 850,
      failed: 150,
      ..StatusCounts::default()
    }),
    Some(85)
  );
  assert_eq!(
    pass_rate_percent(StatusCounts {
      total: 1000,
      passed: 999,
      failed: 1,
      ..StatusCounts::default()
    }),
    Some(99)
  );
  assert_eq!(
    pass_rate_percent(StatusCounts {
      total: 10,
      passed: 10,
      ..StatusCounts::default()
    }),
    Some(100)
  );

  assert_eq!(cmp_ascii_ci("Alpha", "alpha"), Ordering::Equal);
  assert_eq!(cmp_ascii_ci("alpha", "Beta"), Ordering::Less);
  assert_eq!(cmp_ascii_ci("Zebra", "beta"), Ordering::Greater);

  // Multi-project O(1) lookup disambiguates identical ids by project.
  let mut state = TuiState::new();
  let mut chromium_entry = sample_passed_entry();
  chromium_entry.status = EntryStatus::Pending;
  chromium_entry.stdout.clear();
  let mut firefox_entry = chromium_entry.clone();
  firefox_entry.project = Some("firefox".into());
  state.handle_message(TuiMessage::RunStarted {
    total: 2,
    workers: 2,
    names: vec![chromium_entry, firefox_entry],
  });
  state.handle_message(TuiMessage::TestOutput {
    id: "tests/auth.spec.ts > auth > logs in successfully".into(),
    project: Some("firefox".into()),
    stderr: false,
    text: "firefox-only output\n".into(),
  });
  assert_eq!(state.entries[0].stdout, "");
  assert_eq!(state.entries[1].stdout, "firefox-only output\n");
}

fn feed_scale_test_lifecycle(state: &mut TuiState, i: usize, failed: bool) {
  let id = format!("spec_{:04}.ts > test_{:04}", i / 10, i);
  let project = Some(if i.is_multiple_of(2) { "chromium" } else { "firefox" }.to_string());
  let prefix = if i.is_multiple_of(3) { "SuiteA" } else { "suiteb" };
  let name = format!("{prefix} > test_{i:04}");
  let file = format!("spec_{:04}.ts", i / 10);
  let line = Some(u32::try_from(i + 1).expect("line fits u32"));
  let status = if failed {
    EntryStatus::Failed
  } else {
    EntryStatus::Passed
  };
  let dur_ms = u64::try_from(i + 1).expect("duration fits u64");

  state.handle_message_deferred(TuiMessage::TestStarted {
    id: id.clone(),
    name: name.clone(),
    file: file.clone(),
    line,
    suite: Some(prefix.into()),
    project: project.clone(),
    attempt: 1,
  });
  state.handle_message_deferred(TuiMessage::StepUpdate {
    test_id: id.clone(),
    project: project.clone(),
    step_id: Some("root".into()),
    parent_step_id: None,
    step_title: "Navigate".into(),
    subtitle: Some("/home".into()),
    status: EntryStatus::Running,
    duration_ms: None,
    error: None,
  });
  state.handle_message_deferred(TuiMessage::StepUpdate {
    test_id: id.clone(),
    project: project.clone(),
    step_id: Some("root".into()),
    parent_step_id: None,
    step_title: "Navigate".into(),
    subtitle: Some("/home".into()),
    status,
    duration_ms: Some(dur_ms),
    error: failed.then(|| format!("boom #{i}")),
  });
  // Exercise id-only fallback lookup (project: None) on TestOutput.
  state.handle_message_deferred(TuiMessage::TestOutput {
    id: id.clone(),
    project: None,
    stderr: failed,
    text: format!("log line {i}\n"),
  });
  state.handle_message_deferred(TuiMessage::TestFinished {
    id,
    name,
    file,
    line,
    suite: Some(prefix.into()),
    project,
    tags: vec!["scale".into()],
    attempt: 1,
    status,
    duration: Duration::from_millis(dur_ms),
    steps: Vec::new(),
    error: failed.then(|| format!("assertion failed #{i}")),
    stack: None,
    diff: None,
    stdout: String::new(),
    stderr: String::new(),
    attachments: Vec::new(),
  });
}

fn build_scale_state(total: usize, failed_count: usize) -> TuiState {
  let mut state = TuiState::new();
  let initial_entries: Vec<TestEntry> = (0..total)
    .map(|i| {
      let project = if i.is_multiple_of(2) { "chromium" } else { "firefox" };
      // Mix case so SortOrder::Name exercises zero-allocation ASCII case-insensitive comparison.
      let prefix = if i.is_multiple_of(3) { "SuiteA" } else { "suiteb" };
      TestEntry {
        id: format!("spec_{:04}.ts > test_{:04}", i / 10, i),
        name: format!("{prefix} > test_{i:04}"),
        file: format!("spec_{:04}.ts", i / 10),
        line: Some(u32::try_from(i + 1).expect("line fits u32")),
        suite: Some(prefix.into()),
        project: Some(project.into()),
        tags: vec!["scale".into()],
        attempt: 1,
        status: EntryStatus::Pending,
        duration: None,
        steps: Vec::new(),
        error: None,
        stack: None,
        diff: None,
        stdout: String::new(),
        stderr: String::new(),
        attachments: Vec::new(),
      }
    })
    .collect();

  state.handle_message(TuiMessage::RunStarted {
    total,
    workers: 8,
    names: initial_entries,
  });
  for i in 0..total {
    feed_scale_test_lifecycle(&mut state, i, i < failed_count);
  }
  state.handle_message_deferred(TuiMessage::RunFinished {
    passed: total - failed_count,
    failed: failed_count,
    skipped: 0,
    flaky: 0,
    duration: Duration::from_millis(4_200),
  });
  state.finish_message_batch();
  state
}

#[test]
fn scale_1000_tests_updates_sorting_and_rendering_work() {
  const TOTAL: usize = 1_000;
  const FAILED_COUNT: usize = 150;

  let mut state = build_scale_state(TOTAL, FAILED_COUNT);

  let counts = state.counts();
  assert_eq!(counts.total, TOTAL);
  assert_eq!(counts.passed, TOTAL - FAILED_COUNT);
  assert_eq!(counts.failed, FAILED_COUNT);
  assert_eq!(state.entries[0].steps.len(), 1);
  assert_eq!(state.entries[0].stderr, "log line 0\n");
  assert_eq!(state.entries[TOTAL - 1].stdout, format!("log line {}\n", TOTAL - 1));

  // Default render shows 85% pass-rate badge and full 1000/1000 completion.
  let screen = render_to_string(&mut state, 140, 40);
  assert!(screen.contains("85%"));
  assert!(screen.contains("Tests (1000/1000)"));
  assert!(screen.contains("100% (1000/1000)"));

  // SortOrder::Slowest puts highest duration (test_0999 = 1000ms) first.
  state.handle_key(key(KeyCode::Char('s')));
  assert_eq!(state.sort_order, SortOrder::Slowest);
  let slowest = state.visible_indices();
  assert_eq!(slowest.len(), TOTAL);
  assert_eq!(slowest[0], TOTAL - 1);
  assert_eq!(slowest[TOTAL - 1], 0);
  let _ = render_to_string(&mut state, 140, 40);

  // SortOrder::FailedFirst puts all 150 failed entries first.
  state.handle_key(key(KeyCode::Char('s')));
  assert_eq!(state.sort_order, SortOrder::FailedFirst);
  let failed_first = state.visible_indices();
  assert_eq!(failed_first.len(), TOTAL);
  assert!(
    failed_first[..FAILED_COUNT]
      .iter()
      .all(|&idx| state.entries[idx].status == EntryStatus::Failed)
  );
  assert!(
    failed_first[FAILED_COUNT..]
      .iter()
      .all(|&idx| state.entries[idx].status == EntryStatus::Passed)
  );
  let _ = render_to_string(&mut state, 140, 40);

  // SortOrder::Name uses ASCII case-insensitive order ("SuiteA > test_0000" before "suiteb > test_0001").
  state.handle_key(key(KeyCode::Char('s')));
  assert_eq!(state.sort_order, SortOrder::Name);
  let by_name = state.visible_indices();
  assert_eq!(by_name.len(), TOTAL);
  assert_eq!(state.entries[by_name[0]].name, "SuiteA > test_0000");
  assert_eq!(state.entries[by_name[TOTAL - 1]].name, "suiteb > test_0998");
  let _ = render_to_string(&mut state, 140, 40);

  // StatusFilter::Failed shows only the 150 failed tests.
  state.handle_key(key(KeyCode::Char('v')));
  assert_eq!(state.status_filter, StatusFilter::Failed);
  assert_eq!(state.visible_indices().len(), FAILED_COUNT);
  let filtered_screen = render_to_string(&mut state, 140, 40);
  assert!(filtered_screen.contains("Tests (150/1000)"));
}
