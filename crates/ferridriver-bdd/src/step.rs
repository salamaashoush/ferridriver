//! Step definition types: `StepDef`, `StepParam`, `StepHandler`, `StepMatch`.

use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::world::BrowserWorld;

// ── Step kind ──

/// The Gherkin keyword associated with a step definition.
/// `Step` is keyword-agnostic (matches any keyword).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
pub enum StepKind {
  Given,
  When,
  Then,
  Step,
}

impl fmt::Display for StepKind {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Given => write!(f, "Given"),
      Self::When => write!(f, "When"),
      Self::Then => write!(f, "Then"),
      Self::Step => write!(f, "Step"),
    }
  }
}

// ── Step parameters ──

/// Typed parameter extracted from a cucumber expression match.
#[derive(Debug, Clone, PartialEq)]
pub enum StepParam {
  String(String),
  Int(i64),
  Float(f64),
  /// Arbitrary-precision integer matched by `{biginteger}` (preserved as decimal text).
  BigInt(String),
  /// Arbitrary-precision decimal matched by `{bigdecimal}` (preserved as decimal text).
  BigDecimal(String),
  Word(String),
  Custom {
    type_name: String,
    value: String,
    /// All participating capture groups matched by this custom parameter type
    /// (length 1 for single-group types, >1 for multi-capture-group regexes).
    groups: Vec<String>,
  },
  /// An optional regular-expression group that did not take part in the match.
  /// cucumber-js hands a step `null` for it, which `seen != null` style checks rely on.
  Absent,
}

impl StepParam {
  /// The parameter as the text a `String` step argument receives.
  #[must_use]
  pub fn as_string(&self) -> String {
    match self {
      Self::String(s) | Self::Word(s) | Self::BigInt(s) | Self::BigDecimal(s) => s.clone(),
      Self::Int(i) => i.to_string(),
      Self::Float(f) => f.to_string(),
      Self::Custom { value, .. } => value.clone(),
      Self::Absent => String::new(),
    }
  }

  /// The parameter as an `i64`. A float truncates toward zero, saturating
  /// at `i64`'s bounds.
  #[must_use]
  pub fn as_int(&self) -> Option<i64> {
    match self {
      Self::Int(i) => Some(*i),
      Self::String(s) | Self::Word(s) | Self::BigInt(s) => s.parse().ok(),
      Self::Float(f) => Some(float_to_int(*f)),
      Self::BigDecimal(s) => s.parse::<i64>().ok(),
      Self::Custom { value, .. } => value.parse().ok(),
      Self::Absent => None,
    }
  }

  #[must_use]
  pub fn as_float(&self) -> Option<f64> {
    match self {
      Self::Float(f) => Some(*f),
      Self::Int(i) => Some(int_to_float(*i)),
      Self::String(s) | Self::Word(s) | Self::BigInt(s) | Self::BigDecimal(s) => s.parse().ok(),
      Self::Custom { value, .. } => value.parse().ok(),
      Self::Absent => None,
    }
  }
}

impl From<String> for StepParam {
  fn from(value: String) -> Self {
    Self::String(value)
  }
}

impl From<i64> for StepParam {
  fn from(value: i64) -> Self {
    Self::Int(value)
  }
}

impl From<f64> for StepParam {
  fn from(value: f64) -> Self {
    Self::Float(value)
  }
}

/// Convert an extracted [`StepParam`] (or missing argument) into a typed Rust
/// step function parameter. Used by the `#[given]`/`#[when]`/`#[then]`/`#[step]`
/// proc macros.
pub trait FromStepParam: Sized {
  /// Extract `Self` from the optional captured parameter at 0-based `index`.
  ///
  /// # Errors
  ///
  /// When the parameter is missing (for non-`Option` types) or cannot be
  /// converted to `Self`.
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError>;
}

impl FromStepParam for String {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    let p = param.ok_or_else(|| StepError::from(format!("missing step parameter at index {index}")))?;
    Ok(p.as_string())
  }
}

impl FromStepParam for i64 {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    let p = param.ok_or_else(|| StepError::from(format!("missing i64 step parameter at index {index}")))?;
    p.as_int()
      .ok_or_else(|| StepError::from(format!("step parameter at index {index} is not a valid i64: {p:?}")))
  }
}

impl FromStepParam for i32 {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    let v = i64::from_step_param(param, index)?;
    i32::try_from(v).map_err(|_| StepError::from(format!("step parameter at index {index} ({v}) out of i32 range")))
  }
}

