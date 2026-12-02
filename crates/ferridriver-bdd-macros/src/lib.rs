//! Proc macros for the ferridriver BDD/Cucumber framework.
//!
//! Provides step definition macros that register async handler functions
//! via `inventory` for automatic collection at runtime.
//!
//! ```ignore
//! use ferridriver_bdd::prelude::*;
//!
//! #[given("I navigate to {string}")]
//! async fn navigate(world: &mut BrowserWorld, url: String) {
//!     world.page().goto(&url, None).await.map_err(|e| step_err!("{e}"))?;
//! }
//!
//! #[when("I click {string}")]
//! async fn click(world: &mut BrowserWorld, selector: String) {
//!     world.page().locator(&selector, None).click(None).await.map_err(|e| step_err!("{e}"))?;
//! }
//!
//! #[then("the page title should be {string}")]
//! async fn check_title(world: &mut BrowserWorld, expected: String) {
//!     let title = world.page().title().await.map_err(|e| step_err!("{e}"))?;
//!     assert_eq!(title, expected);
//! }
//! ```

use proc_macro::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{FnArg, ItemFn, Lit, Meta, Pat, Token, parse_macro_input};

// ── Step macro argument parsing ──

struct StepArgs {
  expression: String,
  is_regex: bool,
}

impl Parse for StepArgs {
  fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
    // Try to parse `regex = "pattern"` first.
    if input.peek(syn::Ident) {
      let ident: syn::Ident = input.fork().parse()?;
      if ident == "regex" {
        let _: syn::Ident = input.parse()?;
        let _: Token![=] = input.parse()?;
        let lit: Lit = input.parse()?;
        return match lit {
          Lit::Str(s) => Ok(Self {
            expression: s.value(),
            is_regex: true,
          }),
          _ => Err(syn::Error::new_spanned(lit, "expected a string literal regex pattern")),
        };
      }
    }
    // Otherwise parse as a cucumber expression string.
    let lit: Lit = input.parse()?;
    match lit {
      Lit::Str(s) => Ok(Self {
        expression: s.value(),
        is_regex: false,
      }),
      _ => Err(syn::Error::new_spanned(
        lit,
        "expected a string literal cucumber expression",
      )),
    }
  }
}

// ── Hook macro argument parsing ──

#[derive(Clone, Copy, PartialEq, Eq)]
enum HookScope {
  All,
  Feature,
  Scenario,
  Step,
}

struct HookArgs {
  point: HookScope,
  tags: Option<String>,
  order: i32,
}

impl Parse for HookArgs {
  fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
    let point_ident: syn::Ident = input.parse()?;
    let point = match point_ident.to_string().as_str() {
      "all" => HookScope::All,
      "feature" => HookScope::Feature,
      "scenario" => HookScope::Scenario,
      "step" => HookScope::Step,
      _ => {
        return Err(syn::Error::new_spanned(
          &point_ident,
          "expected one of: all, feature, scenario, step",
        ));
      },
    };

    let mut tags = None;
    let mut order = 0i32;

    if input.peek(Token![,]) {
      let _: Token![,] = input.parse()?;
      let metas = Punctuated::<Meta, Token![,]>::parse_terminated(input)?;
      for meta in metas {
        let Meta::NameValue(nv) = &meta else {
          return Err(syn::Error::new_spanned(
            &meta,
            "expected `key = value` hook attribute (e.g. `tags = \"@smoke\"` or `order = -10`)",
          ));
        };
        let ident = nv.path.get_ident().map_or_default(ToString::to_string);
        match ident.as_str() {
          "tags" => {
            if let syn::Expr::Lit(lit) = &nv.value
              && let Lit::Str(s) = &lit.lit
            {
              tags = Some(s.value());
            } else {
              return Err(syn::Error::new_spanned(
                &nv.value,
                "`tags` attribute value must be a string literal",
              ));
            }
          },
          "order" => {
            order = parse_signed_i32(&nv.value)?;
          },
          _ => {
            return Err(syn::Error::new_spanned(
              &nv.path,
              format!("unknown hook attribute: {ident} (expected `tags` or `order`)"),
            ));
          },
        }
      }
    } else if !input.is_empty() {
      return Err(input.error("expected `,` after hook scope"));
    }

