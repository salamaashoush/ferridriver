//! Browser web-first, snapshot, and `APIResponse` matchers installed on
//! `ferrijs_testjs::expect_api::ExpectJs`'s prototype.
//!
//! Every value matcher (`toBe`, `toEqual`, `toThrow`, `toPass`, asymmetric
//! matchers, `expect.extend`, `expect.poll`, `.resolves`/`.rejects`) is
//! owned by `ferrijs-testjs`. This module layers only ferridriver's browser
//! matchers on top.

use ferridriver_expect::{AssertionFailure, StringOrRegex};
use ferrijs_testjs::expect_api::{CallStack, ExpectJs};
use rquickjs::function::{Opt, This};
use rquickjs::prelude::Async;
use rquickjs::{Class, Ctx, Function, Object, Value};
use serde_json::Value as JsonValue;

use crate::bindings::CallSite;
use crate::bindings::convert::{serde_from_js, type_error};
use crate::bindings::http_client::HttpResponseJs;
use crate::bindings::locator::LocatorJs;
use crate::bindings::page::PageJs;

use super::{
  WebExpectState, api_response_target, bool_field, f64_field, is_string_or_regex, locator_target, mask_selectors,
  page_target, parse_string_or_regex_array, snapshot_failure, snapshot_name_and_options, snapshot_target,
  text_match_options, unsupported_snapshot_subject, web_opts_obj as opts_obj,
  web_parse_string_or_regex as parse_string_or_regex, web_u64_field as u64_field,
};

fn set_fn<'js, P, F>(ctx: &Ctx<'js>, proto: &Object<'js>, name: &'static str, f: F) -> rquickjs::Result<()>
where
  F: rquickjs::function::IntoJsFunc<'js, P> + 'js,
{
  let func = Function::new(ctx.clone(), f)?;
  func.set_name(name)?;
  proto.set(name, func)?;
  Ok(())
}

/// Install all ferridriver browser web-first, snapshot, and `APIResponse`
/// matchers onto `Expect.prototype`.
pub(super) fn install_web_matchers<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> rquickjs::Result<()> {
  install_locator_state_matchers(ctx, proto)?;
  install_locator_content_matchers(ctx, proto)?;
  install_page_and_api_matchers(ctx, proto)?;
  install_snapshot_matchers(ctx, proto)?;
  Ok(())
}

/// Installs `$name(...$arg, options?)` on `$proto`: a matcher that waits for `$target` of the
/// expectation to pass. `$given` reads the arguments and the options before the subject is looked
/// at, and `$check` is awaited with what it gave.
macro_rules! web_matcher {
  (
    $install:ident, $proto:ident, $target:ident,
    $name:literal($($arg:ident: $ty:ty),*),
    |$ctx:ident, $options:ident| $given:expr,
    |$web:ident, $read:pat_param| $check:expr $(,)?
  ) => {
    set_fn(
      $install,
      $proto,
      $name,
      Async(
        |this: This<Class<'js, ExpectJs>>,
         call_site: CallSite,
         call_stack: CallStack,
         ctx: Ctx<'js>,
         $($arg: $ty,)*
         options: Opt<Value<'js>>| async move {
          call_site
            .scope(async move {
              let bag = opts_obj(&options);
              let ($ctx, $options) = (&ctx, bag.as_ref());
              let $read = $given;
              let (target, state) = {
                let e = this.0.borrow();
                (
                  $target($ctx, &e, $name)?,
                  WebExpectState::from_expect(&e, $options, &call_stack),
                )
              };
              let $web = state.build(&target);
              $check.await.or_else(|e| state.fail($ctx, e))
            })
            .await
        },
      ),
    )?;
  };
}

/// `toBeHidden(options?)`: nothing but whether the element is so.
macro_rules! state_matcher {
  ($ctx:ident, $proto:ident, $name:literal, $method:ident) => {
    web_matcher!($ctx, $proto, locator_target, $name(), |_ctx, _options| (), |web, ()| {
      web.$method()
    });
  };
}

/// `toBeVisible({ visible? })`: the option of the matcher's own name asks for the opposite.
macro_rules! flag_matcher {
  ($ctx:ident, $proto:ident, $name:literal, $method:ident, $flag:ident) => {
    web_matcher!(
      $ctx,
      $proto,
      locator_target,
      $name(),
      |_ctx, options| bool_field(options, stringify!($flag)).unwrap_or(true),
      |web, wanted| web.$method().$flag(wanted),
    );
  };
}

