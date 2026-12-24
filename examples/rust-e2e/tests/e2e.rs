//! Rust E2E test example: the `#[ferritest]` harness end to end.
//!
//! Run with a browser installed (`ferridriver install chromium`):
//!
//! ```sh
//! cargo test -p rust-e2e-example --test e2e
//! cargo test -p rust-e2e-example --test e2e axum_app -- --headed
//! cargo test -p rust-e2e-example --test e2e -- --grep checkout --workers 1
//! ```
//!
//! See `docs/rust-testing.md` and `site/docs/test-runner/frameworks.md` for
//! the full authoring guides.

#[cfg(feature = "script-debug")]
use ferridriver_script as _;

use ferridriver_test::prelude::*;

#[path = "support/axum_app.rs"]
mod axum_app;

/// Infallible custom fixture — plain return type, no `Result` wrapper needed.
#[fixture(scope = "test")]
fn default_labels() -> Vec<String> {
  vec!["smoke".to_owned(), "rust".to_owned()]
}

/// Custom fixture with async LIFO cleanup via `Fixture::new(...).on_teardown(...)`.
#[fixture(scope = "test")]
fn seeded_users() -> Fixture<Vec<String>> {
  let users = vec!["alice".to_owned(), "bob".to_owned()];
  Fixture::new(users).on_teardown(|users| async move {
    // Real fixtures would release external resources here.
    drop(users);
  })
}

/// Typed `&T` fixture injection, owned `expect(...)` subjects, and explicit
/// `-> ferridriver_test::Result<()>`.
#[ferritest]
async fn lists_seeded_users(
  page: &Page,
  seeded_users: &[String],
  default_labels: &[String],
) -> ferridriver_test::Result<()> {
  page
    .goto("data:text/html,<ul><li>alice</li><li>bob</li></ul><h1>Users</h1>")
    .await?;
  expect(page.get_by_role("heading")).to_have_text("Users").await?;
  let count: usize = page.evaluate("() => document.querySelectorAll('li').length").await?;
  assert_eq!(count, seeded_users.len());
  assert_eq!(default_labels.len(), 2);
  Ok(())
}

/// Action builders: untyped millisecond timeouts and chained setters.
#[ferritest(tag = "smoke", viewport = "800x600")]
async fn fills_a_form(page: &Page) -> ferridriver_test::Result<()> {
  page
    .goto("data:text/html,<input id='name'><button id='go'>Go</button><p id='out'></p>")
    .await?;
  step("fill name and submit", async {
    page.fill("#name", "ferris").timeout(2_000).await?;
    page
      .evaluate::<()>(
        "() => document.querySelector('#go').addEventListener('click', () => { \
           document.querySelector('#out').textContent = document.querySelector('#name').value; })",
      )
      .await?;
    page.locator("#go").click().await?;
    Ok(())
  })
  .await?;
  expect(page.locator("#out"))
    .timeout(2_000)
    .to_have_text("ferris")
    .await?;
  Ok(())
}

/// Event combinator: the waiter arms before the action runs.
#[ferritest]
async fn captures_console_from_click(page: &Page) -> ferridriver_test::Result<()> {
  page
    .goto("data:text/html,<button onclick=\"console.log('clicked')\">go</button>")
    .await?;
  let (message, ()) = page.expect_console(|| page.click("button")).await?;
  assert_eq!(message.text(), "clicked");
  Ok(())
}

/// Parameterized rows with readable names and `&Page` injection.
#[ferritest_each(data = ["alice length" => ("alice", 5), "bob length" => ("bob", 3)])]
async fn name_lengths(page: &Page, name: &str, len: usize) -> ferridriver_test::Result<()> {
  page.goto(format!("data:text/html,<p>{name}</p>")).await?;
  let text: String = page.locator("p").evaluate("el => el.textContent").await?;
  assert_eq!(text.len(), len);
  Ok(())
}