impl FromStepParam for u64 {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    let p = param.ok_or_else(|| StepError::from(format!("missing u64 step parameter at index {index}")))?;
    match p {
      StepParam::Int(i) => {
        u64::try_from(*i).map_err(|_| StepError::from(format!("step parameter at index {index} ({i}) is negative")))
      },
      StepParam::String(s) | StepParam::Word(s) | StepParam::BigInt(s) | StepParam::BigDecimal(s) => {
        s.parse::<u64>().map_err(|e| {
          StepError::from(format!(
            "step parameter at index {index} (\"{s}\") is not a valid u64: {e}"
          ))
        })
      },
      StepParam::Custom { value, .. } => value.parse::<u64>().map_err(|e| {
        StepError::from(format!(
          "step parameter at index {index} (\"{value}\") is not a valid u64: {e}"
        ))
      }),
      StepParam::Float(f) if *f >= 0.0 => {
        let i = float_to_int(*f);
        u64::try_from(i).map_err(|_| StepError::from(format!("step parameter at index {index} ({f}) out of u64 range")))
      },
      other => Err(StepError::from(format!(
        "step parameter at index {index} is not a valid u64: {other:?}"
      ))),
    }
  }
}

impl FromStepParam for u32 {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    let v = u64::from_step_param(param, index)?;
    u32::try_from(v).map_err(|_| StepError::from(format!("step parameter at index {index} ({v}) out of u32 range")))
  }
}

impl FromStepParam for usize {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    let v = u64::from_step_param(param, index)?;
    usize::try_from(v).map_err(|_| StepError::from(format!("step parameter at index {index} ({v}) out of usize range")))
  }
}

impl FromStepParam for f64 {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    let p = param.ok_or_else(|| StepError::from(format!("missing f64 step parameter at index {index}")))?;
    p.as_float()
      .ok_or_else(|| StepError::from(format!("step parameter at index {index} is not a valid f64: {p:?}")))
  }
}

#[expect(
  clippy::cast_possible_truncation,
  reason = "narrowing f64 step parameter to f32 matches standard Rust float conversion"
)]
impl FromStepParam for f32 {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    let v = f64::from_step_param(param, index)?;
    Ok(v as f32)
  }
}

impl FromStepParam for bool {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    let p = param.ok_or_else(|| StepError::from(format!("missing bool step parameter at index {index}")))?;
    if matches!(p, StepParam::Absent) {
      return Err(StepError::from(format!("step parameter at index {index} is absent")));
    }
    let raw = p.as_string();
    match raw.trim().to_ascii_lowercase().as_str() {
      "true" | "1" | "yes" => Ok(true),
      "false" | "0" | "no" => Ok(false),
      _ => Err(StepError::from(format!(
        "step parameter at index {index} (\"{raw}\") is not a valid bool"
      ))),
    }
  }
}

impl FromStepParam for Option<String> {
  fn from_step_param(param: Option<&StepParam>, _index: usize) -> Result<Self, StepError> {
    match param {
      None | Some(StepParam::Absent) => Ok(None),
      Some(p) => Ok(Some(p.as_string())),
    }
  }
}

impl FromStepParam for Option<i64> {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    match param {
      None | Some(StepParam::Absent) => Ok(None),
      Some(p) => Ok(Some(i64::from_step_param(Some(p), index)?)),
    }
  }
}

impl FromStepParam for Option<f64> {
  fn from_step_param(param: Option<&StepParam>, index: usize) -> Result<Self, StepError> {
    match param {
      None | Some(StepParam::Absent) => Ok(None),
      Some(p) => Ok(Some(f64::from_step_param(Some(p), index)?)),
    }
  }
}

#[expect(
  clippy::cast_possible_truncation,
  reason = "a float bound to an i64 step argument truncates toward zero and saturates at i64's bounds, which is what this conversion promises"
)]
fn float_to_int(f: f64) -> i64 {
  f as i64
}

#[expect(
  clippy::cast_precision_loss,
  reason = "an integer read as a float rounds to the nearest f64, as parsing its text would"
)]
fn int_to_float(i: i64) -> f64 {
  i as f64
}

// ── Data table ──

pub use crate::data_table::DataTable;

// ── Step error ──

