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

#[expect(
  clippy::too_many_lines,
  reason = "registers 10 Playwright locator state matchers on Expect.prototype"
)]
fn install_locator_state_matchers<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> rquickjs::Result<()> {
  set_fn(
    ctx,
    proto,
    "toBeVisible",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let want_visible = bool_field(o.as_ref(), "visible").unwrap_or(true);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeVisible")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_be_visible()
              .visible(want_visible)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toBeHidden",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeHidden")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state.build(&loc).to_be_hidden().await.or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toBeEnabled",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let want_enabled = bool_field(o.as_ref(), "enabled").unwrap_or(true);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeEnabled")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_be_enabled()
              .enabled(want_enabled)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toBeDisabled",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeDisabled")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_be_disabled()
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toBeChecked",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let checked_opts = ferridriver_expect::CheckedOptions {
              checked: bool_field(o.as_ref(), "checked"),
              indeterminate: bool_field(o.as_ref(), "indeterminate"),
            };
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeChecked")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_be_checked()
              .options(checked_opts)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toBeEditable",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let want_editable = bool_field(o.as_ref(), "editable").unwrap_or(true);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeEditable")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_be_editable()
              .editable(want_editable)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toBeAttached",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let want_attached = bool_field(o.as_ref(), "attached").unwrap_or(true);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeAttached")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_be_attached()
              .attached(want_attached)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toBeEmpty",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeEmpty")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state.build(&loc).to_be_empty().await.or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toBeFocused",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeFocused")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state.build(&loc).to_be_focused().await.or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toBeInViewport",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let opts = ferridriver_expect::InViewportOptions {
              ratio: f64_field(o.as_ref(), "ratio"),
            };
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toBeInViewport")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_be_in_viewport()
              .options(opts)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  Ok(())
}

