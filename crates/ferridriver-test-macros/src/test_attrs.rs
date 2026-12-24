//! Rust's own `#[ignore]` and `#[should_panic]`.

use quote::quote;
use syn::Meta;

use super::args::{lit_str, option_tokens};

pub(super) struct ShouldPanic {
  pub(super) expected: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) enum IgnoreAttr {
  #[default]
  NotIgnored,
  Bare,
  WithReason(String),
}

#[derive(Default)]
pub(super) struct TestAttrModifiers {
  pub(super) ignore: IgnoreAttr,
  pub(super) should_panic: Option<ShouldPanic>,
}

/// Parse and strip `#[ignore]` and `#[should_panic]` from a test function's
/// attributes so they translate into runner annotations / panic wrappers
/// instead of triggering `unused_attribute` warnings on the generated async fn.
pub(super) fn extract_test_attrs(attrs: &mut Vec<syn::Attribute>) -> syn::Result<TestAttrModifiers> {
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

pub(super) fn ignore_annotation_tokens(ignore: &IgnoreAttr) -> Option<proc_macro2::TokenStream> {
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

pub(super) fn should_panic_expected_tokens(sp: &ShouldPanic) -> proc_macro2::TokenStream {
  option_tokens(sp.expected.as_deref())
}