/// `toHaveId(expected, options?)`: one string or regular expression.
macro_rules! text_matcher {
  ($ctx:ident, $proto:ident, $target:ident, $name:literal, $method:ident) => {
    web_matcher!(
      $ctx,
      $proto,
      $target,
      $name(expected: Value<'js>),
      |ctx, _options| parse_string_or_regex(ctx, &expected)?,
      |web, expected| web.$method(expected),
    );
  };
}

/// `toHaveURL(expected, { ignoreCase? })`.
macro_rules! cased_text_matcher {
  ($ctx:ident, $proto:ident, $target:ident, $name:literal, $method:ident) => {
    web_matcher!(
      $ctx,
      $proto,
      $target,
      $name(expected: Value<'js>),
      |ctx, options| (
        parse_string_or_regex(ctx, &expected)?,
        bool_field(options, "ignoreCase").unwrap_or(false),
      ),
      |web, (expected, ignore_case)| web.$method(expected).ignore_case(ignore_case),
    );
  };
}

/// `toHaveText(expected | expected[], { ignoreCase?, useInnerText? })`: an array is a list of
/// elements.
macro_rules! texts_matcher {
  ($ctx:ident, $proto:ident, $name:literal, $method:ident) => {
    web_matcher!(
      $ctx,
      $proto,
      locator_target,
      $name(expected: Value<'js>),
      |ctx, options| (Texts::parse(ctx, &expected)?, text_match_options(options)),
      |web, (expected, how)| async {
        match expected {
          Texts::One(text) => web.$method(text).options(how).await,
          Texts::Each(texts) => web.$method(&texts[..]).options(how).await,
        }
      },
    );
  };
}

/// What a text matcher expects: of the one element, or of each in turn.
enum Texts {
  One(StringOrRegex),
  Each(Vec<StringOrRegex>),
}

impl Texts {
  fn parse<'js>(ctx: &Ctx<'js>, expected: &Value<'js>) -> rquickjs::Result<Self> {
    match parse_string_or_regex_array(ctx, expected)? {
      Some(texts) => Ok(Self::Each(texts)),
      None => parse_string_or_regex(ctx, expected).map(Self::One),
    }
  }
}

/// What `toContainClass` expects: class names, never patterns.
enum Classes {
  One(String),
  Each(Vec<String>),
}

impl Classes {
  fn parse<'js>(ctx: &Ctx<'js>, expected: &Value<'js>) -> rquickjs::Result<Self> {
    let refused = |what: &str| type_error(ctx, format!("\"expected\" argument in toContainClass cannot {what}"));
    let Some(list) = expected.as_array() else {
      let class = expected.as_string().ok_or_else(|| refused("be a RegExp value"))?;
      return class.to_string().map(Self::One);
    };
    let mut classes = Vec::with_capacity(list.len());
    for item in list.iter::<Value<'js>>() {
      let item = item?;
      let class = item.as_string().ok_or_else(|| refused("contain RegExp values"))?;
      classes.push(class.to_string()?);
    }
    Ok(Self::Each(classes))
  }
}

fn css_options<'js>(
  ctx: &Ctx<'js>,
  options: Option<&Object<'js>>,
) -> rquickjs::Result<ferridriver_expect::HaveCssOptions> {
  let pseudo = match options {
    Some(options) => options.get::<_, Option<String>>("pseudo")?,
    None => None,
  };
  let pseudo = pseudo
    .map(|pseudo| pseudo.parse::<ferridriver_expect::CssPseudo>())
    .transpose()
    .map_err(|e| type_error(ctx, e))?;
  Ok(ferridriver_expect::HaveCssOptions { pseudo })
}

