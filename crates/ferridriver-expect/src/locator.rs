//! Locator web-first matchers — single source of truth shared by the
//! test runner (`ferridriver-test`) and the `QuickJS` binding
//! (`ferridriver-script`). Screenshot / aria-snapshot / value-snapshot
//! matchers stay in `ferridriver-test` because they pull in image and
//! aria-YAML infrastructure that does not belong in this lightweight
//! crate.
//!
//! Each matcher is Playwright's `matchers.ts` entry: it names the
//! expression the page's engine judges and how a failure prints. The
//! judging and the retrying are in the `web` module. A matcher returns a
//! [`Matcher`], which fails as [the failure rules](Expect#failures) say
//! when awaited.

use ferridriver::Locator;
use ferridriver::expect::ExpectParams;
use serde::Serialize;

use crate::builder::{AsSubject, Expect};
use crate::expected::{ClassOrList, TextList, TextOrList};
use crate::matcher_call::{
  AttachedOptions, CheckedOptions, EditableOptions, EnabledOptions, HaveCssOptions, IgnoreCaseOptions,
  InViewportOptions, Matcher, TextMatchOptions, VisibleOptions,
};
use crate::value::StringOrRegex;
use crate::web::{Asked, Comparison, Printed, Receiver, Shown};

const NORMALIZED: Comparison = Comparison {
  substring: false,
  normalize: true,
  ignore_case: false,
};

const VERBATIM: Comparison = Comparison {
  substring: false,
  normalize: false,
  ignore_case: false,
};

