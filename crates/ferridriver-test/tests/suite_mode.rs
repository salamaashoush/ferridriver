//! Verifies `#[ferritest_suite(mode = "...")]` sets the discovered suite's
//! execution mode. The serial *dispatch* itself (one worker, source order,
//! skip-on-failure) is shared with the BDD `@serial` path and exercised
//! there; here we only prove the Rust user-facing toggle wires through to
//! `SuiteMode`, with no browser needed.

use ferridriver_test::config::TestConfig;
use ferridriver_test::discovery::collect_rust_tests;
use ferridriver_test::model::SuiteMode;
use ferridriver_test::prelude::*;

ferridriver_test::inventory::submit!(ferridriver_test::app::WithoutHarness);

#[ferritest_suite(mode = "serial")]
mod serial_suite {
  use ferridriver_test::prelude::*;

  #[ferritest]
  async fn first(_ctx: TestContext) {}

  #[ferritest]
  async fn second(_ctx: TestContext) {}
}

#[ferritest_suite(mode = "parallel")]
mod parallel_suite {
  use ferridriver_test::prelude::*;

  #[ferritest]
  async fn only(_ctx: TestContext) {}
}

#[ferritest_suite(
  mode = "serial",
  viewport = "390x844",
  locale = "de-DE",
  tag = "phone",
  timeout = "60s",
  retries = 2
)]
mod phone {
  use ferridriver_test::prelude::*;

  #[ferritest]
  async fn inherits(_ctx: TestContext) {}

  #[ferritest(viewport = "800x600", timeout = "5s", tag = "own")]
  async fn overrides(_ctx: TestContext) {}

  #[ferritest_suite(tag = "inner", locale = "fr-FR")]
  mod settings {
    use ferridriver_test::prelude::*;

    #[ferritest]
    async fn nested(_ctx: TestContext) {}
  }
}

#[ferritest_each(data = ["a named row" => ("alice", 5), ("bob", 3)])]
async fn rows(name: &str, len: usize) {
  assert_eq!(name.len(), len);
}

#[test]
fn suite_options_reach_every_test_and_the_closest_one_wins() {
  let plan = collect_rust_tests(&TestConfig::default());
  let find = |name: &str| {
    plan
      .suites
      .iter()
      .flat_map(|suite| suite.tests.iter().map(move |test| (suite.scope.mode(false), test)))
      .find(|(_, test)| test.id.name == name)
      .expect("discovered")
  };
  let tags = |name: &str| -> Vec<String> {
    find(name)
      .1
      .annotations
      .iter()
      .filter_map(|annotation| match annotation {
        ferridriver_test::TestAnnotation::Tag(tag) => Some(tag.clone()),
        _ => None,
      })
      .collect()
  };
  let phone = json!({ "viewport": { "width": 390, "height": 844 }, "locale": "de-DE" });

  let (_, inherits) = find("inherits");
  assert_eq!(inherits.use_options.as_ref(), Some(&phone));
  assert_eq!(inherits.timeout, Some(Duration::from_mins(1)));
  assert_eq!(
    inherits.retries.as_ref().map(ferridriver_test::config::Retries::most),
    Some(2)
  );
  assert_eq!(tags("inherits"), ["phone"]);

  let (_, overrides) = find("overrides");
  let own = json!({ "viewport": { "width": 800, "height": 600 }, "locale": "de-DE" });
  assert_eq!(overrides.use_options, Some(own));
  assert_eq!(overrides.timeout, Some(Duration::from_secs(5)));
  assert_eq!(tags("overrides"), ["phone", "own"]);

  let (mode, nested) = find("nested");
  assert_eq!(mode, SuiteMode::Serial, "a suite without a mode keeps its parent's");
  let french = json!({ "viewport": { "width": 390, "height": 844 }, "locale": "fr-FR" });
  assert_eq!(nested.use_options, Some(french));
  assert_eq!(tags("nested"), ["phone", "inner"]);
}

#[test]
fn a_row_is_named_where_it_is_written() {
  let plan = collect_rust_tests(&TestConfig::default());
  let names: Vec<&str> = plan
    .suites
    .iter()
    .flat_map(|suite| &suite.tests)
    .map(|test| test.id.name.as_str())
    .filter(|name| name.starts_with("rows"))
    .collect();
  assert_eq!(names, ["rows (a named row)", "rows (bob, 3)"]);
}

#[test]
fn suite_mode_attribute_sets_serial_and_parallel() {
  let plan = collect_rust_tests(&TestConfig::default());

  let serial = plan
    .suites
    .iter()
    .find(|s| s.name == "serial_suite")
    .expect("serial_suite discovered");
  assert_eq!(
    serial.scope.mode(false),
    SuiteMode::Serial,
    "serial_suite should be marked Serial"
  );
  assert_eq!(serial.tests.len(), 2);

  let parallel = plan
    .suites
    .iter()
    .find(|s| s.name == "parallel_suite")
    .expect("parallel_suite discovered");
  assert_eq!(
    parallel.scope.mode(false),
    SuiteMode::Parallel,
    "parallel_suite should default to Parallel"
  );
}
