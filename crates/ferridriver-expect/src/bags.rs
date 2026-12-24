//! The option-bag form of the matchers, for the `QuickJS` bindings, which
//! hold their options parsed. Rust callers chain setters instead.

use ferridriver::{Locator, Page};

use crate::builder::{AsSubject, Expect};
use crate::matcher_call::{
  AttachedOptions, CheckedOptions, EditableOptions, EnabledOptions, HaveCssOptions, IgnoreCaseOptions,
  InViewportOptions, Matcher, TextMatchOptions, VisibleOptions,
};
use crate::value::StringOrRegex;

#[doc(hidden)]
impl<L: AsSubject<Locator>> Expect<L> {
  pub fn to_be_visible_with(&self, visible: bool) -> Matcher<'_, VisibleOptions> {
    self.to_be_visible().visible(visible)
  }

  pub fn to_be_enabled_with(&self, enabled: bool) -> Matcher<'_, EnabledOptions> {
    self.to_be_enabled().enabled(enabled)
  }

  pub fn to_be_checked_with(&self, options: CheckedOptions) -> Matcher<'_, CheckedOptions> {
    self.to_be_checked().options(options)
  }

  pub fn to_be_editable_with(&self, editable: bool) -> Matcher<'_, EditableOptions> {
    self.to_be_editable().editable(editable)
  }

  pub fn to_be_attached_with(&self, attached: bool) -> Matcher<'_, AttachedOptions> {
    self.to_be_attached().attached(attached)
  }

  pub fn to_be_in_viewport_with(&self, options: InViewportOptions) -> Matcher<'_, InViewportOptions> {
    self.to_be_in_viewport().options(options)
  }

  pub fn to_have_text_with(&self, expected: StringOrRegex, options: TextMatchOptions) -> Matcher<'_, TextMatchOptions> {
    self.to_have_text(expected).options(options)
  }

  pub fn to_contain_text_with(
    &self,
    expected: StringOrRegex,
    options: TextMatchOptions,
  ) -> Matcher<'_, TextMatchOptions> {
    self.to_contain_text(expected).options(options)
  }

  pub fn to_have_text_array_with(
    &self,
    expected: &[StringOrRegex],
    options: TextMatchOptions,
  ) -> Matcher<'_, TextMatchOptions> {
    self.to_have_text(expected).options(options)
  }

  pub fn to_contain_text_array_with(
    &self,
    expected: &[StringOrRegex],
    options: TextMatchOptions,
  ) -> Matcher<'_, TextMatchOptions> {
    self.to_contain_text(expected).options(options)
  }

  pub fn to_have_attribute_with(
    &self,
    name: &str,
    value: StringOrRegex,
    ignore_case: bool,
  ) -> Matcher<'_, IgnoreCaseOptions> {
    self.to_have_attribute(name, value).ignore_case(ignore_case)
  }

  pub fn to_have_class_array(&self, expected: &[StringOrRegex]) -> Matcher<'_> {
    self.to_have_class(expected)
  }

  pub fn to_contain_class_array(&self, expected: &[String]) -> Matcher<'_> {
    self.to_contain_class(expected)
  }

  pub fn to_have_css_with(
    &self,
    property: &str,
    value: StringOrRegex,
    options: HaveCssOptions,
  ) -> Matcher<'_, HaveCssOptions> {
    self.to_have_css(property, value).options(options)
  }

  pub fn to_have_accessible_name_with(
    &self,
    expected: StringOrRegex,
    ignore_case: bool,
  ) -> Matcher<'_, IgnoreCaseOptions> {
    self.to_have_accessible_name(expected).ignore_case(ignore_case)
  }

  pub fn to_have_accessible_description_with(
    &self,
    expected: StringOrRegex,
    ignore_case: bool,
  ) -> Matcher<'_, IgnoreCaseOptions> {
    self.to_have_accessible_description(expected).ignore_case(ignore_case)
  }

  pub fn to_have_accessible_error_message_with(
    &self,
    expected: StringOrRegex,
    ignore_case: bool,
  ) -> Matcher<'_, IgnoreCaseOptions> {
    self.to_have_accessible_error_message(expected).ignore_case(ignore_case)
  }
}

#[doc(hidden)]
impl<P: AsSubject<Page>> Expect<P> {
  pub fn to_have_url_with(&self, expected: StringOrRegex, ignore_case: bool) -> Matcher<'_, IgnoreCaseOptions> {
    self.to_have_url(expected).ignore_case(ignore_case)
  }
}
