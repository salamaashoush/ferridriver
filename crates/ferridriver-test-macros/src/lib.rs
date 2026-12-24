//! Proc macros for the ferridriver test framework.
//!
//! Provides `#[ferritest]` to register async browser test functions. Test
//! parameters are fixtures: declare what the test needs and the runner
//! injects it. `TestContext` gives dynamic access; `&T` and `Arc<T>`
//! parameters resolve the fixture whose name matches the parameter name
//! (or the explicit `#[from("name")]` attribute).
//!
//! ```ignore
//! use ferridriver_test::prelude::*;
//!
//! #[ferritest]
//! async fn basic_navigation(page: &Page) {
//!     page.goto("https://example.com").await?;
//!     expect(page).to_have_title("Example").await?;
//! }
//!
//! #[ferritest(retries = 2, timeout = "30s", tag = "smoke", viewport = "1280x720")]
//! async fn flaky_test(page: &Page, ctx: TestContext) -> ferridriver_test::Result<()> {
//!     let context = ctx.browser_context().await?;
//!     // ...
//!     Ok(())
//! }
//! ```

use proc_macro::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Expr, FnArg, ItemFn, ItemMod, Lit, Meta, Pat, Token, Type, parse_macro_input, parse_quote};

/// When a `skip` / `slow` / `fixme` / `fail` annotation applies: a bare
/// `skip` always, `skip = "firefox"` (or `"firefox | reason"`) only under
/// that condition.
enum Condition {
  Always,
  When { condition: String, reason: Option<String> },
}

/// Every condition the runner evaluates (`evaluate_condition` in
/// `ferridriver-test`), besides `env:NAME`. One it does not know never
/// holds, so the annotation would silently do nothing.
const CONDITIONS: &[&str] = &[
  "chromium",
  "chrome",
  "firefox",
  "webkit",
  "safari",
  "ladybird",
  "lightpanda",
  "msedge",
  "chrome-beta",
  "chrome-canary",
  "linux",
  "macos",
  "darwin",
  "windows",
  "win32",
  "headed",
  "headless",
  "mobile",
  "touch",
  "dark",
  "light",
  "offline",
  "bypass-csp",
  "ci",
  "debug",
];

impl Condition {
  /// `attribute = "condition"` or `attribute = "condition | reason"`.
  fn parse(nv: &syn::MetaNameValue, attribute: &str) -> syn::Result<Self> {
    let (text, span) = lit_str_spanned(nv)?;
    let (condition, reason) = match text.split_once('|') {
      Some((condition, reason)) => (condition.trim(), Some(reason.trim().to_string())),
      None => (text.trim(), None),
    };
    let unknown = condition
      .split('+')
      .map(|part| part.trim().trim_start_matches('!').trim_start())
      .find(|part| {
        let variable = part.strip_prefix("env:").is_some_and(|name| !name.is_empty());
        !variable && !CONDITIONS.contains(part)
      });
    let Some(unknown) = unknown else {
      return Ok(Self::When {
        condition: condition.to_string(),
        reason,
      });
    };
    let reason = reason.as_deref().unwrap_or(condition);
    let always = if attribute == "skip" {
      format!("`#[ignore = \"{reason}\"]`")
    } else {
      format!("a bare `{attribute}`")
    };
    Err(syn::Error::new(
      span,
      format!(
        "unknown condition `{unknown}`: this `{attribute}` would never apply\n\
         help: put the condition first and the reason after it, `{attribute} = \"ci | {reason}\"`, \
         or use {always} to apply it always\n\
         conditions: {}, env:NAME; `!` negates and `+` joins",
        CONDITIONS.join(", "),
      ),
    ))
  }
}

/// Attribute arguments shared by `#[ferritest]` and `#[ferritest_each]`:
/// `retries`, `timeout`, `tag`, `lock`, `serial`, `skip`/`slow`/`fixme`/`fail`,
/// `only`, `info`, plus context overrides (`viewport`, `locale`, ... or raw
/// `use_options` JSON).
#[derive(Default)]
struct FerritestArgs {
  retries: Option<u32>,
  timeout_ms: Option<u64>,
  tags: Vec<String>,
  locks: Vec<String>,
  skip: Option<Condition>,
  slow: Option<Condition>,
  fixme: Option<Condition>,
  fail: Option<Condition>,
  only: bool,
  /// Structured metadata annotations: `info = "type:description"`.
  infos: Vec<(String, String)>,
  /// Raw `use_options` JSON, parsed for validation and merged with the
  /// structured keys below (structured keys win).
  use_raw: Option<serde_json::Map<String, serde_json::Value>>,
  /// Context overrides from structured attribute keys (`viewport`,
  /// `locale`, ...), stored under their camelCase wire names.
  use_structured: serde_json::Map<String, serde_json::Value>,
}