/// Error returned by a step handler.
#[derive(Debug, Clone, Default)]
pub struct StepError {
  pub message: String,
  pub diff: Option<(String, String)>,
  /// When true, the step is not yet implemented (pending) rather than broken.
  pub pending: bool,
  /// When true, the step requested to be skipped dynamically rather than failing.
  pub skipped: bool,
  /// The line of the step definition that raised it, as a stack frame.
  /// `None` for a built-in step, whose source is not the suite's.
  pub location: Option<String>,
  /// The page's accessibility tree where an `expect` failed, as
  /// [`ferridriver_test::TestFailure::error_context`].
  pub error_context: Option<String>,
}

impl StepError {
  /// Create a pending step error (step not yet implemented).
  pub fn pending(message: impl Into<String>) -> Self {
    Self {
      message: message.into(),
      pending: true,
      ..Self::default()
    }
  }

  /// Create a skipped step signal (the step and any remaining scenario steps are skipped).
  pub fn skipped(reason: impl Into<String>) -> Self {
    Self {
      message: reason.into(),
      skipped: true,
      ..Self::default()
    }
  }

  /// A failed comparison, printed with both sides.
  #[track_caller]
  pub fn mismatch(message: impl Into<String>, expected: impl Into<String>, actual: impl Into<String>) -> Self {
    Self {
      diff: Some((expected.into(), actual.into())),
      ..Self::from(message.into())
    }
  }

  /// Whether this error marks the step as pending.
  #[must_use]
  pub fn is_pending(&self) -> bool {
    self.pending
  }

  /// Whether this error marks the step as dynamically skipped.
  #[must_use]
  pub fn is_skipped(&self) -> bool {
    self.skipped
  }

  /// Wrap a [`ferridriver::FerriError`] with a contextual prefix while
  /// keeping the Playwright-style class name visible (`TimeoutError:` /
  /// `TargetClosedError:`). Identical convention to
  /// [`ferridriver_test::TestFailure::wrap`].
  #[must_use]
  #[track_caller]
  pub fn wrap(prefix: impl std::fmt::Display, err: &ferridriver::FerriError) -> Self {
    Self::from(format!("{prefix}: {}", err.display_named()))
  }
}

impl From<ferridriver::FerriError> for StepError {
  #[track_caller]
  fn from(err: ferridriver::FerriError) -> Self {
    Self::from(err.display_named())
  }
}

impl From<ferridriver_expect::AssertionFailure> for StepError {
  #[track_caller]
  fn from(err: ferridriver_expect::AssertionFailure) -> Self {
    Self {
      location: err
        .location
        .and_then(ferridriver_test::model::suite_frame)
        .or_else(ferridriver_test::model::caller_frame),
      message: err.message,
      diff: err.diff.map(|d| (d, String::new())),
      error_context: err.error_context,
      ..Self::default()
    }
  }
}

impl From<ferridriver_test::TestFailure> for StepError {
  #[track_caller]
  fn from(err: ferridriver_test::TestFailure) -> Self {
    Self {
      message: err.message,
      diff: err.diff.map(|d| (d, String::new())),
      location: err.stack.or_else(ferridriver_test::model::caller_frame),
      error_context: err.error_context,
      ..Self::default()
    }
  }
}

impl fmt::Display for StepError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}", self.message)?;
    if let Some((expected, actual)) = &self.diff {
      if actual.is_empty() {
        write!(f, "\n{expected}")?;
      } else {
        write!(f, "\n  expected: {expected}\n  actual:   {actual}")?;
      }
    }
    Ok(())
  }
}

impl std::error::Error for StepError {}

/// What a hook fails with, so that `world.page()?` works in one.
impl From<StepError> for ferridriver::FerriError {
  fn from(error: StepError) -> Self {
    Self::backend(error.to_string())
  }
}

impl From<String> for StepError {
  #[track_caller]
  fn from(message: String) -> Self {
    Self {
      message,
      location: ferridriver_test::model::caller_frame(),
      ..Self::default()
    }
  }
}

impl From<&str> for StepError {
  #[track_caller]
  fn from(message: &str) -> Self {
    Self::from(message.to_string())
  }
}

// ── Step handler ──

/// Async step handler function signature.
pub type StepHandler = Arc<
  dyn for<'a> Fn(
      &'a mut BrowserWorld,
      Vec<StepParam>,
      Option<&'a DataTable>,
      Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<(), StepError>> + Send + 'a>>
    + Send
    + Sync,
>;

// ── Step location ──

/// Source location of a step definition (for diagnostics).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepLocation {
  pub file: Cow<'static, str>,
  pub line: u32,
}

