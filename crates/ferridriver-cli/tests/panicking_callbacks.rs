//! A panic in a caller's callback is the caller's: the request is
//! aborted, and the page's call is rejected. Only a Rust program can panic here, the script and Node
//! bindings answer with the error a callback threw.

use std::time::Duration;

use ferridriver::prelude::*;

const SITE: &str = "http://acme.test/";
const FETCH: &str = "path => fetch(path).then(answer => answer.text(), error => String(error))";

/// Long enough for a loaded machine, and well short of the page's timeout.
async fn soon<T>(what: &str, call: impl IntoFuture<Output = T>) -> anyhow::Result<T> {
  tokio::time::timeout(Duration::from_secs(10), call)
    .await
    .map_err(|_| anyhow::anyhow!("{what} never came"))
}

async fn site(browser: &Browser) -> anyhow::Result<Page> {
  let page = browser.new_context().await?.new_page().await?;
  page
    .route("**/*", |route| route.fulfill().body("served").content_type("text/html"))
    .await?;
  page.goto(SITE).await?;
  Ok(page)
}

async fn callbacks(browser: BrowserType) -> anyhow::Result<()> {
  let browser = browser.launch().headless(true).await?;

  // The request of a route handler that panics is aborted, and a URL predicate
  // that does takes none.
  let page = site(&browser).await?;
  page
    .route("**/handler", |route| {
      assert!(route.request().url().is_empty(), "a route handler");
    })
    .await?;
  let answer: String = soon("the routed answer", page.evaluate(FETCH).arg("/handler")).await??;
  assert!(answer.contains("TypeError"), "{answer}");
  let predicate = UrlMatcher::predicate(|url| {
    assert!(!url.ends_with("/predicate"), "a URL predicate");
    false
  });
  page.route(predicate, Route::abort).await?;
  let answer: String = soon("the unmatched answer", page.evaluate(FETCH).arg("/predicate")).await??;
  assert_eq!(answer, "served");
  let answer: String = soon("a later answer", page.evaluate(FETCH).arg("/after")).await??;
  assert_eq!(answer, "served");

  // The page is told that the function it called panicked.
  page
    .expose_function("now", |passed: Vec<u32>| {
      assert!(!passed.is_empty(), "before it answers");
      std::future::ready(Ok::<u32, FerriError>(1))
    })
    .await?;
  page
    .expose_function("later", |passed: Vec<u32>| async move {
      assert!(!passed.is_empty(), "while it answers");
      Ok::<u32, FerriError>(1)
    })
    .await?;
  for name in ["now", "later"] {
    let call = "name => window[name]().then(() => 'answered', error => error.message)";
    let answer: String = soon(name, page.evaluate(call).arg(name)).await??;
    assert!(answer.contains("panicked"), "{name}: {answer}");
  }

  browser.close().await?;
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_callback_that_panics_holds_nobody_up_in_chromium() -> anyhow::Result<()> {
  callbacks(chromium()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_callback_that_panics_holds_nobody_up_in_firefox() -> anyhow::Result<()> {
  callbacks(firefox()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_callback_that_panics_holds_nobody_up_in_webkit() -> anyhow::Result<()> {
  callbacks(webkit()).await
}
