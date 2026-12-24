//! The arguments of `#[ferritest]`.

use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Expr, Lit, Meta, Token};

use super::condition::Condition;

/// Attribute arguments shared by `#[ferritest]` and `#[ferritest_each]`:
/// `retries`, `timeout`, `tag`, `lock`, `serial`, `skip`/`slow`/`fixme`/`fail`,
/// `only`, `info`, plus context overrides (`viewport`, `locale`, ... or raw
/// `use_options` JSON).
#[derive(Default)]
pub(super) struct FerritestArgs {
  pub(super) retries: Option<u32>,
  pub(super) timeout_ms: Option<u64>,
  pub(super) tags: Vec<String>,
  pub(super) locks: Vec<String>,
  pub(super) skip: Option<Condition>,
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

pub(super) fn option_tokens<T: quote::ToTokens>(value: Option<T>) -> proc_macro2::TokenStream {
  value.map_or_else(
    || quote! { ::std::option::Option::None },
    |v| quote! { ::std::option::Option::Some(#v) },
  )
}

pub(super) fn lit_str_spanned(nv: &syn::MetaNameValue) -> syn::Result<(String, proc_macro2::Span)> {
  if let Expr::Lit(lit) = &nv.value
    && let Lit::Str(s) = &lit.lit
  {
    return Ok((s.value(), s.span()));
  }
  Err(syn::Error::new(nv.value.span(), "expected a string literal"))
}

pub(super) fn lit_str(nv: &syn::MetaNameValue) -> syn::Result<String> {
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
  pub(super) fn apply_meta(&mut self, meta: &Meta) -> syn::Result<()> {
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
  pub(super) fn use_options_json(&self) -> Option<String> {
    if self.use_raw.is_none() && self.use_structured.is_empty() {
      return None;
    }
    let mut merged = self.use_raw.clone().unwrap_or_default();
    for (k, v) in &self.use_structured {
      merged.insert(k.clone(), v.clone());
    }
    Some(serde_json::Value::Object(merged).to_string())
  }

  pub(super) fn annotations(&self) -> Vec<proc_macro2::TokenStream> {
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

pub(super) fn parse_duration_str(s: &str, span: proc_macro2::Span) -> syn::Result<u64> {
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
