//! Value matchers (Jest-compatible), asymmetric matchers, and web-first
//! browser matchers for ferridriver's `expect()` API.
//!
//! All core value/asymmetric/live/soft/extend matchers are re-exported
//! directly from [`ferrijs_expect`] so `ferrijs` and `ferridriver` share a
//! single implementation. This crate layers browser-specific web-first
//! matchers (`locator`, `page`, `api_response`) and trace-integrated polling
//! on top.

pub mod api_response;
mod bags;
pub mod builder;
mod expected;
pub mod locator;
mod matcher_call;
pub mod page;
#[cfg(feature = "audit")]
mod page_audit;
pub mod poll;
mod web;

pub use ferrijs_expect::{
  ASYM_TAG_KEY, AssertionFailure, Asymmetric, BUILTIN_MATCHER_NAMES, CallerLocation, CustomAsymmetric, EqualityMode,
  Evaluator, ExpectConfigure, ExpectFn, ExpectLive, ExpectMeta, ExpectValue, JsType, LiveError, LiveValue,
  MatcherContext, MatcherInputError, MatcherResult, MatcherSet, NO_MESSAGE, PatternError, PromiseMismatch, PromiseMode,
  PropSegment, Setting, Shape, SoftSink, StringOrRegex, ThrowMatcher, ThrownError, TypeTag, ValueMatcher, absorb,
  absorb_result, asymmetric, compile_js_regex, deep_equal, deep_equal_with, default_failure, diff, equality, equals,
  expect_fn, expect_live, expect_value, extend, finalize, invalid_result_message, is_builtin_matcher, js_regex_source,
  json_diff, match_object, match_object_with, matcher, normalize_white_space, not_a_matcher_message, pattern,
  pretty_json, promise_failure, run_value_matcher, shadowed_names, soft, subject, throw, unified_diff, value,
  with_sink,
};

pub use builder::{
  AsSubject, CssPseudo, Expect, ExpectPoll, ToPassOptions, expect, expect_configured, expect_poll, to_pass,
  to_pass_with_options,
};
pub use expected::{ClassOrList, TextList, TextOrList};
pub use matcher_call::{
  AttachedOptions, CheckedOptions, EditableOptions, EnabledOptions, HaveCssOptions, IgnoreCaseOptions,
  InViewportOptions, Matcher, MatcherFuture, TextMatchOptions, VisibleOptions,
};
pub use poll::{
  DEFAULT_EXPECT_TIMEOUT, ExpectContext, MatchError, POLL_INTERVALS, current_expect_config, default_expect_timeout,
  poll_traced, poll_until, set_default_expect_timeout, with_expect_config,
};