impl StepLocation {
  /// Create a step location from a static or owned file path and line number.
  #[must_use]
  pub fn new(file: impl Into<Cow<'static, str>>, line: u32) -> Self {
    Self {
      file: file.into(),
      line,
    }
  }
}

impl fmt::Display for StepLocation {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}:{}", self.file, self.line)
  }
}

// ── Step definition ──

/// What a JS step definition asks of the fixture graph: the
/// `test.extend` chain its first parameter resolves from (0 is the base
/// `test`, which is what an ambient `Given`/`When`/`Then` gets), and the
/// names it destructured off that parameter.
///
/// `names: None` means the body took a plain identifier — the cucumber
/// World style — so it names nothing resolvable; the object it receives
/// still carries `page` / `context` / `request` / `browser` and every
/// `auto` fixture of the chain.
#[derive(Debug, Clone)]
pub struct StepFixtures {
  pub set: usize,
  pub names: Option<Vec<String>>,
}

/// A compiled step definition: expression + handler + metadata.
pub struct StepDef {
  /// The kind of step (Given/When/Then/Step).
  pub kind: StepKind,
  /// Original cucumber expression source string.
  pub expression: String,
  /// `expression` is a regular expression, not one of Cucumber's.
  pub is_regex: bool,
  /// Compiled regex from the cucumber expression.
  pub regex: crate::expression::Pattern,
  /// Expected parameter types extracted from the expression.
  pub param_types: Vec<crate::expression::ParamType>,
  /// Full parameter info (type + id) for named capture group resolution.
  pub param_infos: Vec<crate::expression::ParamInfo>,
  /// The async handler function.
  pub handler: StepHandler,
  /// Source location for diagnostics.
  pub location: StepLocation,
  /// Fixture request of a JS step. `None` for a Rust step, whose
  /// fixtures come from the runner's pool rather than a JS chain.
  pub fixtures: Option<StepFixtures>,
}

// ── Step match result ──

/// Result of successfully matching a step text against a `StepDef`.
pub struct StepMatch<'a> {
  pub def: &'a StepDef,
  pub params: Vec<StepParam>,
}

// ── Step match error ──

/// Error when no step definition matches, multiple definitions match, or a
/// matched definition's parameters fail to parse.
#[derive(Debug)]
pub enum MatchError {
  /// No step definition matched the text.
  Undefined { text: String, suggestions: Vec<String> },
  /// Multiple step definitions matched the text (ambiguous).
  Ambiguous {
    text: String,
    matches: Vec<StepLocation>,
    expressions: Vec<String>,
  },
  /// A step definition's regex matched, but parameter parsing failed (e.g., integer overflow).
  ParamParse {
    step_text: String,
    expression: String,
    message: String,
  },
}

impl fmt::Display for MatchError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Undefined { text, suggestions } => {
        write!(f, "undefined step: \"{text}\"")?;
        if !suggestions.is_empty() {
          write!(f, "\n  did you mean:")?;
          for s in suggestions {
            write!(f, "\n    - {s}")?;
          }
        }
        Ok(())
      },
      Self::Ambiguous {
        text,
        matches,
        expressions,
      } => {
        write!(f, "ambiguous step: \"{text}\" matched {} definitions:", matches.len())?;
        for (i, (loc, expr)) in matches.iter().zip(expressions.iter()).enumerate() {
          write!(f, "\n  {}. {} ({})", i + 1, expr, loc)?;
        }
        Ok(())
      },
      Self::ParamParse {
        step_text,
        expression,
        message,
      } => write!(
        f,
        "parameter parse error for step \"{step_text}\" matching \"{expression}\": {message}"
      ),
    }
  }
}

impl std::error::Error for MatchError {}

// ── Inventory registration type ──

/// What the proc macros submit via `inventory::submit!`.
pub struct StepRegistration {
  pub kind: StepKind,
  pub expression: &'static str,
  pub handler_factory: fn() -> StepHandler,
  pub file: &'static str,
  pub line: u32,
  /// When true, `expression` is a raw regex pattern instead of a cucumber expression.
  pub is_regex: bool,
}

inventory::collect!(StepRegistration);