impl<L: AsSubject<Locator>> Expect<L> {
  fn ask<'a, O: Default + Send + 'a>(&'a self, ask: impl FnOnce(O) -> Asked + Send + 'a) -> Matcher<'a, O> {
    self.try_ask(|options| Ok(ask(options)))
  }

  /// `ask` may refuse its arguments, which fails the assertion at once.
  fn try_ask<'a, O: Default + Send + 'a>(
    &'a self,
    ask: impl FnOnce(O) -> Result<Asked, String> + Send + 'a,
  ) -> Matcher<'a, O> {
    self.web_matcher(Receiver::Locator(self.subject.as_subject()), ask)
  }

  // ── Visibility / State ──

  /// Playwright: `toBeVisible(options?: { visible?, timeout? })`.
  pub fn to_be_visible(&self) -> Matcher<'_, VisibleOptions> {
    self.ask(|options: VisibleOptions| {
      if options.visible == Some(false) {
        Asked::state("toBeVisible", "to.be.hidden", "hidden", "{ visible: false }")
      } else {
        Asked::state("toBeVisible", "to.be.visible", "visible", "")
      }
    })
  }

  /// Playwright: `toBeHidden(options?)`.
  pub fn to_be_hidden(&self) -> Matcher<'_> {
    self.ask(|()| Asked::state("toBeHidden", "to.be.hidden", "hidden", ""))
  }

  /// Playwright: `toBeEnabled(options?: { enabled?, timeout? })`.
  pub fn to_be_enabled(&self) -> Matcher<'_, EnabledOptions> {
    self.ask(|options: EnabledOptions| {
      if options.enabled == Some(false) {
        Asked::state("toBeEnabled", "to.be.disabled", "disabled", "{ enabled: false }")
      } else {
        Asked::state("toBeEnabled", "to.be.enabled", "enabled", "")
      }
    })
  }

  /// Playwright: `toBeDisabled(options?)`.
  pub fn to_be_disabled(&self) -> Matcher<'_> {
    self.ask(|()| Asked::state("toBeDisabled", "to.be.disabled", "disabled", ""))
  }

  /// Playwright: `toBeChecked(options?: { checked?, indeterminate?, timeout? })`.
  /// The engine refuses `indeterminate` together with `checked`.
  pub fn to_be_checked(&self) -> Matcher<'_, CheckedOptions> {
    self.ask(|options: CheckedOptions| {
      let (expected, arg) = if options.indeterminate == Some(true) {
        ("indeterminate", "{ indeterminate: true }")
      } else if options.checked == Some(false) {
        ("unchecked", "{ checked: false }")
      } else {
        ("checked", "")
      };
      let mut asked = Asked::state("toBeChecked", "to.be.checked", expected, arg);
      let mut state = serde_json::Map::new();
      if let Some(checked) = options.checked {
        state.insert("checked".into(), checked.into());
      }
      if let Some(indeterminate) = options.indeterminate {
        state.insert("indeterminate".into(), indeterminate.into());
      }
      asked.params.expected_value = Some(state.into());
      asked
    })
  }

  /// Playwright: `toBeEditable(options?: { editable?, timeout? })`.
  /// `editable: false` is `to.be.readonly`, which the engine judges as
  /// "not editable", so a disabled input satisfies it too.
  pub fn to_be_editable(&self) -> Matcher<'_, EditableOptions> {
    self.ask(|options: EditableOptions| {
      if options.editable == Some(false) {
        Asked::state("toBeEditable", "to.be.readonly", "readOnly", "{ editable: false }")
      } else {
        Asked::state("toBeEditable", "to.be.editable", "editable", "")
      }
    })
  }

  /// ferridriver-only: `to_be_editable().editable(false)`.
  pub fn to_be_readonly(&self) -> Matcher<'_, EditableOptions> {
    self.to_be_editable().editable(false)
  }

  /// Playwright: `toBeAttached(options?: { attached?, timeout? })`.
  pub fn to_be_attached(&self) -> Matcher<'_, AttachedOptions> {
    self.ask(|options: AttachedOptions| {
      if options.attached == Some(false) {
        Asked::state("toBeAttached", "to.be.detached", "detached", "{ attached: false }")
      } else {
        Asked::state("toBeAttached", "to.be.attached", "attached", "")
      }
    })
  }

  /// Playwright: `toBeEmpty(options?)`.
  pub fn to_be_empty(&self) -> Matcher<'_> {
    self.ask(|()| Asked::state("toBeEmpty", "to.be.empty", "empty", ""))
  }

  /// Playwright: `toBeFocused(options?)`.
  pub fn to_be_focused(&self) -> Matcher<'_> {
    self.ask(|()| Asked::state("toBeFocused", "to.be.focused", "focused", ""))
  }

  /// Playwright: `toBeInViewport(options?: { ratio?, timeout? })`: any part
  /// of the element, or at least `ratio` of it.
  pub fn to_be_in_viewport(&self) -> Matcher<'_, InViewportOptions> {
    self.ask(|options: InViewportOptions| {
      let mut asked = Asked::state("toBeInViewport", "to.be.in.viewport", "in viewport", "");
      asked.params.expected_number = options.ratio;
      asked
    })
  }

  // ── Text / Value ──

  /// Playwright: `toHaveText(expected, options?: { ignoreCase?, useInnerText?, timeout? })`,
  /// compared with whitespace normalized. A list expects as many elements
  /// as it has entries, matched in order.
  pub fn to_have_text(&self, expected: impl Into<TextOrList>) -> Matcher<'_, TextMatchOptions> {
    self.element_text("toHaveText", "to.have.text.array", expected.into(), NORMALIZED)
  }

  /// Playwright: `toContainText(expected, options?: { ignoreCase?, useInnerText?, timeout? })`.
  /// The entries of a list appear, each as a substring, in order among the
  /// elements.
  pub fn to_contain_text(&self, expected: impl Into<TextOrList>) -> Matcher<'_, TextMatchOptions> {
    let how = Comparison {
      substring: true,
      ..NORMALIZED
    };
    self.element_text("toContainText", "to.contain.text.array", expected.into(), how)
  }

  fn element_text(
    &self,
    method: &'static str,
    list_expression: &'static str,
    expected: TextOrList,
    how: Comparison,
  ) -> Matcher<'_, TextMatchOptions> {
    self.ask(move |options: TextMatchOptions| {
      let how = Comparison {
        ignore_case: options.ignore_case,
        ..how
      };
      let mut asked = match expected {
        TextOrList::One(text) => Asked::text(method, "to.have.text", text, how),
        TextOrList::List(texts) => Asked::texts(method, list_expression, texts, how),
      };
      asked.params.use_inner_text = options.use_inner_text.then_some(true);
      asked
    })
  }

  /// Playwright: `toHaveValue(value, options?)`.
  pub fn to_have_value(&self, expected: impl Into<StringOrRegex>) -> Matcher<'_> {
    let expected = expected.into();
    self.ask(|()| Asked::text("toHaveValue", "to.have.value", expected, VERBATIM))
  }

  /// Playwright: `toHaveValues(values: (string | RegExp)[], options?)` on a
  /// `<select multiple>`.
  pub fn to_have_values(&self, expected: impl Into<TextList>) -> Matcher<'_> {
    let TextList(expected) = expected.into();
    self.ask(|()| Asked::texts("toHaveValues", "to.have.values", expected, VERBATIM))
  }

  // ── Attributes ──

  /// Playwright: `toHaveAttribute(name, value, options?: { ignoreCase?, timeout? })`.
  pub fn to_have_attribute(&self, name: &str, value: impl Into<StringOrRegex>) -> Matcher<'_, IgnoreCaseOptions> {
    let (name, value) = (name.to_owned(), value.into());
    self.ask(|options: IgnoreCaseOptions| {
      let how = Comparison {
        ignore_case: options.ignore_case,
        ..VERBATIM
      };
      Asked::text("toHaveAttribute", "to.have.attribute.value", value, how).arg(name)
    })
  }

  /// Playwright: `toHaveAttribute(name, options?)`, the presence check.
  pub fn to_have_attribute_exists(&self, name: &str) -> Matcher<'_> {
    let name = name.to_owned();
    self.ask(|()| Asked::state("toHaveAttribute", "to.have.attribute", "have attribute", "").arg(name))
  }

  /// Playwright: `toHaveClass(expected, options?)`: the whole `class`
  /// attribute, or with a list one per element.
  pub fn to_have_class(&self, expected: impl Into<TextOrList>) -> Matcher<'_> {
    let expected = expected.into();
    self.ask(|()| match expected {
      TextOrList::One(class) => Asked::text("toHaveClass", "to.have.class", class, VERBATIM),
      TextOrList::List(classes) => Asked::texts("toHaveClass", "to.have.class.array", classes, VERBATIM),
    })
  }

  /// Playwright: `toContainClass(expected, options?)`: every class in the
  /// space-separated `expected`, or with a list one such set per element.
  pub fn to_contain_class(&self, expected: impl Into<ClassOrList>) -> Matcher<'_> {
    let expected = expected.into();
    self.ask(|()| match expected {
      ClassOrList::One(classes) => Asked::text("toContainClass", "to.contain.class", classes.into(), VERBATIM),
      ClassOrList::List(sets) => {
        let sets = sets.into_iter().map(Into::into).collect();
        Asked::texts("toContainClass", "to.contain.class.array", sets, VERBATIM)
      },
    })
  }

  /// Playwright: `toHaveCSS(name, value, options?: { pseudo?, timeout? })`,
  /// on the computed style.
  pub fn to_have_css(&self, property: &str, value: impl Into<StringOrRegex>) -> Matcher<'_, HaveCssOptions> {
    let (property, value) = (property.to_owned(), value.into());
    self.ask(|options: HaveCssOptions| {
      let mut asked = Asked::text("toHaveCSS", "to.have.css", value, VERBATIM).arg(property);
      asked.params.pseudo = options.pseudo.map(|pseudo| pseudo.as_str().to_owned());
      asked
    })
  }

  /// Playwright: `toHaveId(id, options?)`.
  pub fn to_have_id(&self, expected: impl Into<StringOrRegex>) -> Matcher<'_> {
    let expected = expected.into();
    self.ask(|()| Asked::text("toHaveId", "to.have.id", expected, VERBATIM))
  }

  /// Playwright: `toHaveRole(role: string, options?)`. The role is a
  /// string; a pattern is refused as upstream refuses it.
  pub fn to_have_role(&self, expected: impl Into<StringOrRegex>) -> Matcher<'_> {
    let expected = expected.into();
    self.try_ask(|()| {
      if matches!(expected, StringOrRegex::Regex { .. }) {
        return Err("\"role\" argument in toHaveRole must be a string".to_owned());
      }
      Ok(Asked::text("toHaveRole", "to.have.role", expected, VERBATIM))
    })
  }

  /// Playwright: `toHaveAccessibleName(name, options?: { ignoreCase?, timeout? })`.
  pub fn to_have_accessible_name(&self, expected: impl Into<StringOrRegex>) -> Matcher<'_, IgnoreCaseOptions> {
    self.accessible("toHaveAccessibleName", "to.have.accessible.name", expected.into())
  }

  /// Playwright: `toHaveAccessibleDescription(description, options?: { ignoreCase?, timeout? })`.
  pub fn to_have_accessible_description(&self, expected: impl Into<StringOrRegex>) -> Matcher<'_, IgnoreCaseOptions> {
    self.accessible(
      "toHaveAccessibleDescription",
      "to.have.accessible.description",
      expected.into(),
    )
  }

  /// Playwright: `toHaveAccessibleErrorMessage(message, options?: { ignoreCase?, timeout? })`.
  pub fn to_have_accessible_error_message(&self, expected: impl Into<StringOrRegex>) -> Matcher<'_, IgnoreCaseOptions> {
    self.accessible(
      "toHaveAccessibleErrorMessage",
      "to.have.accessible.error.message",
      expected.into(),
    )
  }

  fn accessible(
    &self,
    method: &'static str,
    expression: &'static str,
    expected: StringOrRegex,
  ) -> Matcher<'_, IgnoreCaseOptions> {
    self.ask(move |options: IgnoreCaseOptions| {
      let how = Comparison {
        ignore_case: options.ignore_case,
        ..NORMALIZED
      };
      Asked::text(method, expression, expected, how)
    })
  }

  /// Playwright: `toHaveJSProperty(name, value, options?)`. A dotted name
  /// walks into nested objects; `value` is anything serde can write.
  pub fn to_have_js_property(&self, name: &str, value: impl Serialize) -> Matcher<'_> {
    let name = name.to_owned();
    let value = serde_json::to_value(value);
    self.try_ask(|()| {
      let value = value.map_err(|error| format!("toHaveJSProperty: the expected value is not JSON: {error}"))?;
      let mut params = ExpectParams::new("to.have.property", false);
      params.expected_value = Some(value.clone());
      let asked = Asked {
        method: "toHaveJSProperty",
        params,
        printed: Printed::Equal(Shown::Json(value)),
      };
      Ok(asked.arg(name))
    })
  }

  // ── Count ──

  /// Playwright: `toHaveCount(count, options?)`.
  pub fn to_have_count(&self, expected: usize) -> Matcher<'_> {
    self.ask(move |()| {
      let expected = f64::from(u32::try_from(expected).unwrap_or(u32::MAX));
      let mut params = ExpectParams::new("to.have.count", false);
      params.expected_number = Some(expected);
      Asked {
        method: "toHaveCount",
        params,
        printed: Printed::Equal(Shown::Number(expected)),
      }
    })
  }
}
