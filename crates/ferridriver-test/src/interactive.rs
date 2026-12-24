//! What a person can ask of a watch run from the keyboard.

/// Watch mode command from keyboard input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchCommand {
  /// Run all tests ('a').
  RunAll,
  /// Run only previously failed tests ('f').
  RunFailed,
  /// Re-run with current filter ('r' or Enter when no test is selected).
  Rerun,
  /// Run a single selected test by execution key or name (Enter).
  RunTest(String),
  /// Enter filter mode, then apply pattern ('/' or 'p' -> type -> Enter).
  FilterByName(String),
  /// Quit watch mode ('q').
  Quit,
}