/// Convenience macro for submitting step registrations from proc macro expansion.
#[macro_export]
macro_rules! submit_step {
  ($name:ident, $kind:expr, $expr:expr, $handler:ident,) => {
    ferridriver_bdd::inventory::submit! {
      ferridriver_bdd::step::StepRegistration {
        kind: $kind,
        expression: $expr,
        handler_factory: $handler,
        file: file!(),
        line: line!(),
        is_regex: false,
      }
    }
  };
  ($name:ident, $kind:expr, $expr:expr, $handler:ident, regex = $is_regex:expr,) => {
    ferridriver_bdd::inventory::submit! {
      ferridriver_bdd::step::StepRegistration {
        kind: $kind,
        expression: $expr,
        handler_factory: $handler,
        file: file!(),
        line: line!(),
        is_regex: $is_regex,
      }
    }
  };
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn step_error_skipped_and_pending_predicates() {
    let pending = StepError::pending("not implemented");
    assert!(pending.is_pending());
    assert!(!pending.is_skipped());

    let skipped = StepError::skipped("not supported on webkit");
    assert!(skipped.is_skipped());
    assert!(!skipped.is_pending());
    assert_eq!(skipped.to_string(), "not supported on webkit");
  }

  #[test]
  fn step_error_diff_omits_empty_actual_line() {
    let single_diff = StepError::mismatch("assertion failed", "- expected\n+ received", "");
    let formatted = single_diff.to_string();
    assert!(formatted.contains("- expected\n+ received"), "got: {formatted}");
    assert!(!formatted.contains("actual:"), "empty actual line leaked: {formatted}");

    let pair_diff = StepError::mismatch("mismatch", "200", "404");
    let pair_fmt = pair_diff.to_string();
    assert!(pair_fmt.contains("expected: 200") && pair_fmt.contains("actual:   404"));
  }

  #[test]
  fn step_location_supports_static_and_owned_paths() {
    let borrowed = StepLocation::new("steps/login.rs", 42);
    assert!(matches!(borrowed.file, Cow::Borrowed("steps/login.rs")));
    assert_eq!(borrowed.to_string(), "steps/login.rs:42");

    let owned = StepLocation::new(String::from("steps/login.ts"), 17);
    assert!(matches!(owned.file, Cow::Owned(_)));
    assert_eq!(owned.to_string(), "steps/login.ts:17");
  }

  #[test]
  fn from_step_param_conversions() {
    assert_eq!(
      String::from_step_param(Some(&StepParam::String("hi".into())), 0).unwrap(),
      "hi"
    );
    assert_eq!(i64::from_step_param(Some(&StepParam::Int(-42)), 0).unwrap(), -42);
    assert_eq!(i32::from_step_param(Some(&StepParam::Int(123)), 0).unwrap(), 123);
    assert_eq!(u64::from_step_param(Some(&StepParam::Int(7)), 0).unwrap(), 7);
    assert!(u64::from_step_param(Some(&StepParam::Int(-1)), 0).is_err());
    assert_eq!(u32::from_step_param(Some(&StepParam::Int(9)), 0).unwrap(), 9);
    assert_eq!(usize::from_step_param(Some(&StepParam::Int(11)), 0).unwrap(), 11);
    assert!((f64::from_step_param(Some(&StepParam::Float(3.5)), 0).unwrap() - 3.5).abs() < f64::EPSILON);
    assert!((f32::from_step_param(Some(&StepParam::Float(1.25)), 0).unwrap() - 1.25).abs() < f32::EPSILON);
    assert!(bool::from_step_param(Some(&StepParam::Word("true".into())), 0).unwrap());
    assert!(!bool::from_step_param(Some(&StepParam::Word("false".into())), 0).unwrap());
    assert!(bool::from_step_param(Some(&StepParam::Word("maybe".into())), 0).is_err());

    assert_eq!(
      Option::<String>::from_step_param(Some(&StepParam::Absent), 0).unwrap(),
      None
    );
    assert_eq!(Option::<String>::from_step_param(None, 0).unwrap(), None);
    assert_eq!(
      Option::<String>::from_step_param(Some(&StepParam::Word("ok".into())), 0).unwrap(),
      Some("ok".into())
    );
    assert_eq!(
      Option::<i64>::from_step_param(Some(&StepParam::Absent), 0).unwrap(),
      None
    );
    assert_eq!(
      Option::<i64>::from_step_param(Some(&StepParam::Int(5)), 0).unwrap(),
      Some(5)
    );
    assert_eq!(Option::<f64>::from_step_param(None, 0).unwrap(), None);
    assert_eq!(
      Option::<f64>::from_step_param(Some(&StepParam::Float(2.5)), 0).unwrap(),
      Some(2.5)
    );
  }
}
