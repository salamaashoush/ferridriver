//! The arguments of `#[ferritest_suite]`.

use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Meta, Token};

use super::args::{FerritestArgs, lit_str_spanned};

/// Suite execution mode parsed from `mode = "..."`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SuiteModeArg {
  Serial,
  Parallel,
}

/// `mode = "..."` plus the `#[ferritest]` arguments that make sense for
/// every test of a module.
#[derive(Default)]
pub(super) struct SuiteArgs {
  pub(super) mode: Option<SuiteModeArg>,
  pub(super) tests: FerritestArgs,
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