#[expect(
  clippy::too_many_lines,
  reason = "registers 15 Playwright locator content matchers on Expect.prototype"
)]
fn install_locator_content_matchers<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> rquickjs::Result<()> {
  set_fn(
    ctx,
    proto,
    "toHaveText",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let text_opts = text_match_options(o.as_ref());
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveText")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            let res = if let Some(list) = parse_string_or_regex_array(&ctx, &expected)? {
              state.build(&loc).to_have_text(&list[..]).options(text_opts).await
            } else {
              let exp = parse_string_or_regex(&ctx, &expected)?;
              state.build(&loc).to_have_text(exp).options(text_opts).await
            };
            res.or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toContainText",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let text_opts = text_match_options(o.as_ref());
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toContainText")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            let res = if let Some(list) = parse_string_or_regex_array(&ctx, &expected)? {
              state.build(&loc).to_contain_text(&list[..]).options(text_opts).await
            } else {
              let exp = parse_string_or_regex(&ctx, &expected)?;
              state.build(&loc).to_contain_text(exp).options(text_opts).await
            };
            res.or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveValue",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let exp = parse_string_or_regex(&ctx, &expected)?;
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveValue")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_have_value(exp)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveValues",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Vec<Value<'js>>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let values = expected
              .iter()
              .map(|v| parse_string_or_regex(&ctx, v))
              .collect::<rquickjs::Result<Vec<_>>>()?;
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveValues")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_have_values(&values)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveCount",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: u32,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveCount")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_have_count(expected as usize)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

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
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveClass",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveClass")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            let res = if let Some(list) = parse_string_or_regex_array(&ctx, &expected)? {
              state.build(&loc).to_have_class(&list[..]).await
            } else {
              let exp = parse_string_or_regex(&ctx, &expected)?;
              state.build(&loc).to_have_class(exp).await
            };
            res.or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toContainClass",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toContainClass")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            if let Some(list) = expected.as_array() {
              let mut classes = Vec::with_capacity(list.len());
              for item in list.iter::<Value<'js>>() {
                match item?.as_string() {
                  Some(s) => classes.push(s.to_string()?),
                  None => {
                    return Err(type_error(
                      &ctx,
                      "\"expected\" argument in toContainClass cannot contain RegExp values",
                    ));
                  },
                }
              }
              return state
                .build(&loc)
                .to_contain_class(&classes[..])
                .await
                .or_else(|e| state.fail(&ctx, e));
            }
            let Some(class) = expected.as_string() else {
              return Err(type_error(
                &ctx,
                "\"expected\" argument in toContainClass cannot be a RegExp value",
              ));
            };
            state
              .build(&loc)
              .to_contain_class(&class.to_string()?)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveCSS",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       name: String,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let exp = parse_string_or_regex(&ctx, &expected)?;
            let o = opts_obj(&options);
            let pseudo = match o
              .as_ref()
              .map(|o| o.get::<_, Option<String>>("pseudo"))
              .transpose()?
              .flatten()
            {
              Some(p) => Some(
                p.parse::<ferridriver_expect::CssPseudo>()
                  .map_err(|e| type_error(&ctx, e))?,
              ),
              None => None,
            };
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveCSS")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_have_css(&name, exp)
              .options(ferridriver_expect::HaveCssOptions { pseudo })
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveId",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let exp = parse_string_or_regex(&ctx, &expected)?;
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveId")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state.build(&loc).to_have_id(exp).await.or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveRole",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: String,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveRole")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_have_role(StringOrRegex::String(expected))
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveJSProperty",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       name: String,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let exp: JsonValue = serde_from_js(&ctx, expected)?;
            let o = opts_obj(&options);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveJSProperty")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_have_js_property(&name, exp)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveAccessibleName",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let exp = parse_string_or_regex(&ctx, &expected)?;
            let o = opts_obj(&options);
            let ignore_case = bool_field(o.as_ref(), "ignoreCase").unwrap_or(false);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveAccessibleName")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_have_accessible_name(exp)
              .ignore_case(ignore_case)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveAccessibleDescription",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let exp = parse_string_or_regex(&ctx, &expected)?;
            let o = opts_obj(&options);
            let ignore_case = bool_field(o.as_ref(), "ignoreCase").unwrap_or(false);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveAccessibleDescription")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_have_accessible_description(exp)
              .ignore_case(ignore_case)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveAccessibleErrorMessage",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let exp = parse_string_or_regex(&ctx, &expected)?;
            let o = opts_obj(&options);
            let ignore_case = bool_field(o.as_ref(), "ignoreCase").unwrap_or(false);
            let (loc, state) = {
              let e = this.0.borrow();
              (
                locator_target(&ctx, &e, "toHaveAccessibleErrorMessage")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&loc)
              .to_have_accessible_error_message(exp)
              .ignore_case(ignore_case)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  Ok(())
}

fn install_page_and_api_matchers<'js>(ctx: &Ctx<'js>, proto: &Object<'js>) -> rquickjs::Result<()> {
  set_fn(
    ctx,
    proto,
    "toHaveTitle",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let exp = parse_string_or_regex(&ctx, &expected)?;
            let o = opts_obj(&options);
            let (page, state) = {
              let e = this.0.borrow();
              (
                page_target(&ctx, &e, "toHaveTitle")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&page)
              .to_have_title(exp)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

  set_fn(
    ctx,
    proto,
    "toHaveURL",
    Async(
      |this: This<Class<'js, ExpectJs>>,
       call_site: CallSite,
       call_stack: CallStack,
       ctx: Ctx<'js>,
       expected: Value<'js>,
       options: Opt<Value<'js>>| async move {
        call_site
          .scope(async move {
            let exp = parse_string_or_regex(&ctx, &expected)?;
            let o = opts_obj(&options);
            let ignore_case = bool_field(o.as_ref(), "ignoreCase").unwrap_or(false);
            let (page, state) = {
              let e = this.0.borrow();
              (
                page_target(&ctx, &e, "toHaveURL")?,
                WebExpectState::from_expect(&e, o.as_ref(), &call_stack),
              )
            };
            state
              .build(&page)
              .to_have_url(exp)
              .ignore_case(ignore_case)
              .await
              .or_else(|e| state.fail(&ctx, e))
          })
          .await
      },
    ),
  )?;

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
