//! The rows of `#[ferritest_each]`.

use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Expr, FnArg, Lit, Meta, Token};

use super::args::FerritestArgs;
use super::params::{BoundParam, ParamBinding, classify_param, extract_from_attr};

/// Arguments for `#[ferritest_each]`: `data = [...]` plus every common
/// `#[ferritest]` argument (`retries`, `tag`, `skip`, `viewport`, ...).
pub(super) struct FerritestEachArgs {
  pub(super) data: Vec<EachRow>,
  pub(super) common: FerritestArgs,
}

/// One row of `data`: `(a, b)`, `a`, or either after `"name" =>`.
pub(super) struct EachRow {
  /// Shown instead of the suffix derived from the values.
  pub(super) name: Option<String>,
  pub(super) values: Vec<Expr>,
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
pub(super) fn split_each_params(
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