    Ok(Self { point, tags, order })
  }
}

fn parse_signed_i32(expr: &syn::Expr) -> syn::Result<i32> {
  match expr {
    syn::Expr::Lit(lit) => {
      if let Lit::Int(i) = &lit.lit {
        i.base10_parse::<i32>()
      } else {
        Err(syn::Error::new_spanned(expr, "`order` must be an integer literal"))
      }
    },
    syn::Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Neg(_)) => {
      if let syn::Expr::Lit(lit) = unary.expr.as_ref()
        && let Lit::Int(i) = &lit.lit
      {
        format!("-{}", i.base10_digits())
          .parse::<i32>()
          .map_err(|e| syn::Error::new_spanned(expr, format!("invalid i32 `order` value: {e}")))
      } else {
        Err(syn::Error::new_spanned(expr, "`order` must be an integer literal"))
      }
    },
    _ => Err(syn::Error::new_spanned(expr, "`order` must be an integer literal")),
  }
}

fn is_unit_return(output: &syn::ReturnType) -> bool {
  match output {
    syn::ReturnType::Default => true,
    syn::ReturnType::Type(_, ty) => matches!(ty.as_ref(), syn::Type::Tuple(t) if t.elems.is_empty()),
  }
}

fn type_mentions_data_table(ty: &syn::Type) -> bool {
  let s = quote!(#ty).to_string();
  s.contains("DataTable")
}

fn build_body_exec(output: &syn::ReturnType, block: &syn::Block) -> proc_macro2::TokenStream {
  match output {
    out if is_unit_return(out) => quote! {
      #block
      Ok(())
    },
    syn::ReturnType::Type(_, ret_ty) => quote! {
      let __res: #ret_ty = async #block.await;
      __res.map_err(::core::convert::Into::into)
    },
    syn::ReturnType::Default => quote! {
      #block
      Ok(())
    },
  }
}

struct StepBindings {
  params_unused: proc_macro2::TokenStream,
  param_extractions: Vec<proc_macro2::TokenStream>,
  table_binding: proc_macro2::TokenStream,
  docstring_binding: proc_macro2::TokenStream,
  world_binding: proc_macro2::TokenStream,
}

fn build_step_bindings(inputs: &[&FnArg]) -> StepBindings {
  let world_binding = if let Some(FnArg::Typed(pat_type)) = inputs.first() {
    let world_pat = &pat_type.pat;
    quote! { let #world_pat = __world; }
  } else {
    quote! { let _ = __world; }
  };

  let mut param_extractions = Vec::new();
  let mut table_bindings = Vec::new();
  let mut docstring_bindings = Vec::new();
  let mut param_idx = 0usize;

  for arg in inputs.iter().skip(1) {
    let FnArg::Typed(pat_type) = arg else {
      continue;
    };
    let pat = &pat_type.pat;
    let param_type = &pat_type.ty;
    let ident_str = match pat.as_ref() {
      Pat::Ident(pat_ident) => Some(pat_ident.ident.to_string()),
      _ => None,
    };

    let is_table = matches!(ident_str.as_deref(), Some("table" | "data_table")) || type_mentions_data_table(param_type);
    if is_table {
      table_bindings.push(quote! { let #pat = __table; });
      continue;
    }

    let is_docstring = matches!(ident_str.as_deref(), Some("docstring" | "doc_string"));
    if is_docstring {
      docstring_bindings.push(quote! { let #pat = __docstring; });
      continue;
    }

    let idx = param_idx;
    param_extractions.push(quote! {
      let #pat: #param_type = <#param_type as ::ferridriver_bdd::FromStepParam>::from_step_param(
        __params.get(#idx),
        #idx,
      )?;
    });
    param_idx += 1;
  }

  StepBindings {
    params_unused: if param_idx == 0 {
      quote! { let _ = &__params; }
    } else {
      quote! {}
    },
    param_extractions,
    table_binding: if table_bindings.is_empty() {
      quote! { let _ = __table; }
    } else {
      quote! { #(#table_bindings)* }
    },
    docstring_binding: if docstring_bindings.is_empty() {
      quote! { let _ = __docstring; }
    } else {
      quote! { #(#docstring_bindings)* }
    },
    world_binding,
  }
}

// ── Step macro codegen ──

fn generate_step(kind: &str, attr: TokenStream, item: TokenStream) -> TokenStream {
  let args = parse_macro_input!(attr as StepArgs);
  let input = parse_macro_input!(item as ItemFn);

  let fn_name = &input.sig.ident;
  let fn_name_str = fn_name.to_string();
  let vis = &input.vis;
  let attrs = &input.attrs;
  let expression = &args.expression;
  let is_regex = args.is_regex;
  let kind_ident = syn::Ident::new(kind, proc_macro2::Span::call_site());

  let inputs: Vec<_> = input.sig.inputs.iter().collect();
  let StepBindings {
    params_unused,
    param_extractions,
    table_binding,
    docstring_binding,
    world_binding,
  } = build_step_bindings(&inputs);
  let body_exec = build_body_exec(&input.sig.output, &input.block);

  let handler_name = syn::Ident::new(
    &format!("__bdd_step_handler_{fn_name_str}"),
    proc_macro2::Span::call_site(),
  );
  let reg_name = syn::Ident::new(&format!("__bdd_step_reg_{fn_name_str}"), proc_macro2::Span::call_site());

  let expanded = quote! {
    #(#attrs)*
    #vis async fn #fn_name(
      __world: &mut ferridriver_bdd::world::BrowserWorld,
      __params: Vec<ferridriver_bdd::step::StepParam>,
      __table: Option<&ferridriver_bdd::step::DataTable>,
      __docstring: Option<&str>,
    ) -> Result<(), ferridriver_bdd::step::StepError> {
      #params_unused
      #(#param_extractions)*
      #table_binding
      #docstring_binding
      #world_binding
      #body_exec
    }

    fn #handler_name() -> ferridriver_bdd::step::StepHandler {
      std::sync::Arc::new(
        |world, params, table, docstring| {
          Box::pin(#fn_name(world, params, table, docstring))
        },
      )
    }

    ferridriver_bdd::submit_step! {
      #reg_name,
      ferridriver_bdd::step::StepKind::#kind_ident,
      #expression,
      #handler_name,
      regex = #is_regex,
    }
  };

  expanded.into()
}

// ── Hook macro codegen ──

fn hook_point_tokens(prefix: &str, point: HookScope) -> proc_macro2::TokenStream {
  let before = prefix == "Before";
  match point {
    HookScope::All => {
      if before {
        quote! { ferridriver_bdd::hook::HookPoint::BeforeAll }
      } else {
        quote! { ferridriver_bdd::hook::HookPoint::AfterAll }
      }
    },
    HookScope::Feature => {
      if before {
        quote! { ferridriver_bdd::hook::HookPoint::BeforeFeature }
      } else {
        quote! { ferridriver_bdd::hook::HookPoint::AfterFeature }
      }
    },
    HookScope::Scenario => {
      if before {
        quote! { ferridriver_bdd::hook::HookPoint::BeforeScenario }
      } else {
        quote! { ferridriver_bdd::hook::HookPoint::AfterScenario }
      }
    },
    HookScope::Step => {
      if before {
        quote! { ferridriver_bdd::hook::HookPoint::BeforeStep }
      } else {
        quote! { ferridriver_bdd::hook::HookPoint::AfterStep }
      }
    },
  }
}

fn build_hook_fn_and_factory(
  input: &ItemFn,
  point: HookScope,
  handler_name: &syn::Ident,
) -> (proc_macro2::TokenStream, proc_macro2::TokenStream) {
  let fn_name = &input.sig.ident;
  let vis = &input.vis;
  let attrs = &input.attrs;
  let body_exec = build_body_exec(&input.sig.output, &input.block);
  let typed_inputs: Vec<&syn::PatType> = input
    .sig
    .inputs
    .iter()
    .filter_map(|arg| match arg {
      FnArg::Typed(pt) => Some(pt),
      FnArg::Receiver(_) => None,
    })
    .collect();

  if point == HookScope::Step && typed_inputs.len() >= 2 {
    let world_pat = &typed_inputs[0].pat;
    let step_pat = &typed_inputs[1].pat;
    (
      quote! {
        #(#attrs)*
        #vis async fn #fn_name(
          __world: &mut ferridriver_bdd::world::BrowserWorld,
          __step_text: &str,
        ) -> ::std::result::Result<(), ::ferridriver_bdd::FerriError> {
          let #world_pat = __world;
          let #step_pat = __step_text;
          #body_exec
        }
      },
      quote! {
        fn #handler_name() -> ferridriver_bdd::hook::HookHandler {
          ferridriver_bdd::hook::HookHandler::Step(std::sync::Arc::new(|world, step_text| {
            Box::pin(async move { #fn_name(world, step_text).await })
          }))
        }
      },
    )
  } else if !typed_inputs.is_empty() {
    let world_pat = &typed_inputs[0].pat;
    (
      quote! {
        #(#attrs)*
        #vis async fn #fn_name(
          __world: &mut ferridriver_bdd::world::BrowserWorld,
        ) -> ::std::result::Result<(), ::ferridriver_bdd::FerriError> {
          let #world_pat = __world;
          #body_exec
        }
      },
      quote! {
        fn #handler_name() -> ferridriver_bdd::hook::HookHandler {
          ferridriver_bdd::hook::HookHandler::Scenario(std::sync::Arc::new(|world| {
            Box::pin(async move { #fn_name(world).await })
          }))
        }
      },
    )
  } else {
    (
      quote! {
        #(#attrs)*
        #vis async fn #fn_name() -> ::std::result::Result<(), ::ferridriver_bdd::FerriError> {
          #body_exec
        }
      },
      quote! {
        fn #handler_name() -> ferridriver_bdd::hook::HookHandler {
          ferridriver_bdd::hook::HookHandler::Global(std::sync::Arc::new(|| {
            Box::pin(async { #fn_name().await })
          }))
        }
      },
    )
  }
}

fn generate_hook(prefix: &str, attr: TokenStream, item: TokenStream) -> TokenStream {
  let args = parse_macro_input!(attr as HookArgs);
  let input = parse_macro_input!(item as ItemFn);

  let fn_name_str = input.sig.ident.to_string();
  let point = args.point;
  let order = args.order;

  let hook_point = hook_point_tokens(prefix, point);
  let tag_filter_expr = args
    .tags
    .as_ref()
    .map_or_else(|| quote! { None }, |tags| quote! { Some(#tags) });

  let handler_name = syn::Ident::new(
    &format!("__bdd_hook_handler_{fn_name_str}"),
    proc_macro2::Span::call_site(),
  );
  let reg_name = syn::Ident::new(&format!("__bdd_hook_reg_{fn_name_str}"), proc_macro2::Span::call_site());
  let (fn_sig, handler_factory) = build_hook_fn_and_factory(&input, point, &handler_name);

  let expanded = quote! {
    #fn_sig
    #handler_factory

    ferridriver_bdd::submit_hook! {
      #reg_name,
      #hook_point,
      #tag_filter_expr,
      #order,
      #handler_name,
    }
  };

  expanded.into()
}

// ── Custom parameter type macro ──

struct ParamTypeArgs {
  name: String,
  regex: String,
}

impl Parse for ParamTypeArgs {
  fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
    let metas = Punctuated::<Meta, Token![,]>::parse_terminated(input)?;
    let mut name = None;
    let mut regex = None;

    for meta in metas {
      let Meta::NameValue(nv) = &meta else {
        return Err(syn::Error::new_spanned(
          &meta,
          "expected `name = \"...\"` or `regex = \"...\"`",
        ));
      };
      let ident = nv.path.get_ident().map_or_default(ToString::to_string);
      let syn::Expr::Lit(lit) = &nv.value else {
        return Err(syn::Error::new_spanned(
          &nv.value,
          format!("`{ident}` attribute value must be a string literal"),
        ));
      };
      let Lit::Str(s) = &lit.lit else {
        return Err(syn::Error::new_spanned(
          &nv.value,
          format!("`{ident}` attribute value must be a string literal"),
        ));
      };
      match ident.as_str() {
        "name" => name = Some(s.value()),
        "regex" => regex = Some(s.value()),
        _ => {
          return Err(syn::Error::new_spanned(
            &nv.path,
            format!("unknown param_type attribute: {ident} (expected name, regex)"),
          ));
        },
      }
    }

    Ok(Self {
      name: name.ok_or_else(|| syn::Error::new(input.span(), "missing `name` attribute"))?,
      regex: regex.ok_or_else(|| syn::Error::new(input.span(), "missing `regex` attribute"))?,
    })
  }
}

// ── Public proc macro attributes ──

/// Register a Given step definition.
///
/// ```ignore
/// #[given("I navigate to {string}")]
/// async fn navigate(world: &mut BrowserWorld, url: String) {
///     world.page().goto(&url, None).await.map_err(|e| step_err!("{e}"))?;
/// }
/// ```
#[proc_macro_attribute]
pub fn given(attr: TokenStream, item: TokenStream) -> TokenStream {
  generate_step("Given", attr, item)
}

/// Register a When step definition.
///
/// ```ignore
/// #[when("I click {string}")]
/// async fn click(world: &mut BrowserWorld, selector: String) {
///     world.page().locator(&selector, None).click(None).await.map_err(|e| step_err!("{e}"))?;
/// }
/// ```
#[proc_macro_attribute]
pub fn when(attr: TokenStream, item: TokenStream) -> TokenStream {
  generate_step("When", attr, item)
}

/// Register a Then step definition.
///
/// ```ignore
/// #[then("the page title should be {string}")]
/// async fn check_title(world: &mut BrowserWorld, expected: String) {
///     let title = world.page().title().await.map_err(|e| step_err!("{e}"))?;
///     assert_eq!(title, expected);
/// }
/// ```
#[proc_macro_attribute]
pub fn then(attr: TokenStream, item: TokenStream) -> TokenStream {
  generate_step("Then", attr, item)
}

/// Register a keyword-agnostic step definition (matches Given/When/Then).
///
/// ```ignore
/// #[step("I wait {int} second(s)")]
/// async fn wait_seconds(world: &mut BrowserWorld, seconds: i64) {
///     tokio::time::sleep(Duration::from_secs(seconds as u64)).await;
/// }
/// ```
#[proc_macro_attribute]
pub fn step(attr: TokenStream, item: TokenStream) -> TokenStream {
  generate_step("Step", attr, item)
}

/// Register a Before hook.
///
/// ```ignore
/// #[before(scenario)]
/// async fn setup(world: &mut BrowserWorld) { ... }
///
/// #[before(scenario, tags = "@cleanup")]
/// async fn cleanup(world: &mut BrowserWorld) { ... }
///
/// #[before(all)]
/// async fn global_setup() { ... }
/// ```
#[proc_macro_attribute]
pub fn before(attr: TokenStream, item: TokenStream) -> TokenStream {
  generate_hook("Before", attr, item)
}

/// Register an After hook.
///
/// ```ignore
/// #[after(scenario)]
/// async fn teardown(world: &mut BrowserWorld) { ... }
///
/// #[after(scenario, tags = "@cleanup")]
/// async fn cleanup(world: &mut BrowserWorld) { ... }
///
/// #[after(all)]
/// async fn global_teardown() { ... }
/// ```
#[proc_macro_attribute]
pub fn after(attr: TokenStream, item: TokenStream) -> TokenStream {
  generate_hook("After", attr, item)
}

/// Register a custom parameter type for Cucumber expressions.
///
/// Defines a new `{name}` placeholder that matches the given regex.
/// If the annotated function has an empty body and no parameters, only the
/// regex matcher is registered. If it takes a `&str` parameter and has a
/// body returning a `ferridriver_bdd::step::StepParam` (or `String`/`i64`/`f64`),
/// it is wired as the parameter type's `transformer_factory`.
///
/// ```ignore
/// // Simple: defines {color} matching red|green|blue
/// #[param_type(name = "color", regex = "red|green|blue")]
/// fn color_type() {}
///
/// // With transformer:
/// #[param_type(name = "doubled", regex = r"\d+")]
/// fn parse_doubled(raw: &str) -> StepParam {
///     StepParam::Int(raw.parse::<i64>().unwrap_or(0) * 2)
/// }
/// ```
#[proc_macro_attribute]
pub fn param_type(attr: TokenStream, item: TokenStream) -> TokenStream {
  let args = parse_macro_input!(attr as ParamTypeArgs);
  let input = parse_macro_input!(item as ItemFn);

  let name = &args.name;
  let regex = &args.regex;
  let has_transformer = !input.sig.inputs.is_empty() || !input.block.stmts.is_empty();

  let expanded = if has_transformer {
    let fn_name = &input.sig.ident;
    let factory_name = syn::Ident::new(
      &format!("__bdd_param_type_factory_{fn_name}"),
      proc_macro2::Span::call_site(),
    );
    quote! {
      #input

      fn #factory_name() -> ferridriver_bdd::param_type::ParamTransformer {
        std::sync::Arc::new(|raw: &str| ::core::convert::Into::into(#fn_name(raw)))
      }

      ferridriver_bdd::inventory::submit! {
        ferridriver_bdd::param_type::ParameterTypeRegistration {
          name: #name,
          regex: #regex,
          transformer_factory: Some(#factory_name),
        }
      }
    }
  } else {
    quote! {
      ferridriver_bdd::inventory::submit! {
        ferridriver_bdd::param_type::ParameterTypeRegistration {
          name: #name,
          regex: #regex,
          transformer_factory: None,
        }
      }
    }
  };

  expanded.into()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn hook_args_parses_comma_tags_and_negative_order() {
    let args: HookArgs = syn::parse_str(r#"scenario, tags = "@smoke and not @wip", order = -10"#).unwrap();
    assert!(args.point == HookScope::Scenario);
    assert_eq!(args.tags.as_deref(), Some("@smoke and not @wip"));
    assert_eq!(args.order, -10);

    let step_args: HookArgs = syn::parse_str("step, order = 5").unwrap();
    assert!(step_args.point == HookScope::Step);
    assert_eq!(step_args.tags, None);
    assert_eq!(step_args.order, 5);

    let bare: HookArgs = syn::parse_str("all").unwrap();
    assert!(bare.point == HookScope::All);
    assert_eq!(bare.order, 0);
  }

  #[test]
  fn hook_args_rejects_invalid_attributes_and_values() {
    assert!(syn::parse_str::<HookArgs>("scenario, tags = 123").is_err());
    assert!(syn::parse_str::<HookArgs>(r#"scenario, order = "ten""#).is_err());
    assert!(syn::parse_str::<HookArgs>("scenario, unknown = 1").is_err());
    assert!(syn::parse_str::<HookArgs>("scenario, flag_only").is_err());
    assert!(syn::parse_str::<HookArgs>("bogus").is_err());
  }

  #[test]
  fn param_type_args_validates_values() {
    let ok: ParamTypeArgs = syn::parse_str(r#"name = "color", regex = "red|blue""#).unwrap();
    assert_eq!(ok.name, "color");
    assert_eq!(ok.regex, "red|blue");

    assert!(syn::parse_str::<ParamTypeArgs>(r#"name = 42, regex = "x""#).is_err());
    assert!(syn::parse_str::<ParamTypeArgs>(r#"name = "color""#).is_err());
    assert!(syn::parse_str::<ParamTypeArgs>("flag").is_err());
  }
}
