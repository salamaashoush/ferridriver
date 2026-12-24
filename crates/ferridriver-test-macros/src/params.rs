//! Parameters that name fixtures, and how they are bound to them.

use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{FnArg, Pat, Type, parse_quote};

/// Whether a fixture is injected as `Arc<T>` or as a shared reference `&T`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FixturePassMode {
  Arc,
  Ref,
}

/// How one test / fixture / hook parameter is bound.
pub(super) enum ParamBinding {
  /// `ctx: TestContext` — dynamic fixture access.
  Context,
  /// `page: Page` or `page: &Page` — resolves the fixture by name.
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

pub(super) struct BoundParam {
  pat: Pat,
  pub(super) binding: ParamBinding,
}

/// Extract and strip any `#[from("fixture_name")]` attribute on a parameter.
pub(super) fn extract_from_attr(attrs: &mut Vec<syn::Attribute>) -> syn::Result<Option<String>> {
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
    "BrowserContext" => Some("context"),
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

pub(super) fn classify_param(arg: &mut FnArg, allow_data: bool) -> syn::Result<BoundParam> {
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
pub(super) fn fixture_binding_stmts(params: &[BoundParam]) -> (Vec<proc_macro2::TokenStream>, Vec<String>) {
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
        stmts.push(quote! {
          let #arc_ident: ::std::sync::Arc<#inner> = __ferri_ctx.get::<#inner>(#name).await?;
          let #pat: &#declared = ::std::ops::Deref::deref(&#arc_ident);
        });
      },
      ParamBinding::Data => {},
    }
  }
  (stmts, names)
}