fn install_locator_state_matchers<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> rquickjs::Result<()> {
  flag_matcher!(ctx, proto, "toBeVisible", to_be_visible, visible);
  flag_matcher!(ctx, proto, "toBeEnabled", to_be_enabled, enabled);
  flag_matcher!(ctx, proto, "toBeEditable", to_be_editable, editable);
  flag_matcher!(ctx, proto, "toBeAttached", to_be_attached, attached);
  state_matcher!(ctx, proto, "toBeHidden", to_be_hidden);
  state_matcher!(ctx, proto, "toBeDisabled", to_be_disabled);
  state_matcher!(ctx, proto, "toBeEmpty", to_be_empty);
  state_matcher!(ctx, proto, "toBeFocused", to_be_focused);
  web_matcher!(
    ctx,
    proto,
    locator_target,
    "toBeChecked"(),
    |_ctx, options| ferridriver_expect::CheckedOptions {
      checked: bool_field(options, "checked"),
      indeterminate: bool_field(options, "indeterminate"),
    },
    |web, how| web.to_be_checked().options(how),
  );
  web_matcher!(
    ctx,
    proto,
    locator_target,
    "toBeInViewport"(),
    |_ctx, options| ferridriver_expect::InViewportOptions {
      ratio: f64_field(options, "ratio"),
    },
    |web, how| web.to_be_in_viewport().options(how),
  );
  Ok(())
}

