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

mod args;
mod condition;
mod each;
mod fixture_args;
mod params;
mod suite;
mod test_attrs;

use proc_macro::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::{ItemFn, ItemMod, parse_macro_input, parse_quote};

use args::{FerritestArgs, option_tokens};
use each::{EachRow, FerritestEachArgs, split_each_params};
use fixture_args::{FixtureArgs, FixtureScopeArg, fixture_setup_bindings, inspect_fixture_return};
use params::{BoundParam, classify_param, fixture_binding_stmts};
use suite::{SuiteArgs, SuiteModeArg};
use test_attrs::{extract_test_attrs, ignore_annotation_tokens, should_panic_expected_tokens};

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
/// - `page: &Page` / `page: Page`, `context: &BrowserContext`,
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

  let needs_main = needs_main(fn_name);
  let expanded = quote! {
    #needs_main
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

/// A `#[test]` that only the default harness compiles, where it stands in for
/// a test that harness does not see: a file without `main!()` would report 0
/// tests and pass.
fn needs_main(fn_name: &syn::Ident) -> proc_macro2::TokenStream {
  let guard = quote::format_ident!("{}_needs_ferridriver_main", fn_name);
  let name = fn_name.to_string();
  quote! {
    #[cfg(test)]
    #[test]
    fn #guard() -> ::std::result::Result<(), ::ferridriver_test::app::DefaultHarness> {
      ::ferridriver_test::app::DefaultHarness::without_main(#name, ::core::file!(), ::core::module_path!())
    }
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

  let needs_main = needs_main(fn_name);
  let expanded = quote! {
    #needs_main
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
mod tests;
