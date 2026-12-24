//! What a web-first matcher returns: an assertion that runs when awaited,
//! so its options chain as setters, the way [`ferridriver::Action`] does
//! for an operation:
//!
//! ```ignore
//! expect(&button).to_be_visible().await?;
//! expect(&title).to_have_text("hi").ignore_case(true).timeout(5_000).await?;
//! ```

use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::time::Duration;

use ferridriver::accessibility::{AccessibilityImpact, AccessibilityOptions};

use crate::AssertionFailure;
use crate::builder::CssPseudo;

/// The boxed future of an awaited [`Matcher`].
pub type MatcherFuture<'a, E = AssertionFailure> = Pin<Box<dyn Future<Output = Result<(), E>> + Send + 'a>>;

/// An assertion with option bag `O`, judged when awaited. Fails with `E`.
#[must_use = "an assertion checks nothing until it is awaited"]
pub struct Matcher<'a, O = (), E = AssertionFailure> {
  options: O,
  timeout: Option<Duration>,
  run: Box<dyn FnOnce(O, Option<Duration>) -> MatcherFuture<'a, E> + Send + 'a>,
}

impl<'a, O: Default, E> Matcher<'a, O, E> {
  /// An assertion that runs `run` with the options set until it is awaited
  /// and the timeout, when the call set one of its own.
  pub fn new(run: impl FnOnce(O, Option<Duration>) -> MatcherFuture<'a, E> + Send + 'a) -> Self {
    Self {
      options: O::default(),
      timeout: None,
      run: Box::new(run),
    }
  }
}

impl<O, E> Matcher<'_, O, E> {
  /// How long this assertion may take (milliseconds or [`Duration`]), in
  /// place of [`crate::Expect::timeout`] and the configured default.
  pub fn timeout(mut self, timeout: impl Into<ferridriver::options::TimeoutMs>) -> Self {
    self.timeout = Some(Duration::from_millis(timeout.into().0));
    self
  }

  /// Change the option bag. Setters of options defined in other crates
  /// build on this.
  pub fn with(mut self, change: impl FnOnce(&mut O)) -> Self {
    change(&mut self.options);
    self
  }

  /// Replace the whole option bag.
  pub fn options(mut self, options: O) -> Self {
    self.options = options;
    self
  }
}

impl<'a, O, E> IntoFuture for Matcher<'a, O, E> {
  type Output = Result<(), E>;
  type IntoFuture = MatcherFuture<'a, E>;

  fn into_future(self) -> Self::IntoFuture {
    (self.run)(self.options, self.timeout)
  }
}

/// Playwright's `toBeVisible({ visible? })`.
#[derive(Debug, Clone, Copy, Default)]
pub struct VisibleOptions {
  /// `false` asserts hidden.
  pub visible: Option<bool>,
}

/// Playwright's `toBeEnabled({ enabled? })`.
#[derive(Debug, Clone, Copy, Default)]
pub struct EnabledOptions {
  /// `false` asserts disabled.
  pub enabled: Option<bool>,
}

/// Playwright's `toBeEditable({ editable? })`.
#[derive(Debug, Clone, Copy, Default)]
pub struct EditableOptions {
  /// `false` asserts read-only.
  pub editable: Option<bool>,
}

/// Playwright's `toBeAttached({ attached? })`.
#[derive(Debug, Clone, Copy, Default)]
pub struct AttachedOptions {
  /// `false` asserts detached.
  pub attached: Option<bool>,
}

/// Playwright's `toBeChecked({ checked?, indeterminate? })`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CheckedOptions {
  /// `false` asserts unchecked.
  pub checked: Option<bool>,
  /// Asserts the mixed state; cannot be combined with `checked`.
  pub indeterminate: Option<bool>,
}

/// Playwright's `toBeInViewport({ ratio? })`.
#[derive(Debug, Clone, Default)]
pub struct InViewportOptions {
  /// Required intersection ratio in `[0, 1]`. `None` accepts any
  /// non-zero overlap (Playwright default).
  pub ratio: Option<f64>,
}

/// Playwright's `toHaveText` / `toContainText` `{ ignoreCase?, useInnerText? }`.
#[derive(Debug, Clone, Copy, Default)]
pub struct TextMatchOptions {
  pub ignore_case: bool,
  pub use_inner_text: bool,
}