fn install_locator_content_matchers<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> rquickjs::Result<()> {
  texts_matcher!(ctx, proto, "toHaveText", to_have_text);
  texts_matcher!(ctx, proto, "toContainText", to_contain_text);
  text_matcher!(ctx, proto, locator_target, "toHaveValue", to_have_value);
  text_matcher!(ctx, proto, locator_target, "toHaveId", to_have_id);
  cased_text_matcher!(
    ctx,
    proto,
    locator_target,
    "toHaveAccessibleName",
    to_have_accessible_name
  );
  cased_text_matcher!(
    ctx,
    proto,
    locator_target,
    "toHaveAccessibleDescription",
    to_have_accessible_description
  );
  cased_text_matcher!(
    ctx,
    proto,
    locator_target,
    "toHaveAccessibleErrorMessage",
    to_have_accessible_error_message
  );
  web_matcher!(
    ctx,
    proto,
    locator_target,
    "toHaveValues"(expected: Vec<Value<'js>>),
    |ctx, _options| expected
      .iter()
      .map(|value| parse_string_or_regex(ctx, value))
      .collect::<rquickjs::Result<Vec<_>>>()?,
    |web, values| web.to_have_values(&values),
  );
  web_matcher!(
    ctx,
    proto,
    locator_target,
    "toHaveCount"(expected: u32),
    |_ctx, _options| (),
    |web, ()| web.to_have_count(expected as usize),
  );
  web_matcher!(
    ctx,
    proto,
    locator_target,
    "toHaveClass"(expected: Value<'js>),
    |ctx, _options| Texts::parse(ctx, &expected)?,
    |web, expected| async {
      match expected {
        Texts::One(class) => web.to_have_class(class).await,
        Texts::Each(classes) => web.to_have_class(&classes[..]).await,
      }
    },
  );
  web_matcher!(
    ctx,
    proto,
    locator_target,
    "toContainClass"(expected: Value<'js>),
    |ctx, _options| Classes::parse(ctx, &expected)?,
    |web, expected| async {
      match expected {
        Classes::One(class) => web.to_contain_class(&class).await,
        Classes::Each(classes) => web.to_contain_class(&classes[..]).await,
      }
    },
  );
  web_matcher!(
    ctx,
    proto,
    locator_target,
    "toHaveCSS"(name: String, expected: Value<'js>),
    |ctx, options| (parse_string_or_regex(ctx, &expected)?, css_options(ctx, options)?),
    |web, (expected, how)| web.to_have_css(&name, expected).options(how),
  );
  web_matcher!(
    ctx,
    proto,
    locator_target,
    "toHaveRole"(expected: String),
    |_ctx, _options| StringOrRegex::String(expected),
    |web, role| web.to_have_role(role),
  );
  web_matcher!(
    ctx,
    proto,
    locator_target,
    "toHaveJSProperty"(name: String, expected: Value<'js>),
    |ctx, _options| serde_from_js::<JsonValue>(ctx, expected)?,
    |web, expected| web.to_have_js_property(&name, expected),
  );
  install_to_have_attribute(ctx, proto)
}

/// `toHaveAttribute(name, options?)` or `(name, value, options?)`: whether the second argument is
/// the value or the options shows only in what it is.
fn install_to_have_attribute<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> rquickjs::Result<()> {
  set_fn(
    ctx,
    proto,
    "toHaveAttribute",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       name: String,
       value: Opt<Value<'js>>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let (expected, opts_val) = match value.0 {
              Some(v) if !v.is_undefined() && !v.is_null() => {
                if is_string_or_regex(&v) {
                  (Some(v), options.0)
                } else {
                  (None, Some(v))
                }
              },
              _ => (None, options.0),
            };
            let o = opts_val.as_ref().and_then(Value::as_object).cloned();
            let ignore_case = bool_field(o.as_ref(), "ignoreCase").unwrap_or(false);
            let parsed_exp = match expected {
              Some(v) => Some(parse_string_or_regex(&ctx, &v)?),
              None => None,
            };
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveAttribute")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            let res = match parsed_exp {
              Some(exp) => {
                state
                  .build(&loc)
                  .to_have_attribute(&name, exp)
                  .ignore_case(ignore_case)
                  .await
              },
              None => state.build(&loc).to_have_attribute_exists(&name).await,
            };
            res.or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )
}

fn install_page_and_api_matchers<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> rquickjs::Result<()> {
  text_matcher!(ctx, proto, page_target, "toHaveTitle", to_have_title);
  cased_text_matcher!(ctx, proto, page_target, "toHaveURL", to_have_url);
  set_fn(
    ctx,
    proto,
    "toBeOK",
    |this: This<Class<'js, ExpectJs>>, ctx: Ctx<'js>| -> rquickjs::Result<()> {
      let e = this.0.borrow();
      let resp = api_response_target(&ctx, &e, "toBeOK")?;
      let mut ex = ferridriver_expect::expect(&resp);
      if e.is_not() {
        ex = ex.not();
      }
      if e.is_soft() {
        ex = ex.soft();
      }
      if let Some(m) = e.message() {
        ex = ex.with_message(m);
      }
      ex.to_be_ok().or_else(|err| e.fail(&ctx, err))
    },
  )?;

  Ok(())
}

#[expect(
  clippy::too_many_lines,
  reason = "registers Playwright snapshot matchers on Expect.prototype"
)]
fn install_snapshot_matchers<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> rquickjs::Result<()> {
  set_fn(
    ctx,
    proto,
    "toMatchSnapshot",
    |this: This<Class<'js, ExpectJs>>,
     call_stack: CallStack,
     ctx: Ctx<'js>,
     name_or_options: Opt<Value<'js>>,
     options: Opt<Value<'js>>|
     -> rquickjs::Result<Value<'js>> {
      let bridge = crate::bindings::test::current_bridge(&ctx, "expect(...).toMatchSnapshot()")?;
      let (name, options) = snapshot_name_and_options(&ctx, name_or_options.0, options.0)?;
      let e = this.0.borrow();
      let (is_not, is_soft) = (e.is_not(), e.is_soft());
      let received = e.subject_value(&ctx)?;
      if let Ok(class) = Class::<LocatorJs>::from_value(&received) {
        let locator = class.borrow().inner_ref().clone();
        let stack = e
          .stack()
          .map(str::to_string)
          .or_else(|| call_stack.as_deref().map(str::to_string));
        drop(e);
        let (promise, resolve, reject) = rquickjs::Promise::new(&ctx)?;
        let task_ctx = ctx.clone();
        ctx.spawn(async move {
          let settled = match locator.text_content().await {
            Ok(text) => bridge
              .match_value_snapshot(
                ferridriver_test::snapshot::SnapshotValue::Text(text.unwrap_or_default()),
                name,
                options,
                is_not,
              )
              .or_else(|m| snapshot_failure(&task_ctx, is_soft, m, stack.as_deref())),
            Err(err) => Err(type_error(
              &task_ctx,
              format!("toMatchSnapshot: reading text content: {err}"),
            )),
          };
          let _ = match settled {
            Ok(()) => resolve.call::<_, ()>(()),
            Err(_) => reject.call::<_, ()>((task_ctx.catch(),)),
          };
        });
        return Ok(promise.into_value());
      }
      if Class::<PageJs>::from_value(&received).is_ok() || Class::<HttpResponseJs>::from_value(&received).is_ok() {
        return Err(unsupported_snapshot_subject(&ctx, "toMatchSnapshot"));
      }
      if received.as_promise().is_some() {
        return Err(type_error(
          &ctx,
          "An unresolved Promise was passed to toMatchSnapshot(), make sure to resolve it by adding await to it.",
        ));
      }
      let received = match received.as_string() {
        Some(text) => ferridriver_test::snapshot::SnapshotValue::Text(text.to_string()?),
        None => ferridriver_test::snapshot::SnapshotValue::Bytes(
          ferrijs::std::node::bytes::value_to_bytes(&ctx, &received, None)
            .map_err(|_| unsupported_snapshot_subject(&ctx, "toMatchSnapshot"))?,
        ),
      };
      bridge
        .match_value_snapshot(received, name, options, is_not)
        .or_else(|m| {
          let stack = e.stack_for_failure(&ctx);
          snapshot_failure(&ctx, is_soft, m, stack.as_deref())
        })?;
      Ok(Value::new_undefined(ctx))
    },
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveScreenshot",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       name_or_options: Opt<Value<'js>>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let bridge = crate::bindings::test::current_bridge(&ctx, "expect(...).toHaveScreenshot()")?;
            let is_name = |v: &Value<'js>| v.as_string().is_some() || v.as_array().is_some();
            let opts_val = match &name_or_options.0 {
              Some(v) if is_name(v) => options.0.clone(),
              Some(v) if v.as_object().is_some() => Some(v.clone()),
              _ => options.0.clone(),
            };
            let (name, mut opts_json) = snapshot_name_and_options(&ctx, name_or_options.0, options.0)?;
            if let Some(obj) = opts_val.as_ref().and_then(Value::as_object)
              && let Some(mask) = mask_selectors(obj)?
            {
              opts_json["mask"] = JsonValue::Array(mask);
            }
            let (target, state) = {
              let e = this.0.borrow();
              (
                snapshot_target(&ctx, &e, "toHaveScreenshot")?,
                WebExpectState::from_expect(&e, None, &call_stack),
              )
            };
            bridge
              .match_screenshot(target, name, opts_json, state.is_not)
              .await
              .or_else(|m| state.fail(&ctx, AssertionFailure::new(m, None).with_soft(state.is_soft)))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toMatchAriaSnapshot",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       written_at: crate::bindings::call_site::WrittenAt,
       ctx: Ctx<'js>,
       expected: Opt<Value<'js>>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let bridge = crate::bindings::test::current_bridge(&ctx, "expect(...).toMatchAriaSnapshot()")?;
            let o = opts_obj(&options);
            let mut timeout_ms = u64_field(o.as_ref(), "timeout");
            let expected = match expected.0 {
              Some(v) if v.as_string().is_some() => ferridriver_test::host::AriaExpectation::Template {
                yaml: v
                  .as_string()
                  .map(rquickjs::String::to_string)
                  .transpose()?
                  .unwrap_or_default(),
                at: written_at.0,
              },
              Some(v) if v.as_object().is_some() => {
                let bag = v.as_object();
                timeout_ms = u64_field(bag, "timeout").or(timeout_ms);
                let name = match bag.map(|b| b.get::<_, Value<'js>>("name")).transpose()? {
                  Some(n) if n.as_string().is_some() => ferridriver_test::snapshot_path::SnapshotName::One(
                    n.as_string()
                      .map(rquickjs::String::to_string)
                      .transpose()?
                      .unwrap_or_default(),
                  ),
                  Some(n) if n.as_array().is_some() => ferridriver_test::snapshot_path::SnapshotName::Segments(
                    n.as_array()
                      .map(|a| a.iter::<String>().collect::<rquickjs::Result<Vec<_>>>())
                      .transpose()?
                      .unwrap_or_default(),
                  ),
                  _ => ferridriver_test::snapshot_path::SnapshotName::Anonymous,
                };
                ferridriver_test::host::AriaExpectation::File(name)
              },
              _ => {
                ferridriver_test::host::AriaExpectation::File(ferridriver_test::snapshot_path::SnapshotName::Anonymous)
              },
            };
            let (target, state) = {
              let e = this.0.borrow();
              (
                snapshot_target(&ctx, &e, "toMatchAriaSnapshot")?,
                WebExpectState::from_expect(&e, None, &call_stack),
              )
            };
            bridge
              .match_aria_snapshot(target, expected, state.is_not, timeout_ms)
              .await
              .or_else(|m| state.fail(&ctx, AssertionFailure::new(m, None).with_soft(state.is_soft)))
          })
          .await
      },
    ),
  )?;

  Ok(())
}
