//! A panic in a caller's callback is the caller's: the request is
//! aborted, the page's call is rejected, and the listeners behind it hear the
//! event. Only a Rust program can panic here, the script and Node
//! bindings answer with the error a callback threw.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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

async fn listeners(browser: BrowserType) -> anyhow::Result<()> {
  let browser = browser.launch().headless(true).await?;
  let context = browser.new_context().await?;
  let page = context.new_page().await?;
  let (first, second) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
  let (seen, heard) = (Arc::clone(&first), Arc::clone(&second));
  page.on(event::Console, move |message| {
    seen.fetch_add(1, Ordering::SeqCst);
    assert!(message.text() != "one", "a listener");
  });
  page.on(event::Console, move |_| {
    heard.fetch_add(1, Ordering::SeqCst);
  });
  let last = page
    .wait_for_event(event::Console)
    .matching(|message| message.text() == "three");
  page
    .evaluate::<()>("() => { console.log('one'); console.log('two'); console.log('three'); }")
    .await?;
  soon("the last message", last).await??;
  // The page's other events come over the same dispatcher.
  let popup = page.expect_popup(|| page.evaluate::<()>("() => { window.open('about:blank'); }"));
  soon("the popup", popup).await??;
  assert_eq!(first.load(Ordering::SeqCst), 3);
  assert_eq!(second.load(Ordering::SeqCst), 3);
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

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_that_panics_leaves_the_others_theirs_in_chromium() -> anyhow::Result<()> {
  listeners(chromium()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_that_panics_leaves_the_others_theirs_in_firefox() -> anyhow::Result<()> {
  listeners(firefox()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_that_panics_leaves_the_others_theirs_in_webkit() -> anyhow::Result<()> {
  listeners(webkit()).await
}