/// `{ ignoreCase? }` of the attribute, accessible name, description and
/// error message, and URL matchers.
#[derive(Debug, Clone, Copy, Default)]
pub struct IgnoreCaseOptions {
  pub ignore_case: bool,
}

/// Playwright's `toHaveCSS({ pseudo? })`.
#[derive(Debug, Clone, Default)]
pub struct HaveCssOptions {
  /// Pseudo-element to read computed styles from.
  pub pseudo: Option<CssPseudo>,
}

macro_rules! matcher_setters {
  ($($options:ty { $($(#[$doc:meta])* $name:ident($value:ident: $ty:ty) = $stored:expr;)+ })+) => {
    $(impl<E> Matcher<'_, $options, E> {
      $($(#[$doc])* pub fn $name(mut self, $value: $ty) -> Self {
        self.options.$name = $stored;
        self
      })+
    })+
  };
}

matcher_setters! {
  VisibleOptions {
    /// `false` asserts hidden.
    visible(value: bool) = Some(value);
  }
  EnabledOptions {
    /// `false` asserts disabled.
    enabled(value: bool) = Some(value);
  }
  EditableOptions {
    /// `false` asserts read-only.
    editable(value: bool) = Some(value);
  }
  AttachedOptions {
    /// `false` asserts detached.
    attached(value: bool) = Some(value);
  }
  CheckedOptions {
    /// `false` asserts unchecked.
    checked(value: bool) = Some(value);
    /// Assert the mixed state, which cannot be combined with `checked`.
    indeterminate(value: bool) = Some(value);
  }
  InViewportOptions {
    /// How much of the element has to be in the viewport, in `[0, 1]`.
    ratio(value: f64) = Some(value);
  }
  TextMatchOptions {
    /// Compare without regard to case; wins over a pattern's own flag.
    ignore_case(value: bool) = value;
    /// Read `innerText` rather than `textContent`.
    use_inner_text(value: bool) = value;
  }
  IgnoreCaseOptions {
    /// Compare without regard to case; wins over a pattern's own flag.
    ignore_case(value: bool) = value;
  }
  HaveCssOptions {
    /// Read the style of a pseudo-element.
    pseudo(value: CssPseudo) = Some(value);
  }
  AccessibilityOptions {
    /// Audit only these CSS selectors.
    include(value: impl IntoIterator<Item = impl Into<String>>) = value.into_iter().map(Into::into).collect();
    /// Leave these subtrees out.
    exclude(value: impl IntoIterator<Item = impl Into<String>>) = value.into_iter().map(Into::into).collect();
    /// Run only rules with these tags, such as `wcag2a`.
    tags(value: impl IntoIterator<Item = impl Into<String>>) = value.into_iter().map(Into::into).collect();
    /// Turn these axe-core rules off.
    disable_rules(value: impl IntoIterator<Item = impl Into<String>>) = value.into_iter().map(Into::into).collect();
    /// Pass over violations below this impact.
    min_impact(value: impl Into<AccessibilityImpact>) = Some(value.into());
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// What reaches the judge, read back through its failure message.
  fn judged<O: Default + std::fmt::Debug + Send + 'static>() -> Matcher<'static, O, String> {
    Matcher::new(|options: O, timeout| Box::pin(async move { Err(format!("{options:?} {timeout:?}")) }))
  }

  #[tokio::test]
  async fn setters_reach_the_judge_and_defaults_stay_unset() {
    let plain = judged::<TextMatchOptions>().await.unwrap_err();
    assert_eq!(
      plain,
      "TextMatchOptions { ignore_case: false, use_inner_text: false } None"
    );
    let set = judged::<TextMatchOptions>()
      .ignore_case(true)
      .timeout(5_000)
      .await
      .unwrap_err();
    assert_eq!(
      set,
      "TextMatchOptions { ignore_case: true, use_inner_text: false } Some(5s)"
    );
  }

  #[tokio::test]
  async fn an_option_bag_replaces_what_was_chained_before_it() {
    let bag = CheckedOptions {
      indeterminate: Some(true),
      ..CheckedOptions::default()
    };
    let text = judged::<CheckedOptions>()
      .checked(false)
      .options(bag)
      .await
      .unwrap_err();
    assert!(text.contains("checked: None, indeterminate: Some(true)"), "{text}");
  }
}