/// Filters chain like the getters, and `string | RegExp` is one type
/// for locators and assertions alike.
#[ferritest]
async fn filters_and_regexes(page: &Page) -> ferridriver_test::Result<()> {
  page
    .goto("data:text/html,<ul><li class='done'>Ship it <button>x</button></li><li>Write tests</li></ul>")
    .await?;
  let items = page.get_by_role("listitem");
  let shipped = items.filter().has_text(regex::Regex::new(r"(?i)^ship")?);
  expect(&shipped).to_have_class(regex::Regex::new(r"\bdone\b")?).await?;
  expect(items.filter().has(page.get_by_role("button")))
    .to_have_count(1)
    .await?;
  expect(items.filter().has_not_text("Ship"))
    .to_have_text("Write tests")
    .await?;
  expect(page.get_by_role("list"))
    .to_match_aria_snapshot("- listitem: Write tests")
    .await?;
  Ok(())
}

#[derive(serde::Serialize)]
struct ListState {
  page: u32,
  tags: Vec<String>,
}

/// A matcher's options chain after it, as an action's do.
#[ferritest]
async fn matcher_options(page: &Page) -> ferridriver_test::Result<()> {
  page
    .goto(
      "data:text/html,<h1 class='big title'>Hello <span hidden>secret</span></h1><input type='checkbox'>\
       <ul><li class='a'>One</li><li class='b'>Two</li></ul>\
       <script>document.querySelector('ul').state = { page: 2, tags: ['x'] }</script>",
    )
    .await?;
  let heading = page.locator("h1");
  expect(&heading).to_contain_text("HELLO").ignore_case(true).await?;
  expect(&heading).not().to_contain_text("HELLO").await?;
  expect(&heading).to_have_text("Hello").use_inner_text(true).await?;
  expect(&heading)
    .to_have_attribute("class", "BIG TITLE")
    .ignore_case(true)
    .await?;
  expect(page.locator("#gone")).to_be_visible().visible(false).await?;
  expect(page.get_by_role("checkbox"))
    .to_be_checked()
    .checked(false)
    .await?;
  expect(&heading).to_be_in_viewport().ratio(1.0).await?;

  let items = page.get_by_role("listitem");
  expect(&items).to_have_text(["One", "Two"]).await?;
  expect(&items)
    .to_contain_text(vec!["ONE".to_owned(), "TWO".to_owned()])
    .ignore_case(true)
    .await?;
  expect(&items).to_have_class(["a", "b"]).await?;
  expect(&items).not().to_have_text(["Two", "One"]).await?;

  let state = ListState {
    page: 2,
    tags: vec!["x".to_owned()],
  };
  expect(page.locator("ul")).to_have_js_property("state", &state).await?;
  Ok(())
}

/// The matcher's own timeout wins over the one `expect` was given.
#[ferritest]
async fn a_matcher_timeout_bounds_that_assertion(page: &Page) -> ferridriver_test::Result<()> {
  page.goto("data:text/html,<p>never</p>").await?;
  let started = std::time::Instant::now();
  let failure = expect(page.locator("p"))
    .timeout(20_000)
    .to_have_text("always")
    .timeout(200)
    .await
    .err()
    .context("the text never changes")?;
  assert!(
    started.elapsed() < Duration::from_secs(10),
    "waited for the longer timeout"
  );
  assert!(failure.message.contains("toHaveText"), "{}", failure.message);
  Ok(())
}

/// `?` takes any error, `Context` explains a missing value, and polling
/// uses the configured expect timeout unless told otherwise.
#[ferritest]
async fn errors_polling_and_attachments(page: &Page, test_info: &TestInfo) -> ferridriver_test::Result<()> {
  page
    .goto("data:text/html,<p id='n'>0</p><script>setTimeout(() => n.textContent = '3', 300)</script>")
    .await?;
  let read = || async {
    page
      .locator("#n")
      .text_content()
      .await
      .ok()
      .flatten()
      .unwrap_or_default()
  };
  expect_poll(read).not().to_equal("0".to_owned()).await?;
  let count: u32 = read().await.parse()?;
  assert_eq!(count, 3);
  let first_even = [1_u32, 5, 8]
    .into_iter()
    .find(|n| n % 2 == 0)
    .context("no even number")?;
  assert_eq!(first_even, 8);
  test_info.attach("count", "text/plain", count.to_string()).await;
  Ok(())
}

