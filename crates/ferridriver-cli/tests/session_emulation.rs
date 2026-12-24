//! `emulation.set` on every engine: what it reports as applied has taken
//! effect on the open page, and what the engine cannot do is reported as
//! unsupported without holding back the rest.

use std::io::{Read as _, Write as _};

use anyhow::ensure;
use ferridriver::{Browser, Page};
use ferridriver_session::{
  BrowserDispatcher, Command, Dispatcher as _, EMULATION_SET_VERB, EmulationResult, EventSink,
};
use serde_json::{Value, json};

/// Serves an empty document at every path, a thread per connection and
/// every reply closing it.
fn serve() -> anyhow::Result<String> {
  let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
  let origin = format!("http://{}", listener.local_addr()?);
  std::thread::spawn(move || {
    for stream in listener.incoming().flatten() {
      std::thread::spawn(move || {
        let mut stream = stream;
        let mut request = [0_u8; 4096];
        let _ = stream.read(&mut request);
        let body = "<!doctype html><title>Emulated</title><p>page";
        let _ = write!(
          stream,
          "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
          body.len()
        );
      });
    }
  });
  Ok(origin)
}

async fn set(dispatcher: &BrowserDispatcher, args: Value) -> anyhow::Result<EmulationResult> {
  let command = Command::new(1, EMULATION_SET_VERB, args);
  let response = dispatcher.dispatch(command, EventSink::discard()).await;
  ensure!(response.ok, "emulation.set failed: {response:?}");
  Ok(serde_json::from_str(&response.text)?)
}

/// What a document loaded now is shown of each override, by its name.
async fn shown(page: &std::sync::Arc<Page>, origin: &str) -> anyhow::Result<Value> {
  page.goto(origin).await?;
  Ok(
    page
      .eval(
        "() => ({ \
           viewport: document.documentElement.clientWidth !== 1280, \
           isMobile: document.documentElement.clientWidth === 980, \
           hasTouch: 'ontouchstart' in window, \
           userAgent: navigator.userAgent === 'Emulated/1.0', \
           colorScheme: matchMedia('(prefers-color-scheme: dark)').matches, \
           locale: navigator.language === 'de-DE', \
           timezone: Intl.DateTimeFormat().resolvedOptions().timeZone === 'Asia/Tokyo', \
           deviceScaleFactor: devicePixelRatio === 2 })",
      )
      .await?,
  )
}

const SAME: &str = "127.0.0.1";

/// Asks for everything at once, and holds the engine to its answer.
///
/// `host` is where the page goes to show it. WebKit gives a new locale to the
/// next site, whose process starts with it.
async fn check(browser: Browser, unsupported: &[&str], host: &str) -> anyhow::Result<()> {
  let origin = serve()?;
  let dispatcher = BrowserDispatcher::new(&browser);
  let page = browser.default_context().new_page().await?;
  page.goto(&origin).await?;

  let told = set(
    &dispatcher,
    json!({
      "viewport": { "width": 390, "height": 844 },
      "isMobile": true,
      "hasTouch": true,
      "userAgent": "Emulated/1.0",
      "colorScheme": "dark",
      "locale": "de-DE",
      "timezone": "Asia/Tokyo",
    }),
  )
  .await?;
  let elsewhere = origin.replace("127.0.0.1", host);
  ensure!(told.unsupported == unsupported, "unsupported: {told:?}");
  ensure!(told.applied.len() + told.unsupported.len() == 7, "each once: {told:?}");
  let seen = shown(&page, &elsewhere).await?;
  for (names, expected) in [(&told.applied, true), (&told.unsupported, false)] {
    for name in names {
      ensure!(
        seen[name] == json!(expected),
        "{name} is {}: {told:?} {seen}",
        seen[name]
      );
    }
  }

  // One more override leaves the ones before it as they were.
  let later = set(&dispatcher, json!({ "deviceScaleFactor": 2 })).await?;
  ensure!(later.applied == ["deviceScaleFactor"], "{later:?}");
  let seen = shown(&page, &elsewhere).await?;
  for name in told.applied.iter().chain(&later.applied) {
    ensure!(seen[name] == json!(true), "{name} is gone: {seen}");
  }

  browser.close().await?;
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn chromium_takes_every_override() -> anyhow::Result<()> {
  check(ferridriver::chromium().launch().headless(true).await?, &[], SAME).await
}

#[tokio::test(flavor = "multi_thread")]
async fn firefox_takes_every_override() -> anyhow::Result<()> {
  check(ferridriver::firefox().launch().headless(true).await?, &[], SAME).await
}

#[tokio::test(flavor = "multi_thread")]
async fn stock_firefox_has_no_mobile_layout() -> anyhow::Result<()> {
  let browser = ferridriver::firefox().launch().channel("moz-firefox").headless(true);
  check(browser.await?, &["isMobile"], SAME).await
}

#[tokio::test(flavor = "multi_thread")]
async fn webkit_keeps_the_timezone_a_page_started_with() -> anyhow::Result<()> {
  let browser = ferridriver::webkit().launch().headless(true).await?;
  check(browser, &["timezone"], "localhost").await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_override_of_one_page_stays_off_the_others() -> anyhow::Result<()> {
  let browser = ferridriver::chromium().launch().headless(true).await?;
  let origin = serve()?;
  let dispatcher = BrowserDispatcher::new(&browser);
  let context = browser.default_context();
  let page = context.new_page().await?;
  let target = page.main_frame().frame_id().to_string();
  set(
    &dispatcher,
    json!({ "page": target, "userAgent": "Emulated/1.0", "viewport": { "width": 390, "height": 844 } }),
  )
  .await?;
  let seen = shown(&page, &origin).await?;
  ensure!(
    seen["userAgent"] == json!(true) && seen["viewport"] == json!(true),
    "{seen}"
  );
  let other = shown(&context.new_page().await?, &origin).await?;
  ensure!(
    other["userAgent"] == json!(false) && other["viewport"] == json!(false),
    "{other}"
  );
  browser.close().await?;
  Ok(())
}
