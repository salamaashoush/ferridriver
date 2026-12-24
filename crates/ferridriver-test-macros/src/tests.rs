use quote::quote;
use syn::{FnArg, ItemFn};

use super::args::{FerritestArgs, parse_duration_str};
use super::condition::Condition;
use super::each::{FerritestEachArgs, split_each_params};
use super::fixture_args::{FixtureArgs, FixtureReturnInfo, FixtureScopeArg, inspect_fixture_return};
use super::params::{BoundParam, FixturePassMode, ParamBinding, classify_param};
use super::suite::{SuiteArgs, SuiteModeArg};
use super::test_attrs::{IgnoreAttr, extract_test_attrs};

use proc_macro2::Span;
use syn::parse_str;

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
