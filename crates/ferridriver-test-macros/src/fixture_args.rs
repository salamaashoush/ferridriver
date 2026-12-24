//! The arguments and the return type of `#[fixture]`.

use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Meta, Token, Type};

use super::args::{lit_str_spanned, parse_duration_str};
use super::params::{BoundParam, FixturePassMode, ParamBinding};

/// Fixture lifecycle scope, parsed from `scope = "..."`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FixtureScopeArg {
  Test,
  Worker,
  Global,
}

/// Attribute arguments: `#[fixture(scope = "worker", auto, timeout = "10s")]`.
pub(super) struct FixtureArgs {
  pub(super) scope: FixtureScopeArg,
  pub(super) auto: bool,
  pub(super) timeout_ms: Option<u64>,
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
pub(super) struct FixtureReturnInfo {
  pub(super) is_result: bool,
  pub(super) is_fixture_guard: bool,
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
pub(super) fn inspect_fixture_return(output: &syn::ReturnType) -> FixtureReturnInfo {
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
pub(super) fn fixture_setup_bindings(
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