/// Script tags, function waits, and a route answered with JSON.
#[ferritest]
async fn script_tags_function_waits_and_json_fulfill(page: &Page) -> ferridriver_test::Result<()> {
  page
    .route("http://status.test/", |route| {
      route.fulfill().json(&json!({ "status": "ok" }))
    })
    .await?;
  let answer = page.goto("http://status.test/").await?.context("no response")?;
  assert_eq!(answer.status(), 200);
  assert_eq!(
    answer.header_value("content-type").await?.as_deref(),
    Some("application/json")
  );
  assert_eq!(answer.text().await?, json!({ "status": "ok" }).to_string());

  page.goto("data:text/html,<p>ready?</p>").await?;
  page
    .add_script_tag()
    .content("setTimeout(() => { window.ready = 'yes'; }, 200)")
    .await?;
  page
    .wait_for_function("() => window.ready === 'yes'")
    .polling(50)
    .await?;
  let flag: String = page.evaluate("() => window.ready").await?;
  assert_eq!(flag, "yes");
  page
    .wait_for_function("n => document.querySelectorAll('p').length === n")
    .arg(&1)
    .timeout(2_000)
    .await?;
  Ok(())
}

/// Standard Rust `#[should_panic(expected = "...")]` works on `#[ferritest]`.
#[ferritest]
#[should_panic(expected = "expected invariant violation")]
async fn verifies_should_panic_attribute() {
  let actual = 1_u32 + 1;
  assert_eq!(actual, 3, "expected invariant violation");
}

/// Standard Rust `#[ignore = "..."]` skips the test unless `--ignored` or
/// `--include-ignored` is passed.
#[ferritest]
#[ignore = "demonstrates standard Rust #[ignore] support"]
async fn ignored_external_smoke(page: &Page) -> ferridriver_test::Result<()> {
  page.goto("https://example.com").await?;
  expect(page).to_have_title("Example Domain").await?;
  Ok(())
}

/// Options for a whole module: every test in it runs on a phone.
#[ferritest_suite(viewport = "390x844", tag = "mobile", timeout = "20s")]
mod on_a_phone {
  use ferridriver_test::prelude::*;

  #[ferritest]
  async fn has_a_narrow_page(page: &Page) -> ferridriver_test::Result<()> {
    page
      .goto("data:text/html,<meta name=viewport content=width=device-width>")
      .await?;
    let width: u32 = page.evaluate("() => window.innerWidth").await?;
    assert_eq!(width, 390);
    Ok(())
  }
}

/// Repetitions whose `shows_cart` has run, so `pays` can prove it came second.
static CARTS_SHOWN: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// Serial suite: source order, one worker, stop on first failure.
#[ferritest_suite(mode = "serial")]
mod checkout_flow {
  use ferridriver_test::prelude::*;

  #[before_each]
  async fn open_cart(page: &Page) -> ferridriver_test::Result<()> {
    page
      .goto("data:text/html,<h1>Cart</h1><button id='pay'>Pay</button>")
      .await?;
    Ok(())
  }

  #[ferritest]
  async fn shows_cart(page: &Page, test_info: &TestInfo) -> ferridriver_test::Result<()> {
    expect(page.get_by_role("heading")).to_have_text("Cart").await?;
    super::CARTS_SHOWN
      .lock()
      .map_err(TestFailure::msg)?
      .push(test_info.repeat_each_index);
    Ok(())
  }

  #[ferritest]
  async fn pays(page: &Page, test_info: &TestInfo) -> ferridriver_test::Result<()> {
    page.get_by_role("button").name("Pay").click().await?;
    let shown = super::CARTS_SHOWN.lock().map_err(TestFailure::msg)?;
    assert!(
      shown.contains(&test_info.repeat_each_index),
      "serial tests run in source order"
    );
    Ok(())
  }
}

ferridriver_test::main!(|harness| harness.serve(axum_app::serve_shared).run());