fn option_tokens<T: quote::ToTokens>(value: Option<T>) -> proc_macro2::TokenStream {
  value.map_or_else(
    || quote! { ::std::option::Option::None },
    |v| quote! { ::std::option::Option::Some(#v) },
  )
}

fn lit_str_spanned(nv: &syn::MetaNameValue) -> syn::Result<(String, proc_macro2::Span)> {
  if let Expr::Lit(lit) = &nv.value
    && let Lit::Str(s) = &lit.lit
  {
    return Ok((s.value(), s.span()));
  }
  Err(syn::Error::new(nv.value.span(), "expected a string literal"))
}

fn lit_str(nv: &syn::MetaNameValue) -> syn::Result<String> {
  lit_str_spanned(nv).map(|(s, _)| s)
}

fn lit_bool(nv: &syn::MetaNameValue) -> syn::Result<bool> {
  if let Expr::Lit(lit) = &nv.value
    && let Lit::Bool(b) = &lit.lit
  {
    return Ok(b.value());
  }
  Err(syn::Error::new(nv.value.span(), "expected a bool literal"))
}

fn lit_f64(nv: &syn::MetaNameValue) -> syn::Result<f64> {
  if let Expr::Lit(lit) = &nv.value {
    match &lit.lit {
      Lit::Float(f) => return f.base10_parse(),
      Lit::Int(i) => return i.base10_parse::<f64>(),
      _ => {},
    }
  }
  Err(syn::Error::new(nv.value.span(), "expected a numeric literal"))
}

/// Structured context-override keys: `snake_case` attribute name to the
/// `camelCase` wire key used by the runner's `use_options` JSON.
const USE_STR_KEYS: &[(&str, &str)] = &[
  ("locale", "locale"),
  ("color_scheme", "colorScheme"),
  ("timezone_id", "timezoneId"),
  ("user_agent", "userAgent"),
  ("reduced_motion", "reducedMotion"),
  ("forced_colors", "forcedColors"),
  ("contrast", "contrast"),
  ("strict_selectors", "strictSelectors"),
  ("service_workers", "serviceWorkers"),
  ("storage_state", "storageState"),
  ("base_url", "baseURL"),
];

const USE_BOOL_KEYS: &[(&str, &str)] = &[
  ("is_mobile", "isMobile"),
  ("has_touch", "hasTouch"),
  ("offline", "offline"),
  ("java_script_enabled", "javaScriptEnabled"),
  ("bypass_csp", "bypassCSP"),
  ("locate_only_visible", "locateOnlyVisible"),
  ("accept_downloads", "acceptDownloads"),
  ("ignore_https_errors", "ignoreHTTPSErrors"),
];

impl FerritestArgs {
  /// Apply one attribute meta. Shared by `#[ferritest]` and
  /// `#[ferritest_each]` (which additionally handles `data` and `names`).
  fn apply_meta(&mut self, meta: &Meta) -> syn::Result<()> {
    match meta {
      Meta::NameValue(nv) => self.apply_name_value(nv),
      Meta::Path(p) => self.apply_flag(p),
      Meta::List(_) => Err(syn::Error::new_spanned(meta, "unexpected nested attribute")),
    }
  }

  fn apply_name_value(&mut self, nv: &syn::MetaNameValue) -> syn::Result<()> {
    let ident = nv.path.get_ident().map_or_default(ToString::to_string);
    match ident.as_str() {
      "retries" => {
        if let Expr::Lit(lit) = &nv.value
          && let Lit::Int(i) = &lit.lit
        {
          self.retries = Some(i.base10_parse()?);
          return Ok(());
        }
        return Err(syn::Error::new(nv.value.span(), "expected an integer literal"));
      },
      "timeout" => {
        let (val, span) = lit_str_spanned(nv)?;
        self.timeout_ms = Some(parse_duration_str(&val, span)?);
      },
      "tag" => self.tags.push(lit_str(nv)?),
      "lock" => self.locks.push(lit_str(nv)?),
      "skip" => self.skip = Some(Condition::parse(nv, "skip")?),
      "slow" => self.slow = Some(Condition::parse(nv, "slow")?),
      "fixme" => self.fixme = Some(Condition::parse(nv, "fixme")?),
      "fail" => self.fail = Some(Condition::parse(nv, "fail")?),
      "info" => {
        let val = lit_str(nv)?;
        if let Some((type_name, desc)) = val.split_once(':') {
          self.infos.push((type_name.trim().to_string(), desc.trim().to_string()));
        } else {
          self.infos.push((val, String::new()));
        }
      },
      "use_options" => {
        let raw = lit_str(nv)?;
        let parsed: serde_json::Value = serde_json::from_str(&raw)
          .map_err(|e| syn::Error::new(nv.value.span(), format!("use_options is not valid JSON: {e}")))?;
        let serde_json::Value::Object(map) = parsed else {
          return Err(syn::Error::new(nv.value.span(), "use_options must be a JSON object"));
        };
        self.use_raw = Some(map);
      },
      "viewport" => {
        let val = lit_str(nv)?;
        let parsed = val.split_once('x').and_then(|(w, h)| {
          let w = w.trim().parse::<i64>().ok()?;
          let h = h.trim().parse::<i64>().ok()?;
          Some((w, h))
        });
        let Some((w, h)) = parsed else {
          return Err(syn::Error::new(
            nv.value.span(),
            "viewport must be \"<width>x<height>\", e.g. \"1280x720\"",
          ));
        };
        self
          .use_structured
          .insert("viewport".into(), serde_json::json!({ "width": w, "height": h }));
      },
      "device_scale_factor" => {
        self
          .use_structured
          .insert("deviceScaleFactor".into(), serde_json::json!(lit_f64(nv)?));
      },
      other => {
        if let Some((_, wire)) = USE_STR_KEYS.iter().find(|(attr, _)| *attr == other) {
          self
            .use_structured
            .insert((*wire).to_string(), serde_json::Value::String(lit_str(nv)?));
        } else if let Some((_, wire)) = USE_BOOL_KEYS.iter().find(|(attr, _)| *attr == other) {
          self
            .use_structured
            .insert((*wire).to_string(), serde_json::Value::Bool(lit_bool(nv)?));
        } else {
          return Err(syn::Error::new_spanned(
            &nv.path,
            format!("unknown ferritest attribute: {other}"),
          ));
        }
      },
    }
    Ok(())
  }

  fn apply_flag(&mut self, p: &syn::Path) -> syn::Result<()> {
    let ident = p.get_ident().map_or_default(ToString::to_string);
    match ident.as_str() {
      "skip" => self.skip = Some(Condition::Always),
      "slow" => self.slow = Some(Condition::Always),
      "fixme" => self.fixme = Some(Condition::Always),
      "fail" => self.fail = Some(Condition::Always),
      "only" => self.only = true,
      "serial" => {
        if !self.locks.iter().any(|l| l == "serial") {
          self.locks.push("serial".to_string());
        }
      },
      other => {
        if let Some((_, wire)) = USE_BOOL_KEYS.iter().find(|(attr, _)| *attr == other) {
          self
            .use_structured
            .insert((*wire).to_string(), serde_json::Value::Bool(true));
        } else {
          return Err(syn::Error::new_spanned(p, format!("unknown ferritest flag: {other}")));
        }
      },
    }
    Ok(())
  }

  /// Merge raw `use_options` JSON with structured keys (structured wins)
  /// into the final wire string, or `None` when no overrides were given.
  fn use_options_json(&self) -> Option<String> {
    if self.use_raw.is_none() && self.use_structured.is_empty() {
      return None;
    }
    let mut merged = self.use_raw.clone().unwrap_or_default();
    for (k, v) in &self.use_structured {
      merged.insert(k.clone(), v.clone());
    }
    Some(serde_json::Value::Object(merged).to_string())
  }

  fn annotations(&self) -> Vec<proc_macro2::TokenStream> {
    fn annotation_tokens(variant: &str, arg: Option<&Condition>, annotations: &mut Vec<proc_macro2::TokenStream>) {
      let variant_ident = format_ident!("{}", variant);
      match arg {
        Some(Condition::Always) => {
          annotations.push(quote! {
            ::ferridriver_test::model::TestAnnotation::#variant_ident {
              reason: ::std::option::Option::None,
              condition: ::std::option::Option::None,
            }
          });
        },
        Some(Condition::When { condition, reason }) => {
          let reason = option_tokens(
            reason
              .as_ref()
              .map(|reason| quote! { ::std::string::String::from(#reason) }),
          );
          annotations.push(quote! {
            ::ferridriver_test::model::TestAnnotation::#variant_ident {
              reason: #reason,
              condition: ::std::option::Option::Some(::std::string::String::from(#condition)),
            }
          });
        },
        None => {},
      }
    }

    let mut annotations = Vec::new();
    annotation_tokens("Skip", self.skip.as_ref(), &mut annotations);
    annotation_tokens("Slow", self.slow.as_ref(), &mut annotations);
    annotation_tokens("Fixme", self.fixme.as_ref(), &mut annotations);
    annotation_tokens("Fail", self.fail.as_ref(), &mut annotations);
    if self.only {
      annotations.push(quote! { ::ferridriver_test::model::TestAnnotation::Only });
    }
    for tag in &self.tags {
      annotations.push(quote! {
        ::ferridriver_test::model::TestAnnotation::Tag(::std::string::String::from(#tag))
      });
    }
    for lock in &self.locks {
      annotations.push(quote! {
        ::ferridriver_test::model::TestAnnotation::Lock(::std::string::String::from(#lock))
      });
    }
    for (type_name, desc) in &self.infos {
      annotations.push(quote! {
        ::ferridriver_test::model::TestAnnotation::Info {
          type_name: ::std::string::String::from(#type_name),
          description: ::std::string::String::from(#desc),
        }
      });
    }
    annotations
  }
}

impl Parse for FerritestArgs {
  fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
    let mut args = Self::default();
    let metas = Punctuated::<Meta, Token![,]>::parse_terminated(input)?;
    for meta in metas {
      args.apply_meta(&meta)?;
    }
    Ok(args)
  }
}

fn parse_duration_str(s: &str, span: proc_macro2::Span) -> syn::Result<u64> {
  let s = s.trim();
  if let Some(ms) = s.strip_suffix("ms") {
    ms.trim()
      .parse::<u64>()
      .map_err(|e| syn::Error::new(span, format!("invalid timeout: {e}")))
  } else if let Some(secs) = s.strip_suffix('s') {
    let val = secs
      .trim()
      .parse::<u64>()
      .map_err(|e| syn::Error::new(span, format!("invalid timeout: {e}")))?;
    val
      .checked_mul(1_000)
      .ok_or_else(|| syn::Error::new(span, "timeout overflows u64 milliseconds"))
  } else if let Some(mins) = s.strip_suffix('m') {
    let val = mins
      .trim()
      .parse::<u64>()
      .map_err(|e| syn::Error::new(span, format!("invalid timeout: {e}")))?;
    val
      .checked_mul(60_000)
      .ok_or_else(|| syn::Error::new(span, "timeout overflows u64 milliseconds"))
  } else {
    s.parse::<u64>()
      .map_err(|e| syn::Error::new(span, format!("invalid timeout (use '500ms', '30s', or '5m'): {e}")))
  }
}

// ── Standard Rust test attribute support (#[ignore], #[should_panic]) ──

struct ShouldPanic {
  expected: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum IgnoreAttr {
  #[default]
  NotIgnored,
  Bare,
  WithReason(String),
}

#[derive(Default)]
struct TestAttrModifiers {
  ignore: IgnoreAttr,
  should_panic: Option<ShouldPanic>,
}

/// Parse and strip `#[ignore]` and `#[should_panic]` from a test function's
/// attributes so they translate into runner annotations / panic wrappers
/// instead of triggering `unused_attribute` warnings on the generated async fn.
fn extract_test_attrs(attrs: &mut Vec<syn::Attribute>) -> syn::Result<TestAttrModifiers> {
  let mut mods = TestAttrModifiers::default();
  let mut kept = Vec::with_capacity(attrs.len());

  for attr in attrs.drain(..) {
    if attr.path().is_ident("ignore") {
      match &attr.meta {
        Meta::Path(_) => mods.ignore = IgnoreAttr::Bare,
        Meta::NameValue(nv) => mods.ignore = IgnoreAttr::WithReason(lit_str(nv)?),
        Meta::List(_) => {
          return Err(syn::Error::new_spanned(
            &attr,
            "expected `#[ignore]` or `#[ignore = \"reason\"]`",
          ));
        },
      }
    } else if attr.path().is_ident("should_panic") {
      if mods.should_panic.is_some() {
        return Err(syn::Error::new_spanned(&attr, "duplicate `#[should_panic]` attribute"));
      }
      let sp = match &attr.meta {
        Meta::Path(_) => ShouldPanic { expected: None },
        Meta::NameValue(nv) => ShouldPanic {
          expected: Some(lit_str(nv)?),
        },
        Meta::List(list) => {
          let mut expected = None;
          list.parse_nested_meta(|meta| {
            if meta.path.is_ident("expected") {
              let val = meta.value()?;
              let s: syn::LitStr = val.parse()?;
              expected = Some(s.value());
              Ok(())
            } else {
              Err(meta.error("expected `expected = \"...\"`"))
            }
          })?;
          if expected.is_none() {
            return Err(syn::Error::new_spanned(
              list,
              "expected `#[should_panic(expected = \"...\")]`",
            ));
          }
          ShouldPanic { expected }
        },
      };
      mods.should_panic = Some(sp);
    } else {
      kept.push(attr);
    }
  }

  *attrs = kept;
  Ok(mods)
}

fn ignore_annotation_tokens(ignore: &IgnoreAttr) -> Option<proc_macro2::TokenStream> {
  let reason_tok = match ignore {
    IgnoreAttr::NotIgnored => return None,
    IgnoreAttr::Bare => quote! { ::std::option::Option::None },
    IgnoreAttr::WithReason(r) => quote! { ::std::option::Option::Some(::std::string::String::from(#r)) },
  };
  Some(quote! {
    ::ferridriver_test::model::TestAnnotation::Skip {
      reason: #reason_tok,
      condition: ::std::option::Option::None,
    }
  })
}

fn should_panic_expected_tokens(sp: &ShouldPanic) -> proc_macro2::TokenStream {
  option_tokens(sp.expected.as_deref())
}

// ── Fixture parameter injection ──

/// Whether a fixture is injected as `Arc<T>` or as a shared reference `&T`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FixturePassMode {
  Arc,
  Ref,
}

/// How one test / fixture / hook parameter is bound.
enum ParamBinding {
  /// `ctx: TestContext` — dynamic fixture access.
  Context,
  /// `page: Arc<Page>` or `page: &Page` — resolves the fixture by name.
  Fixture {
    /// The type the fixture's value has.
    inner: Box<Type>,
    /// The type the parameter declares behind `&` or `Arc`.
    declared: Box<Type>,
    name: String,
    mode: FixturePassMode,
  },
  /// Anything else — only valid as a `#[ferritest_each]` data parameter.
  Data,
}

struct BoundParam {
  pat: Pat,
  binding: ParamBinding,
}

/// `line!()` / `column!()` spanned to the test function's name, so the
/// registration records where the test is written rather than where the
/// attribute expanded: the location reporters print and the order a
/// file's tests run in.
fn source_position(fn_name: &syn::Ident) -> (proc_macro2::TokenStream, proc_macro2::TokenStream) {
  let span = fn_name.span();
  (
    quote_spanned! {span=> ::core::line!() },
    quote_spanned! {span=> ::core::column!() },
  )
}

/// Extract and strip any `#[from("fixture_name")]` attribute on a parameter.
fn extract_from_attr(attrs: &mut Vec<syn::Attribute>) -> syn::Result<Option<String>> {
  let mut from_name: Option<String> = None;
  let mut kept = Vec::with_capacity(attrs.len());

  for attr in attrs.drain(..) {
    if attr.path().is_ident("from") {
      if from_name.is_some() {
        return Err(syn::Error::new_spanned(&attr, "duplicate `#[from]` attribute"));
      }
      let lit: syn::LitStr = attr.parse_args()?;
      from_name = Some(lit.value());
    } else {
      kept.push(attr);
    }
  }

  *attrs = kept;
  Ok(from_name)
}

/// Type-based built-in fixture name fallback for wildcard parameters (`_`).
fn builtin_fixture_name_for_type(ty: &Type) -> Option<&'static str> {
  let Type::Path(tp) = ty else {
    return None;
  };
  let ident = tp.path.segments.last()?.ident.to_string();
  match ident.as_str() {
    "Page" => Some("page"),
    "BrowserContext" | "ContextRef" => Some("context"),
    "Browser" => Some("browser"),
    "HttpClient" => Some("request"),
    "TestInfo" => Some("test_info"),
    _ => None,
  }
}

/// Whether `ty` is an obviously unsized built-in reference target (`str` or
/// `[T]`), used only when `#[ferritest_each(data = [])]` has no rows to infer
/// data arity from.
fn is_unsized_data_ref_target(ty: &Type) -> bool {
  match ty {
    Type::Slice(_) => true,
    Type::Path(tp) => tp.path.is_ident("str"),
    _ => false,
  }
}

/// The type of the fixture behind a `&target` parameter: a function takes
/// `&[T]` and `&str`, and a fixture returns the `Vec<T>` and `String` they
/// borrow from.
fn owned_fixture_type(target: &Type) -> Type {
  match target {
    Type::Slice(slice) => {
      let element = &slice.elem;
      parse_quote!(::std::vec::Vec<#element>)
    },
    Type::Path(path) if path.path.is_ident("str") => parse_quote!(::std::string::String),
    other => other.clone(),
  }
}

fn resolve_fixture_name(
  from_override: Option<String>,
  pat: &Pat,
  inner: &Type,
  span: proc_macro2::Span,
) -> syn::Result<String> {
  if let Some(name) = from_override {
    return Ok(name);
  }
  match pat {
    Pat::Ident(ident) => {
      let raw = ident.ident.to_string();
      let trimmed = raw.trim_start_matches('_');
      if !trimmed.is_empty() {
        return Ok(trimmed.to_string());
      }
      builtin_fixture_name_for_type(inner).map(str::to_string).ok_or_else(|| {
        syn::Error::new(
          span,
          "cannot infer fixture name for underscore parameter; use `#[from(\"fixture_name\")]` or name the parameter after the fixture",
        )
      })
    },
    Pat::Wild(_) => builtin_fixture_name_for_type(inner).map(str::to_string).ok_or_else(|| {
      syn::Error::new(
        span,
        "cannot infer fixture name for wildcard parameter `_`; use `#[from(\"fixture_name\")]` or name the parameter after the fixture",
      )
    }),
    _ => Err(syn::Error::new(
      span,
      "fixture parameters must be plain identifiers or `_`",
    )),
  }
}

fn classify_param(arg: &mut FnArg, allow_data: bool) -> syn::Result<BoundParam> {
  let FnArg::Typed(pt) = arg else {
    return Err(syn::Error::new(arg.span(), "test functions cannot take self"));
  };
  let from_override = extract_from_attr(&mut pt.attrs)?;
  let pat_span = pt.pat.span();
  let ty_span = pt.ty.span();

  let binding = match pt.ty.as_ref() {
    Type::Path(tp) => {
      let last = tp.path.segments.last();
      match last {
        Some(seg) if seg.ident == "TestContext" => {
          if from_override.is_some() {
            return Err(syn::Error::new(ty_span, "`#[from]` cannot be used on `TestContext`"));
          }
          if !matches!(pt.pat.as_ref(), Pat::Ident(_) | Pat::Wild(_)) {
            return Err(syn::Error::new(
              pat_span,
              "fixture parameters must be plain identifiers or `_`",
            ));
          }
          ParamBinding::Context
        },
        Some(seg) if seg.ident == "Arc" => {
          let inner = match &seg.arguments {
            syn::PathArguments::AngleBracketed(ab) => ab.args.iter().find_map(|a| {
              if let syn::GenericArgument::Type(t) = a {
                Some(t.clone())
              } else {
                None
              }
            }),
            _ => None,
          };
          let Some(inner) = inner else {
            return Err(syn::Error::new(ty_span, "Arc fixture parameter needs a type argument"));
          };
          let name = resolve_fixture_name(from_override, pt.pat.as_ref(), &inner, pat_span)?;
          ParamBinding::Fixture {
            declared: Box::new(inner.clone()),
            inner: Box::new(inner),
            name,
            mode: FixturePassMode::Arc,
          }
        },
        _ => {
          if from_override.is_some() {
            return Err(syn::Error::new(
              ty_span,
              "`#[from]` requires a fixture parameter of type `&T` or `Arc<T>`",
            ));
          }
          ParamBinding::Data
        },
      }
    },
    Type::Reference(tr) => {
      if allow_data && from_override.is_none() && is_unsized_data_ref_target(&tr.elem) {
        ParamBinding::Data
      } else if tr.mutability.is_some() {
        return Err(syn::Error::new(
          ty_span,
          "fixture parameters cannot be mutable references (`&mut T`); fixtures are shared — use `&T` or `Arc<T>`",
        ));
      } else {
        let inner = owned_fixture_type(&tr.elem);
        let name = resolve_fixture_name(from_override, pt.pat.as_ref(), &inner, pat_span)?;
        ParamBinding::Fixture {
          inner: Box::new(inner),
          declared: tr.elem.clone(),
          name,
          mode: FixturePassMode::Ref,
        }
      }
    },
    _ => {
      if from_override.is_some() {
        return Err(syn::Error::new(
          ty_span,
          "`#[from]` requires a fixture parameter of type `&T` or `Arc<T>`",
        ));
      }
      ParamBinding::Data
    },
  };

  if !allow_data && matches!(binding, ParamBinding::Data) {
    return Err(syn::Error::new(
      ty_span,
      "fixture parameters must be `TestContext`, `&T`, or `Arc<T>` (the fixture name is the parameter name, or override with `#[from(\"name\")]`)",
    ));
  }

  Ok(BoundParam {
    pat: pt.pat.as_ref().clone(),
    binding,
  })
}

/// Generate the `let` bindings that resolve fixture parameters, plus the
/// list of fixture names for the registration's `fixture_requests`.
fn fixture_binding_stmts(params: &[BoundParam]) -> (Vec<proc_macro2::TokenStream>, Vec<String>) {
  let mut stmts = Vec::new();
  let mut names = Vec::new();
  let needs_ctx = params
    .iter()
    .any(|p| matches!(p.binding, ParamBinding::Context | ParamBinding::Fixture { .. }));
  if needs_ctx {
    stmts.push(quote! { let __ferri_ctx = ::ferridriver_test::TestContext::new(__pool); });
  }
  for (idx, param) in params.iter().enumerate() {
    let pat = &param.pat;
    match &param.binding {
      ParamBinding::Context => stmts.push(quote! { let #pat = ::core::clone::Clone::clone(&__ferri_ctx); }),
      ParamBinding::Fixture {
        inner,
        name,
        mode: FixturePassMode::Arc,
        ..
      } => {
        names.push(name.clone());
        stmts.push(quote! {
          let #pat: ::std::sync::Arc<#inner> = __ferri_ctx.get::<#inner>(#name).await?;
        });
      },
      ParamBinding::Fixture {
        inner,
        declared,
        name,
        mode: FixturePassMode::Ref,
      } => {
        names.push(name.clone());
        let arc_ident = format_ident!("__ferri_arc_{}", idx);
        // `ferridriver::Page` exposes its primary navigation/locator methods with
        // `self: &Arc<Self>` receivers; binding `&Arc<Page>` lets `page: &Page`
        // call `page.goto(...)` / `page.locator(...)`, pass to `&Page` helpers via
        // deref coercion, AND work in `expect(page)` / `expect(&page)`.
        if builtin_fixture_name_for_type(inner) == Some("page") {
          stmts.push(quote! {
            let #arc_ident: ::std::sync::Arc<#inner> = __ferri_ctx.get::<#inner>(#name).await?;
            let #pat: &::std::sync::Arc<#inner> = &#arc_ident;
          });
        } else {
          stmts.push(quote! {
            let #arc_ident: ::std::sync::Arc<#inner> = __ferri_ctx.get::<#inner>(#name).await?;
            let #pat: &#declared = ::std::ops::Deref::deref(&#arc_ident);
          });
        }
      },
      ParamBinding::Data => {},
    }
  }
  (stmts, names)
}

/// Evaluate a test or hook body according to its declared return type:
/// - No explicit return type (`Default`): backward-compatible implicit `?`
///   against `TestFailure`, falling through to `Ok(())`.
/// - Explicit return type (`-> R`): evaluate the body as `R` and convert via
///   `::ferridriver_test::IntoTestResult::into_test_result`.
fn body_eval_tokens(output: &syn::ReturnType, block: &syn::Block) -> proc_macro2::TokenStream {
  match output {
    syn::ReturnType::Default => quote! {
      #block
      ::std::result::Result::<(), ::ferridriver_test::model::TestFailure>::Ok(())
    },
    syn::ReturnType::Type(_, ret_ty) => quote! {
      let __ferri_res: #ret_ty = async move #block.await;
      ::ferridriver_test::IntoTestResult::into_test_result(__ferri_res)
    },
  }
}

/// `#[ferritest]` attribute macro.
///
/// Transforms an async function into a registered test case with automatic
/// fixture injection based on parameters:
///
/// - `ctx: TestContext` — dynamic access to any fixture (`ctx.page()`,
///   `ctx.get::<T>("name")`).
/// - `page: &Page` / `page: Arc<Page>`, `context: &BrowserContext`,
///   `browser: &Browser`, `request: &HttpClient`, `test_info: &TestInfo` —
///   built-in fixtures, resolved by parameter name (or `#[from("name")]`).
/// - `seeded_users: &[User]` / `&Vec<User>` / `Arc<Vec<User>>` — a custom
///   `#[fixture]`, resolved by parameter name (or `#[from("name")]`). `&[T]`
///   borrows from a `Vec<T>` fixture and `&str` from a `String` one.
///
/// Supports both implicit `?` bodies (no return type) and explicit return types
/// implementing `IntoTestResult` (`()`, `ferridriver_test::Result<()>`,
/// `anyhow::Result<()>`, `Result<(), Box<dyn Error>>`, etc.), as well as
/// standard `#[ignore]` and `#[should_panic]` attributes.
///
/// ```ignore
/// #[ferritest]
/// async fn shows_dashboard(page: &Page, seeded_users: &[User]) {
///     page.goto("/dashboard").await?;
///     expect(&page.locator("h1")).to_have_text(&seeded_users[0].name).await?;
/// }
/// ```
#[proc_macro_attribute]
pub fn ferritest(attr: TokenStream, item: TokenStream) -> TokenStream {
  let args = parse_macro_input!(attr as FerritestArgs);
  let mut input = parse_macro_input!(item as ItemFn);

  let attr_mods = match extract_test_attrs(&mut input.attrs) {
    Ok(m) => m,
    Err(e) => return e.to_compile_error().into(),
  };

  let params: Vec<BoundParam> = match input
    .sig
    .inputs
    .iter_mut()
    .map(|arg| classify_param(arg, false))
    .collect()
  {
    Ok(p) => p,
    Err(e) => return e.to_compile_error().into(),
  };

  let fn_name = &input.sig.ident;
  let fn_name_str = fn_name.to_string();
  let vis = &input.vis;
  let attrs = &input.attrs;

  let (binding_stmts, fixture_names) = fixture_binding_stmts(&params);
  let fixture_array = fixture_names.iter().map(|f| quote! { #f });

  let mut annotations = args.annotations();
  if let Some(ignore_tok) = ignore_annotation_tokens(&attr_mods.ignore) {
    annotations.push(ignore_tok);
  }
  let retries_expr = option_tokens(args.retries);
  let timeout_ms_expr = option_tokens(args.timeout_ms);
  let use_options_expr = option_tokens(args.use_options_json());
  let (line_expr, column_expr) = source_position(fn_name);

  let body_eval = body_eval_tokens(&input.sig.output, &input.block);
  let fn_body = if let Some(sp) = &attr_mods.should_panic {
    let expected_expr = should_panic_expected_tokens(sp);
    quote! {
      ::ferridriver_test::assert_should_panic(#expected_expr, async move {
        #(#binding_stmts)*
        #body_eval
      }).await
    }
  } else {
    quote! {
      #(#binding_stmts)*
      #body_eval
    }
  };

  let expanded = quote! {
    #(#attrs)*
    #vis async fn #fn_name(__pool: ::ferridriver_test::fixture::FixturePool) -> ::std::result::Result<(), ::ferridriver_test::model::TestFailure> {
      #fn_body
    }

    ::ferridriver_test::inventory::submit! {
      ::ferridriver_test::discovery::TestRegistration {
        file: ::core::file!(),
        line: #line_expr,
        column: #column_expr,
        index: 0,
        module_path: ::core::module_path!(),
        name: #fn_name_str,
        fixture_requests: &[#(#fixture_array),*],
        annotations: || ::std::vec![#(#annotations),*],
        timeout_ms: #timeout_ms_expr,
        retries: #retries_expr,
        use_options: #use_options_expr,
        test_fn: |__pool| ::std::boxed::Box::pin(#fn_name(__pool)),
      }
    }
  };

  expanded.into()
}

/// Arguments for `#[ferritest_each]`: `data = [...]` plus every common
/// `#[ferritest]` argument (`retries`, `tag`, `skip`, `viewport`, ...).
struct FerritestEachArgs {
  data: Vec<EachRow>,
  common: FerritestArgs,
}

/// One row of `data`: `(a, b)`, `a`, or either after `"name" =>`.
struct EachRow {
  /// Shown instead of the suffix derived from the values.
  name: Option<String>,
  values: Vec<Expr>,
  span: proc_macro2::Span,
}

impl Parse for EachRow {
  fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
    let name = if input.peek(syn::LitStr) && input.peek2(Token![=>]) {
      let name: syn::LitStr = input.parse()?;
      input.parse::<Token![=>]>()?;
      Some(name.value())
    } else {
      None
    };
    let row: Expr = input.parse()?;
    if input.peek(Token![=>]) {
      return Err(syn::Error::new(row.span(), "a row's name must be a string literal"));
    }
    let span = row.span();
    let values = match row {
      Expr::Tuple(tuple) => tuple.elems.into_iter().collect(),
      Expr::Paren(paren) => vec![*paren.expr],
      other => vec![other],
    };
    Ok(Self { name, values, span })
  }
}

/// The names of `names = ["a", "b"]`, the list beside `data`.
fn row_names(nv: &syn::MetaNameValue) -> syn::Result<Vec<String>> {
  let Expr::Array(arr) = &nv.value else {
    return Err(syn::Error::new(nv.value.span(), "expected `names = [\"a\", \"b\"]`"));
  };
  arr
    .elems
    .iter()
    .map(|elem| match elem {
      Expr::Lit(syn::ExprLit { lit: Lit::Str(s), .. }) => Ok(s.value()),
      _ => Err(syn::Error::new(elem.span(), "names entries must be string literals")),
    })
    .collect()
}

impl Parse for FerritestEachArgs {
  fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
    let mut data: Option<Vec<EachRow>> = None;
    let mut names: Option<(Vec<String>, proc_macro2::Span)> = None;
    let mut common = FerritestArgs::default();

    while !input.is_empty() {
      // `"name" => row` is no expression, so `data` cannot go through `Meta`.
      if input.fork().parse::<syn::Ident>().is_ok_and(|key| key == "data") {
        input.parse::<syn::Ident>()?;
        input.parse::<Token![=]>()?;
        if !input.peek(syn::token::Bracket) {
          return Err(input.error("expected `data = [(...), (...)]`"));
        }
        let rows;
        syn::bracketed!(rows in input);
        data = Some(
          Punctuated::<EachRow, Token![,]>::parse_terminated(&rows)?
            .into_iter()
            .collect(),
        );
      } else {
        match input.parse::<Meta>()? {
          Meta::NameValue(nv) if nv.path.is_ident("names") => names = Some((row_names(&nv)?, nv.value.span())),
          meta => common.apply_meta(&meta)?,
        }
      }
      if !input.is_empty() {
        input.parse::<Token![,]>()?;
      }
    }

    let Some(mut data) = data else {
      return Err(syn::Error::new(
        proc_macro2::Span::call_site(),
        "ferritest_each requires `data = [...]`",
      ));
    };
    if let Some((names, span)) = names {
      if names.len() != data.len() {
        return Err(syn::Error::new(
          span,
          format!("names has {} entries but data has {} rows", names.len(), data.len()),
        ));
      }
      if data.iter().any(|row| row.name.is_some()) {
        return Err(syn::Error::new(span, "rows are named in `data` already"));
      }
      for (row, name) in data.iter_mut().zip(names) {
        row.name = Some(name);
      }
    }
    Ok(Self { data, common })
  }
}

/// Split `#[ferritest_each]` parameters into fixture params (leading) and data
/// params (trailing). When `data` is non-empty, the row arity determines the
/// exact split point so data params may have any type (including `&str`,
/// `&[T]`, `&MyType`, or `Arc<T>`).
fn split_each_params(
  inputs: &mut Punctuated<FnArg, Token![,]>,
  data: &[EachRow],
  fn_ident: &syn::Ident,
) -> syn::Result<(Vec<BoundParam>, Vec<syn::PatType>)> {
  if let Some(first_row) = data.first() {
    let data_arity = first_row.values.len();
    for (row_idx, row) in data.iter().enumerate() {
      if row.values.len() != data_arity {
        return Err(syn::Error::new(
          row.span,
          format!(
            "data row {row_idx} has {} values, expected {data_arity} to match row 0",
            row.values.len()
          ),
        ));
      }
    }
    if inputs.len() < data_arity {
      return Err(syn::Error::new_spanned(
        fn_ident,
        format!(
          "data rows have {data_arity} values but function only has {} parameters",
          inputs.len()
        ),
      ));
    }
    let split_idx = inputs.len() - data_arity;
    let mut fixture_params = Vec::with_capacity(split_idx);
    let mut data_params = Vec::with_capacity(data_arity);

    for (idx, arg) in inputs.iter_mut().enumerate() {
      if idx < split_idx {
        fixture_params.push(classify_param(arg, false)?);
      } else {
        let FnArg::Typed(pt) = arg else {
          return Err(syn::Error::new(arg.span(), "test functions cannot take self"));
        };
        if extract_from_attr(&mut pt.attrs)?.is_some() {
          return Err(syn::Error::new(
            pt.span(),
            "`#[from]` is only valid on fixture parameters (which must precede data parameters)",
          ));
        }
        data_params.push(pt.clone());
      }
    }
    Ok((fixture_params, data_params))
  } else {
    // Empty `data = []`: classify leading fixture params with the fallback
    // heuristic and keep the rest as data params on the shared function.
    let mut fixture_params = Vec::new();
    let mut data_params = Vec::new();
    let mut seen_data = false;

    for arg in inputs.iter_mut() {
      if !seen_data {
        let bound = classify_param(arg, true)?;
        if !matches!(bound.binding, ParamBinding::Data) {
          fixture_params.push(bound);
          continue;
        }
        seen_data = true;
      }
      let FnArg::Typed(pt) = arg else {
        return Err(syn::Error::new(arg.span(), "test functions cannot take self"));
      };
      if extract_from_attr(&mut pt.attrs)?.is_some() {
        return Err(syn::Error::new(
          pt.span(),
          "`#[from]` is only valid on fixture parameters (which must precede data parameters)",
        ));
      }
      data_params.push(pt.clone());
    }
    Ok((fixture_params, data_params))
  }
}

/// `#[ferritest_each(data = [("a", 1), ("b", 2)])]` — parameterized test macro.
///
/// Expands a single async test function into one shared helper plus N
/// registered tests, one per data row. Fixture parameters (`TestContext`,
/// `&T`, `Arc<T>`) come first; the remaining parameters receive the row values.
/// Accepts every `#[ferritest]` argument (`retries`, `tag`, `lock`, `serial`,
/// `skip`, `viewport`, ...), as well as `#[ignore]` and `#[should_panic]`,
/// applied to every generated test.
///
/// ```ignore
/// #[ferritest_each(data = [("admin", "admin@example.com"), ("guest", "guest@example.com")], tag = "auth")]
/// async fn login(page: &Page, role: &str, email: &str) {
///     page.goto(&format!("/login?role={role}")).await?;
/// }
/// ```
/// Registers: `login (admin, admin@example.com)` and `login (guest, guest@example.com)`.
///
/// A row may carry its own name, `data = ["admin login" => ("admin", "admin@example.com"), ...]`,
/// which registers `login (admin login)`.
#[proc_macro_attribute]
pub fn ferritest_each(attr: TokenStream, item: TokenStream) -> TokenStream {
  let args = parse_macro_input!(attr as FerritestEachArgs);
  let mut input = parse_macro_input!(item as ItemFn);

  let attr_mods = match extract_test_attrs(&mut input.attrs) {
    Ok(m) => m,
    Err(e) => return e.to_compile_error().into(),
  };

  let (fixture_params, data_params) = match split_each_params(&mut input.sig.inputs, &args.data, &input.sig.ident) {
    Ok(pair) => pair,
    Err(e) => return e.to_compile_error().into(),
  };

  let fn_name = &input.sig.ident;
  let fn_name_str = fn_name.to_string();
  let vis = &input.vis;
  let attrs = &input.attrs;

  let (binding_stmts, fixture_names) = fixture_binding_stmts(&fixture_params);
  let body_eval = body_eval_tokens(&input.sig.output, &input.block);

  let mut annotations = args.common.annotations();
  if let Some(ignore_tok) = ignore_annotation_tokens(&attr_mods.ignore) {
    annotations.push(ignore_tok);
  }
  let retries_expr = option_tokens(args.common.retries);
  let timeout_ms_expr = option_tokens(args.common.timeout_ms);
  let use_options_expr = option_tokens(args.common.use_options_json());
  let (line_expr, column_expr) = source_position(fn_name);
  let should_panic_expected = attr_mods.should_panic.as_ref().map(should_panic_expected_tokens);

  let mut submissions = Vec::with_capacity(args.data.len());
  for (row_idx, EachRow { name, values: row, .. }) in args.data.iter().enumerate() {
    let suffix = name.clone().unwrap_or_else(|| {
      row
        .iter()
        .map(|e| quote!(#e).to_string().replace('"', ""))
        .collect::<Vec<_>>()
        .join(", ")
    });
    let test_name = format!("{fn_name_str} ({suffix})");
    let row_index = u32::try_from(row_idx).unwrap_or(u32::MAX);
    let fixture_array = fixture_names.iter().map(|f| quote! { #f });
    let row_call = if row.is_empty() {
      quote! { #fn_name(__pool) }
    } else {
      quote! { #fn_name(__pool, #(#row),*) }
    };
    let test_expr = if let Some(expected_expr) = &should_panic_expected {
      quote! { ::ferridriver_test::assert_should_panic(#expected_expr, #row_call) }
    } else {
      row_call
    };

    submissions.push(quote! {
      ::ferridriver_test::inventory::submit! {
        ::ferridriver_test::discovery::TestRegistration {
          file: ::core::file!(),
          line: #line_expr,
          column: #column_expr,
          index: #row_index,
          module_path: ::core::module_path!(),
          name: #test_name,
          fixture_requests: &[#(#fixture_array),*],
          annotations: || ::std::vec![#(#annotations),*],
          timeout_ms: #timeout_ms_expr,
          retries: #retries_expr,
          use_options: #use_options_expr,
          test_fn: |__pool| ::std::boxed::Box::pin(#test_expr),
        }
      }
    });
  }

  let unused_guard = if args.data.is_empty() {
    quote! { const _: () = { let _ = #fn_name; }; }
  } else {
    quote! {}
  };

  let expanded = quote! {
    #(#attrs)*
    #vis async fn #fn_name(
      __pool: ::ferridriver_test::fixture::FixturePool,
      #(#data_params),*
    ) -> ::std::result::Result<(), ::ferridriver_test::model::TestFailure> {
      #(#binding_stmts)*
      #body_eval
    }
    #unused_guard
    #(#submissions)*
  };

  expanded.into()
}

// ── Fixture macro ──

/// Fixture lifecycle scope, parsed from `scope = "..."`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FixtureScopeArg {
  Test,
  Worker,
  Global,
}

/// Attribute arguments: `#[fixture(scope = "worker", auto, timeout = "10s")]`.
struct FixtureArgs {
  scope: FixtureScopeArg,
  auto: bool,
  timeout_ms: Option<u64>,
}

impl Parse for FixtureArgs {
  fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
    let mut args = Self {
      scope: FixtureScopeArg::Test,
      auto: false,
      timeout_ms: None,
    };
    let metas = Punctuated::<Meta, Token![,]>::parse_terminated(input)?;
    for meta in metas {
      match &meta {
        Meta::NameValue(nv) => {
          let ident = nv.path.get_ident().map_or_default(ToString::to_string);
          match ident.as_str() {
            "scope" => {
              let (val, span) = lit_str_spanned(nv)?;
              args.scope = match val.as_str() {
                "test" => FixtureScopeArg::Test,
                "worker" => FixtureScopeArg::Worker,
                "global" => FixtureScopeArg::Global,
                other => {
                  return Err(syn::Error::new(
                    span,
                    format!("unknown fixture scope '{other}' (use \"test\", \"worker\", or \"global\")"),
                  ));
                },
              };
            },
            "timeout" => {
              let (val, span) = lit_str_spanned(nv)?;
              args.timeout_ms = Some(parse_duration_str(&val, span)?);
            },
            _ => {
              return Err(syn::Error::new_spanned(
                &nv.path,
                format!("unknown fixture attribute: {ident}"),
              ));
            },
          }
        },
        Meta::Path(p) => {
          let ident = p.get_ident().map_or_default(ToString::to_string);
          match ident.as_str() {
            "auto" => args.auto = true,
            _ => return Err(syn::Error::new_spanned(p, format!("unknown fixture flag: {ident}"))),
          }
        },
        Meta::List(_) => {
          return Err(syn::Error::new_spanned(&meta, "unexpected nested attribute"));
        },
      }
    }
    Ok(args)
  }
}

/// How a `#[fixture]` function's return type should be unwrapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FixtureReturnInfo {
  is_result: bool,
  is_fixture_guard: bool,
}

fn type_is_fixture_guard(ty: &Type) -> bool {
  matches!(
    ty,
    Type::Path(tp) if tp.path.segments.last().is_some_and(|s| s.ident == "Fixture")
  )
}

/// Inspect a `#[fixture]` fn's return type to distinguish infallible returns
/// (`T`, `Fixture<T>`, `()`) from fallible returns (`Result<T, E>`,
/// `Result<Fixture<T>, E>`).
fn inspect_fixture_return(output: &syn::ReturnType) -> FixtureReturnInfo {
  let syn::ReturnType::Type(_, ty) = output else {
    return FixtureReturnInfo {
      is_result: false,
      is_fixture_guard: false,
    };
  };
  let Type::Path(tp) = ty.as_ref() else {
    return FixtureReturnInfo {
      is_result: false,
      is_fixture_guard: false,
    };
  };
  let Some(last_seg) = tp.path.segments.last() else {
    return FixtureReturnInfo {
      is_result: false,
      is_fixture_guard: false,
    };
  };
  if last_seg.ident == "Result" {
    let is_fixture_guard = match &last_seg.arguments {
      syn::PathArguments::AngleBracketed(ab) => ab
        .args
        .iter()
        .find_map(|a| {
          if let syn::GenericArgument::Type(t) = a {
            Some(t)
          } else {
            None
          }
        })
        .is_some_and(type_is_fixture_guard),
      _ => false,
    };
    FixtureReturnInfo {
      is_result: true,
      is_fixture_guard,
    }
  } else {
    FixtureReturnInfo {
      is_result: false,
      is_fixture_guard: last_seg.ident == "Fixture",
    }
  }
}

/// Build the dependency-resolution statements, call-argument idents, and
/// dependency name list for a `#[fixture]` setup closure.
fn fixture_setup_bindings(
  params: &[BoundParam],
  fn_name_str: &str,
) -> (Vec<proc_macro2::TokenStream>, Vec<syn::Ident>, Vec<String>) {
  let call_args: Vec<syn::Ident> = (0..params.len()).map(|i| format_ident!("__ferri_arg{}", i)).collect();
  let mut setup_stmts = Vec::new();
  if !params.is_empty() {
    setup_stmts.push(quote! {
      let __ferri_ctx = ::ferridriver_test::TestContext::new(::core::clone::Clone::clone(&__pool));
    });
  }
  let mut dependency_names = Vec::new();
  for ((idx, p), arg_ident) in params.iter().enumerate().zip(&call_args) {
    match &p.binding {
      ParamBinding::Context => {
        setup_stmts.push(quote! { let #arg_ident = ::core::clone::Clone::clone(&__ferri_ctx); });
      },
      ParamBinding::Fixture {
        inner,
        name,
        mode: FixturePassMode::Arc,
        ..
      } => {
        dependency_names.push(name.clone());
        setup_stmts.push(quote! {
          let #arg_ident: ::std::sync::Arc<#inner> = __ferri_ctx.get::<#inner>(#name).await.map_err(|__e| {
            ::ferridriver_test::__ferridriver::error::FerriError::backend(::std::format!(
              "fixture '{}' dependency '{}' failed: {}", #fn_name_str, #name, __e
            ))
          })?;
        });
      },
      ParamBinding::Fixture {
        inner,
        declared,
        name,
        mode: FixturePassMode::Ref,
      } => {
        dependency_names.push(name.clone());
        let arc_ident = format_ident!("__ferri_arc{}", idx);
        setup_stmts.push(quote! {
          let #arc_ident: ::std::sync::Arc<#inner> = __ferri_ctx.get::<#inner>(#name).await.map_err(|__e| {
            ::ferridriver_test::__ferridriver::error::FerriError::backend(::std::format!(
              "fixture '{}' dependency '{}' failed: {}", #fn_name_str, #name, __e
            ))
          })?;
          let #arg_ident: &#declared = ::std::ops::Deref::deref(&#arc_ident);
        });
      },
      ParamBinding::Data => {},
    }
  }
  (setup_stmts, call_args, dependency_names)
}

/// `#[fixture]` — register a custom, dependency-injected, scoped fixture.
///
/// The function takes fixture parameters like a test (`TestContext` for
/// dynamic access, `&T` or `Arc<T>` to resolve another fixture by parameter
/// name or `#[from("name")]`) and returns either an infallible value (`T` or
/// `Fixture<T>`) or a fallible `Result<T, E>` / `Result<Fixture<T>, E>`; it may
/// be an `async fn` or a plain `fn`. The resolved value is shared as `Arc<T>`
/// and retrieved from a test (or another fixture) via `&T`, `Arc<T>`, or
/// `ctx.get::<T>("fixture_name")`.
///
/// ```ignore
/// use ferridriver_test::prelude::*;
///
/// #[fixture(scope = "test")]
/// fn seeded_users() -> Vec<String> {
///     vec!["alice".into(), "bob".into()]
/// }
///
/// #[ferritest]
/// async fn shows_users(seeded_users: &[String]) {
///     assert_eq!(seeded_users.len(), 2);
/// }
/// ```
#[proc_macro_attribute]
pub fn fixture(attr: TokenStream, item: TokenStream) -> TokenStream {
  let args = parse_macro_input!(attr as FixtureArgs);
  let mut input = parse_macro_input!(item as ItemFn);

  let params: Vec<BoundParam> = match input
    .sig
    .inputs
    .iter_mut()
    .map(|arg| classify_param(arg, false))
    .collect()
  {
    Ok(p) => p,
    Err(e) => return e.to_compile_error().into(),
  };

  let fn_name = &input.sig.ident;
  let fn_name_str = fn_name.to_string();
  let builder_ident = format_ident!("__ferridriver_fixture_build_{}", fn_name);

  let scope_tok = match args.scope {
    FixtureScopeArg::Test => quote! { ::ferridriver_test::fixture::FixtureScope::Test },
    FixtureScopeArg::Worker => quote! { ::ferridriver_test::fixture::FixtureScope::Worker },
    FixtureScopeArg::Global => quote! { ::ferridriver_test::fixture::FixtureScope::Global },
  };
  let timeout_ms = args.timeout_ms.unwrap_or(10_000);
  let auto = args.auto;

  let (setup_stmts, call_args, dependency_names) = fixture_setup_bindings(&params, &fn_name_str);
  let dependency_array = dependency_names
    .iter()
    .map(|d| quote! { ::std::string::String::from(#d) });

  let ret_info = inspect_fixture_return(&input.sig.output);
  let await_value = input.sig.asyncness.map(|_| quote! { .await });
  let invoke_expr = if ret_info.is_result {
    quote! {
      let __value = #fn_name(#(#call_args),*)#await_value.map_err(|__e| {
        ::ferridriver_test::__ferridriver::error::FerriError::backend(::std::format!(
          "fixture '{}' failed: {}", #fn_name_str, __e
        ))
      })?;
    }
  } else {
    quote! {
      let __value = #fn_name(#(#call_args),*)#await_value;
    }
  };

  let unwrap_guard = if ret_info.is_fixture_guard {
    quote! {
      let (__value, __teardown) = __value.into_parts();
      let __value = ::ferridriver_test::fixture::erase(::std::sync::Arc::new(__value));
      if let ::std::option::Option::Some(__td) = __teardown {
        __pool.register_teardown(#fn_name_str, ::std::sync::Arc::clone(&__value), __td);
      }
    }
  } else {
    quote! { let __value = ::ferridriver_test::fixture::erase(::std::sync::Arc::new(__value)); }
  };

  let expanded = quote! {
    // Keep the user's function callable (with `#[from]` attributes stripped).
    #input

    #[doc(hidden)]
    fn #builder_ident() -> ::ferridriver_test::fixture::FixtureDef {
      ::ferridriver_test::fixture::FixtureDef {
        name: ::std::string::String::from(#fn_name_str),
        scope: #scope_tok,
        dependencies: ::std::vec![#(#dependency_array),*],
        setup: ::std::sync::Arc::new(|__pool: ::ferridriver_test::fixture::FixturePool| {
          ::std::boxed::Box::pin(async move {
            #(#setup_stmts)*
            #invoke_expr
            #unwrap_guard
            ::std::result::Result::Ok(__value)
          })
        }),
        teardown: ::std::option::Option::None,
        timeout: ::std::time::Duration::from_millis(#timeout_ms),
        auto: #auto,
      }
    }

    ::ferridriver_test::inventory::submit! {
      ::ferridriver_test::discovery::FixtureRegistration {
        name: #fn_name_str,
        module_path: ::core::module_path!(),
        build: #builder_ident,
      }
    }
  };

  expanded.into()
}

// ── Suite mode macro ──

/// Suite execution mode parsed from `mode = "..."`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuiteModeArg {
  Serial,
  Parallel,
}

/// `mode = "..."` plus the `#[ferritest]` arguments that make sense for
/// every test of a module.
#[derive(Default)]
struct SuiteArgs {
  mode: Option<SuiteModeArg>,
  tests: FerritestArgs,
}

impl Parse for SuiteArgs {
  fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
    let mut args = Self::default();
    let metas = Punctuated::<Meta, Token![,]>::parse_terminated(input)?;
    for meta in metas {
      match &meta {
        Meta::NameValue(nv) if nv.path.is_ident("mode") => {
          let (val, span) = lit_str_spanned(nv)?;
          args.mode = Some(match val.as_str() {
            "serial" => SuiteModeArg::Serial,
            "parallel" => SuiteModeArg::Parallel,
            other => {
              return Err(syn::Error::new(
                span,
                format!("unknown suite mode '{other}' (use \"serial\" or \"parallel\")"),
              ));
            },
          });
        },
        Meta::Path(path) if path.is_ident("serial") => {
          return Err(syn::Error::new_spanned(
            path,
            "use `mode = \"serial\"` to run the suite in order, or `lock = \"serial\"` to keep its tests from \
             overlapping others with that lock",
          ));
        },
        _ => args.tests.apply_meta(&meta)?,
      }
    }
    Ok(args)
  }
}

/// `#[ferritest_suite(mode = "serial")]` — set the execution mode of every
/// `#[ferritest]` in the annotated module. A serial suite is dispatched as
/// one batch to a single worker, runs in source order, and skips the rest
/// on first failure. The default (no attribute) is parallel.
///
/// Every `#[ferritest]` argument is accepted too and applies to each test in
/// the module and in the modules inside it: tags, locks and conditions add
/// up, while a `timeout`, `retries` or context override closer to the test
/// wins.
///
/// ```ignore
/// #[ferritest_suite(mode = "serial", viewport = "390x844", tag = "smoke", timeout = "60s")]
/// mod payment_flow {
///     use ferridriver_test::prelude::*;
///
///     #[ferritest]
///     async fn initiate(page: &Page) { /* ... */ }
///     #[ferritest]
///     async fn verify_receipt(page: &Page) { /* runs only if initiate passed */ }
/// }
/// ```
#[proc_macro_attribute]
pub fn ferritest_suite(attr: TokenStream, item: TokenStream) -> TokenStream {
  let args = parse_macro_input!(attr as SuiteArgs);
  let mut module = parse_macro_input!(item as ItemMod);

  let Some((_, ref mut items)) = module.content else {
    return syn::Error::new_spanned(
      &module,
      "#[ferritest_suite] requires an inline module body `mod name { ... }`",
    )
    .to_compile_error()
    .into();
  };

  let mode_tok = option_tokens(args.mode.map(|mode| match mode {
    SuiteModeArg::Serial => quote! { ::ferridriver_test::model::SuiteMode::Serial },
    SuiteModeArg::Parallel => quote! { ::ferridriver_test::model::SuiteMode::Parallel },
  }));
  let annotations = args.tests.annotations();
  let retries_expr = option_tokens(args.tests.retries);
  let timeout_ms_expr = option_tokens(args.tests.timeout_ms);
  let use_options_expr = option_tokens(args.tests.use_options_json());

  // Inject the registration INSIDE the module so `module_path!()` resolves
  // to this module's path — the same key `#[ferritest]` registrations derive
  // their suite name from.
  let submit: syn::Item = parse_quote! {
    ::ferridriver_test::inventory::submit! {
      ::ferridriver_test::discovery::SuiteRegistration {
        module_path: ::core::module_path!(),
        mode: #mode_tok,
        annotations: || ::std::vec![#(#annotations),*],
        timeout_ms: #timeout_ms_expr,
        retries: #retries_expr,
        use_options: #use_options_expr,
      }
    }
  };
  items.push(submit);

  quote! { #module }.into()
}

// ── Hook macros ──

/// Shared implementation for all four hook macros.
fn hook_impl(
  macro_name: &str,
  kind_tag: &str,
  is_suite_hook: bool,
  attr: TokenStream,
  item: TokenStream,
) -> TokenStream {
  if !attr.is_empty() {
    let tokens = proc_macro2::TokenStream::from(attr);
    return syn::Error::new_spanned(tokens, format!("#[{macro_name}] does not accept any arguments"))
      .to_compile_error()
      .into();
  }

  let mut input = parse_macro_input!(item as ItemFn);
  let params: Vec<BoundParam> = match input
    .sig
    .inputs
    .iter_mut()
    .map(|arg| classify_param(arg, false))
    .collect()
  {
    Ok(p) => p,
    Err(e) => return e.to_compile_error().into(),
  };

  let fn_name = &input.sig.ident;
  let vis = &input.vis;
  let attrs = &input.attrs;
  let kind_ident = format_ident!("{}", kind_tag);

  let (binding_stmts, _) = fixture_binding_stmts(&params);
  let (line_expr, _) = source_position(fn_name);
  let body_eval = body_eval_tokens(&input.sig.output, &input.block);

  if is_suite_hook {
    // before_all / after_all: fn(FixturePool) -> Result
    let expanded = quote! {
      #(#attrs)*
      #vis fn #fn_name(__pool: ::ferridriver_test::fixture::FixturePool)
        -> ::std::pin::Pin<::std::boxed::Box<dyn ::std::future::Future<Output = ::std::result::Result<(), ::ferridriver_test::model::TestFailure>> + ::std::marker::Send>>
      {
        ::std::boxed::Box::pin(async move {
          #(#binding_stmts)*
          #body_eval
        })
      }

      ::ferridriver_test::inventory::submit! {
        ::ferridriver_test::discovery::HookRegistration {
          module_path: ::core::module_path!(),
          line: #line_expr,
          suite_hook_fn: ::std::option::Option::Some(#fn_name),
          each_hook_fn: ::std::option::Option::None,
          kind: ::ferridriver_test::discovery::HookKindTag::#kind_ident,
        }
      }
    };
    expanded.into()
  } else {
    // before_each / after_each: fn(FixturePool, Arc<TestInfo>) -> Result
    let expanded = quote! {
      #(#attrs)*
      #vis fn #fn_name(
        __pool: ::ferridriver_test::fixture::FixturePool,
        __info: ::std::sync::Arc<::ferridriver_test::model::TestInfo>,
      ) -> ::std::pin::Pin<::std::boxed::Box<dyn ::std::future::Future<Output = ::std::result::Result<(), ::ferridriver_test::model::TestFailure>> + ::std::marker::Send>>
      {
        ::std::boxed::Box::pin(async move {
          #(#binding_stmts)*
          #body_eval
        })
      }

      ::ferridriver_test::inventory::submit! {
        ::ferridriver_test::discovery::HookRegistration {
          module_path: ::core::module_path!(),
          line: #line_expr,
          suite_hook_fn: ::std::option::Option::None,
          each_hook_fn: ::std::option::Option::Some(#fn_name),
          kind: ::ferridriver_test::discovery::HookKindTag::#kind_ident,
        }
      }
    };
    expanded.into()
  }
}

/// Runs once before all tests in the containing module (suite).
///
/// ```ignore
/// mod my_suite {
///     use ferridriver_test::prelude::*;
///
///     #[before_all]
///     async fn setup(ctx: TestContext) {
///         // seed database, etc.
///     }
///
///     #[ferritest]
///     async fn test_one(page: &Page) { ... }
/// }
/// ```
#[proc_macro_attribute]
pub fn before_all(attr: TokenStream, item: TokenStream) -> TokenStream {
  hook_impl("before_all", "BeforeAll", true, attr, item)
}

/// Runs once after all tests in the containing module (suite).
#[proc_macro_attribute]
pub fn after_all(attr: TokenStream, item: TokenStream) -> TokenStream {
  hook_impl("after_all", "AfterAll", true, attr, item)
}

/// Runs before each test in the containing module (suite).
///
/// ```ignore
/// mod my_suite {
///     use ferridriver_test::prelude::*;
///
///     #[before_each]
///     async fn login(page: &Page) {
///         page.goto("/login").await?;
///     }
///
///     #[ferritest]
///     async fn dashboard_test(page: &Page) { ... }
/// }
/// ```
#[proc_macro_attribute]
pub fn before_each(attr: TokenStream, item: TokenStream) -> TokenStream {
  hook_impl("before_each", "BeforeEach", false, attr, item)
}

/// Runs after each test in the containing module (suite), even on failure.
#[proc_macro_attribute]
pub fn after_each(attr: TokenStream, item: TokenStream) -> TokenStream {
  hook_impl("after_each", "AfterEach", false, attr, item)
}

#[cfg(test)]
mod tests {
  use proc_macro2::Span;
  use syn::parse_str;

  use super::*;

  #[test]
  fn parse_duration_handles_ms_s_m_and_bare_ms() {
    let span = Span::call_site();
    assert_eq!(parse_duration_str("500ms", span).unwrap(), 500);
    assert_eq!(parse_duration_str("0ms", span).unwrap(), 0);
    assert_eq!(parse_duration_str(" 250 ms ", span).unwrap(), 250);
    assert_eq!(parse_duration_str("2s", span).unwrap(), 2_000);
    assert_eq!(parse_duration_str("30s", span).unwrap(), 30_000);
    assert_eq!(parse_duration_str("5m", span).unwrap(), 300_000);
    assert_eq!(parse_duration_str("100", span).unwrap(), 100);
  }

  #[test]
  fn parse_duration_rejects_invalid_values() {
    let span = Span::call_site();
    for bad in ["", "abc", "-5s", "5h", "ms", "s", "m", "999999999999999999m"] {
      assert!(parse_duration_str(bad, span).is_err(), "expected error for {bad:?}");
    }
  }

  #[test]
  fn ferritest_args_parses_timeout_lock_and_serial() {
    let args: FerritestArgs = parse_str(r#"timeout = "500ms", lock = "db", serial, tag = "smoke""#).unwrap();
    assert_eq!(args.timeout_ms, Some(500));
    assert_eq!(args.locks, vec!["db".to_string(), "serial".to_string()]);
    assert_eq!(args.tags, vec!["smoke".to_string()]);

    let mins: FerritestArgs = parse_str(r#"timeout = "5m""#).unwrap();
    assert_eq!(mins.timeout_ms, Some(300_000));
  }

  #[test]
  fn an_annotation_that_would_never_apply_is_refused() {
    let refusal = |attribute: &str| {
      parse_str::<FerritestArgs>(attribute)
        .err()
        .map_or_default(|error| error.to_string())
    };
    let skip = refusal(r#"skip = "flaky on CI""#);
    assert!(skip.contains("unknown condition `flaky on CI`"), "{skip}");
    assert!(skip.contains(r#"`skip = "ci | flaky on CI"`"#), "{skip}");
    assert!(skip.contains(r#"`#[ignore = "flaky on CI"]`"#), "{skip}");
    assert!(refusal(r#"fixme = "firefox+slow box | JIRA-1""#).contains("`slow box`"));
    assert!(refusal(r#"slow = "env:""#).contains("a bare `slow`"));
    assert!(refusal(r#"fail = """#).contains("this `fail` would never apply"));
  }

  #[test]
  fn an_annotation_splits_its_condition_from_the_reason() {
    for (text, expected, why) in [
      ("webkit", "webkit", None),
      (
        "!chromium + ci | flaky compositor",
        "!chromium + ci",
        Some("flaky compositor"),
      ),
      ("env:NO_GPU", "env:NO_GPU", None),
    ] {
      let args: FerritestArgs = parse_str(&format!("skip = {text:?}")).unwrap();
      let Some(Condition::When { condition, reason }) = args.skip else {
        panic!("{text} is conditional");
      };
      assert_eq!((condition.as_str(), reason.as_deref()), (expected, why));
    }
  }

  #[test]
  fn fixture_args_rejects_non_string_scope_and_timeout() {
    assert!(parse_str::<FixtureArgs>("scope = 123").is_err());
    assert!(parse_str::<FixtureArgs>("timeout = 5000").is_err());
    assert!(parse_str::<FixtureArgs>(r#"scope = "invalid""#).is_err());

    let ok: FixtureArgs = parse_str(r#"scope = "worker", auto, timeout = "500ms""#).unwrap();
    assert_eq!(ok.scope, FixtureScopeArg::Worker);
    assert!(ok.auto);
    assert_eq!(ok.timeout_ms, Some(500));
  }

  #[test]
  fn suite_args_rejects_non_string_mode() {
    assert!(parse_str::<SuiteArgs>("mode = 123").is_err());
    assert!(parse_str::<SuiteArgs>(r#"mode = "bogus""#).is_err());

    let serial: SuiteArgs = parse_str(r#"mode = "serial""#).unwrap();
    assert_eq!(serial.mode, Some(SuiteModeArg::Serial));
    let parallel: SuiteArgs = parse_str(r#"mode = "parallel""#).unwrap();
    assert_eq!(parallel.mode, Some(SuiteModeArg::Parallel));
  }

  #[test]
  fn suite_args_take_test_arguments_and_leave_the_mode_unset() {
    let args: SuiteArgs = parse_str(r#"viewport = "390x844", tag = "smoke", timeout = "60s""#).unwrap();
    assert_eq!(args.mode, None);
    assert_eq!(args.tests.timeout_ms, Some(60_000));
    assert_eq!(args.tests.tags, ["smoke"]);
    assert!(args.tests.use_options_json().is_some_and(|json| json.contains("390")));

    let error = parse_str::<SuiteArgs>("serial").err().map(|e| e.to_string());
    assert!(error.is_some_and(|e| e.contains("mode = \"serial\"")));
    assert!(parse_str::<SuiteArgs>("bogus = 1").is_err());
  }

  #[test]
  fn each_rows_are_named_in_place() {
    let args: FerritestEachArgs =
      parse_str(r#"data = ["admin login" => ("admin", 1), ("guest", 2), "one" => 3,], tag = "auth""#).unwrap();
    let names: Vec<Option<&str>> = args.data.iter().map(|row| row.name.as_deref()).collect();
    assert_eq!(names, [Some("admin login"), None, Some("one")]);
    let arity: Vec<usize> = args.data.iter().map(|row| row.values.len()).collect();
    assert_eq!(arity, [2, 2, 1]);
    assert_eq!(args.common.tags, ["auth"]);
  }

  #[test]
  fn each_names_list_still_works_but_not_beside_named_rows() {
    let listed: FerritestEachArgs = parse_str(r#"data = [1, 2], names = ["one", "two"]"#).unwrap();
    assert_eq!(listed.data[1].name.as_deref(), Some("two"));
    assert!(parse_str::<FerritestEachArgs>(r#"data = [1, 2], names = ["one"]"#).is_err());
    assert!(parse_str::<FerritestEachArgs>(r#"data = ["one" => 1], names = ["one"]"#).is_err());
    assert!(parse_str::<FerritestEachArgs>("data = [name => 1]").is_err());
  }

  #[test]
  fn inspect_fixture_return_classifies_all_shapes() {
    let parse_ret = |sig: &str| {
      let f: ItemFn = parse_str(sig).unwrap();
      inspect_fixture_return(&f.sig.output)
    };

    assert_eq!(
      parse_ret("fn a() {}"),
      FixtureReturnInfo {
        is_result: false,
        is_fixture_guard: false,
      }
    );
    assert_eq!(
      parse_ret("fn a() -> String { todo!() }"),
      FixtureReturnInfo {
        is_result: false,
        is_fixture_guard: false,
      }
    );
    assert_eq!(
      parse_ret("fn a() -> Fixture<String> { todo!() }"),
      FixtureReturnInfo {
        is_result: false,
        is_fixture_guard: true,
      }
    );
    assert_eq!(
      parse_ret("fn a() -> ferridriver_test::Result<String> { todo!() }"),
      FixtureReturnInfo {
        is_result: true,
        is_fixture_guard: false,
      }
    );
    assert_eq!(
      parse_ret("fn a() -> anyhow::Result<Fixture<DbHandle>> { todo!() }"),
      FixtureReturnInfo {
        is_result: true,
        is_fixture_guard: true,
      }
    );
    assert_eq!(
      parse_ret("fn a() -> std::result::Result<String, Fixture> { todo!() }"),
      FixtureReturnInfo {
        is_result: true,
        is_fixture_guard: false,
      }
    );
  }

  #[test]
  fn classify_param_supports_ref_arc_context_wildcards_and_from() {
    let mut f: ItemFn = parse_str(
      r#"async fn t(
        page: &Page,
        ctx: TestContext,
        users: Arc<Vec<String>>,
        _: &BrowserContext,
        #[from("page")] p: &Page,
        #[from("seeded_users")] _: Arc<Vec<String>>,
      ) {}"#,
    )
    .unwrap();

    let params: Vec<BoundParam> = f
      .sig
      .inputs
      .iter_mut()
      .map(|a| classify_param(a, false).unwrap())
      .collect();
    assert_eq!(params.len(), 6);

    assert!(matches!(
      &params[0].binding,
      ParamBinding::Fixture {
        name,
        mode: FixturePassMode::Ref,
        ..
      } if name == "page"
    ));
    assert!(matches!(&params[1].binding, ParamBinding::Context));
    assert!(matches!(
      &params[2].binding,
      ParamBinding::Fixture {
        name,
        mode: FixturePassMode::Arc,
        ..
      } if name == "users"
    ));
    assert!(matches!(
      &params[3].binding,
      ParamBinding::Fixture {
        name,
        mode: FixturePassMode::Ref,
        ..
      } if name == "context"
    ));
    assert!(matches!(
      &params[4].binding,
      ParamBinding::Fixture {
        name,
        mode: FixturePassMode::Ref,
        ..
      } if name == "page"
    ));
    assert!(matches!(
      &params[5].binding,
      ParamBinding::Fixture {
        name,
        mode: FixturePassMode::Arc,
        ..
      } if name == "seeded_users"
    ));

    // Verify `#[from]` was stripped from the AST parameter attributes.
    if let FnArg::Typed(pt) = &f.sig.inputs[4] {
      assert_eq!(pt.attrs.len(), 0);
    }
  }

  #[test]
  fn a_borrowed_slice_or_str_asks_for_the_owned_fixture() {
    let mut f: ItemFn = parse_str("async fn t(users: &[User], token: &str, count: &u32) {}").unwrap();
    let types: Vec<(String, String)> = f
      .sig
      .inputs
      .iter_mut()
      .map(|arg| match classify_param(arg, false).unwrap().binding {
        ParamBinding::Fixture { inner, declared, .. } => (quote!(#inner).to_string(), quote!(#declared).to_string()),
        _ => panic!("a fixture parameter"),
      })
      .collect();
    let expected = [
      (":: std :: vec :: Vec < User >", "[User]"),
      (":: std :: string :: String", "str"),
      ("u32", "u32"),
    ];
    for ((inner, declared), (want_inner, want_declared)) in types.iter().zip(expected) {
      assert_eq!((inner.as_str(), declared.as_str()), (want_inner, want_declared));
    }
  }

  #[test]
  fn classify_param_rejects_mut_ref_and_unknown_wildcard() {
    let mut mut_ref: ItemFn = parse_str("async fn t(page: &mut Page) {}").unwrap();
    assert!(classify_param(&mut mut_ref.sig.inputs[0], false).is_err());

    let mut unknown_wild: ItemFn = parse_str("async fn t(_: &CustomDb) {}").unwrap();
    assert!(classify_param(&mut unknown_wild.sig.inputs[0], false).is_err());
  }

  #[test]
  fn extract_test_attrs_strips_ignore_and_should_panic() {
    let mut f: ItemFn = parse_str(
      r#"
      /// doc kept
      #[ignore = "flaky upstream"]
      #[should_panic(expected = "boom")]
      async fn t() {}
      "#,
    )
    .unwrap();

    let mods = extract_test_attrs(&mut f.attrs).unwrap();
    assert_eq!(mods.ignore, IgnoreAttr::WithReason("flaky upstream".to_string()));
    assert_eq!(
      mods.should_panic.as_ref().and_then(|s| s.expected.as_deref()),
      Some("boom")
    );
    // Only the doc comment remains.
    assert_eq!(f.attrs.len(), 1);
    assert!(f.attrs[0].path().is_ident("doc"));
  }

  #[test]
  fn split_each_params_handles_ref_fixtures_and_ref_data() {
    let mut f: ItemFn = parse_str("async fn login(page: &Page, role: &str, count: usize) {}").unwrap();
    let args: FerritestEachArgs = parse_str(r#"data = [("admin", 1), ("guest", 2)]"#).unwrap();
    let (fixtures, data) = split_each_params(&mut f.sig.inputs, &args.data, &f.sig.ident).unwrap();

    assert_eq!(fixtures.len(), 1);
    assert!(matches!(
      &fixtures[0].binding,
      ParamBinding::Fixture {
        name,
        mode: FixturePassMode::Ref,
        ..
      } if name == "page"
    ));
    assert_eq!(data.len(), 2);
  }
}
