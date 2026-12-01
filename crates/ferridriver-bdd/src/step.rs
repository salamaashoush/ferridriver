//! Step definition types: `StepDef`, `StepParam`, `StepHandler`, `StepMatch`.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use regex::Regex;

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
  Word(String),
  Custom {
    type_name: String,
    value: String,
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
      Self::String(s) | Self::Word(s) => s.clone(),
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
      Self::String(s) | Self::Word(s) => s.parse().ok(),
      Self::Float(f) => Some(float_to_int(*f)),
      Self::Custom { value, .. } => value.parse().ok(),
      Self::Absent => None,
    }
  }

  #[must_use]
  pub fn as_float(&self) -> Option<f64> {
    match self {
      Self::Float(f) => Some(*f),
      Self::Int(i) => Some(int_to_float(*i)),
      Self::String(s) | Self::Word(s) => s.parse().ok(),
      Self::Custom { value, .. } => value.parse().ok(),
      Self::Absent => None,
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
#[derive(Debug, Clone)]
pub struct StepError {
  pub message: String,
  pub diff: Option<(String, String)>,
  /// When true, the step is not yet implemented (pending) rather than broken.
  pub pending: bool,
}

impl StepError {
  /// Create a pending step error (step not yet implemented).
  pub fn pending(message: impl Into<String>) -> Self {
    Self {
      message: message.into(),
      diff: None,
      pending: true,
    }
  }

  /// Wrap a [`ferridriver::FerriError`] with a contextual prefix while
  /// keeping the Playwright-style class name visible (`TimeoutError:` /
  /// `TargetClosedError:`). Identical convention to
  /// [`ferridriver_test::TestFailure::wrap`].
  #[must_use]
  pub fn wrap(prefix: impl std::fmt::Display, err: &ferridriver::FerriError) -> Self {
    Self {
      message: format!("{prefix}: {}", err.display_named()),
      diff: None,
      pending: false,
    }
  }
}

impl From<ferridriver::FerriError> for StepError {
  fn from(err: ferridriver::FerriError) -> Self {
    Self {
      message: err.display_named(),
      diff: None,
      pending: false,
    }
  }
}

impl From<ferridriver_expect::AssertionFailure> for StepError {
  fn from(err: ferridriver_expect::AssertionFailure) -> Self {
    Self {
      message: err.message,
      diff: err.diff.map(|d| (d, String::new())),
      pending: false,
    }
  }
}

impl fmt::Display for StepError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}", self.message)?;
    if let Some((expected, actual)) = &self.diff {
      write!(f, "\n  expected: {expected}\n  actual:   {actual}")?;
    }
    Ok(())
  }
}

impl std::error::Error for StepError {}

impl From<String> for StepError {
  fn from(message: String) -> Self {
    Self {
      message,
      diff: None,
      pending: false,
    }
  }
}

impl From<&str> for StepError {
  fn from(message: &str) -> Self {
    Self {
      message: message.to_string(),
      diff: None,
      pending: false,
    }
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
#[derive(Debug, Clone)]
pub struct StepLocation {
  pub file: &'static str,
  pub line: u32,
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
  /// Compiled regex from the cucumber expression.
  pub regex: Regex,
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

/// Error when no step definition matches, or multiple definitions match.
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
