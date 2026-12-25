//! How a browser ends for the program that started it.

use std::time::Duration;

use ferridriver::prelude::*;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

fn reason_of<T: std::fmt::Debug>(outcome: Result<T>) -> anyhow::Result<String> {
  match outcome {
    Err(FerriError::TargetClosed { reason }) => Ok(reason.unwrap_or_default()),
    other => anyhow::bail!("not refused as closed: {other:?}"),
  }
}

async fn closing_says_why(browser: BrowserType) -> anyhow::Result<()> {
  let browser = browser.launch().headless(true).await?;
  let context = browser.new_context().await?;
  let page = context.new_page().await?;
  let waiting = tokio::spawn({
    let missing = page.locator("#none");
    async move { missing.click().await }
  });
  tokio::time::sleep(std::time::Duration::from_millis(100)).await;
  context.close().reason("the shop shut").await?;
  assert_eq!(reason_of(waiting.await?)?, "the shop shut");
  assert_eq!(reason_of(page.title().await)?, "the shop shut");
  assert_eq!(reason_of(context.new_page().await)?, "the shop shut");

  let context = browser.new_context().await?;
  let page = context.new_page().await?;
  browser.close().reason("the mall shut").await?;
  assert_eq!(reason_of(page.title().await)?, "the mall shut");
  assert_eq!(reason_of(context.new_page().await)?, "the mall shut");
  assert_eq!(reason_of(browser.new_page().await)?, "the mall shut");
  assert_eq!(reason_of(browser.new_context().await)?, "the mall shut");
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_chromium_says_why() -> anyhow::Result<()> {
  closing_says_why(chromium()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_firefox_says_why() -> anyhow::Result<()> {
  closing_says_why(firefox()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_webkit_says_why() -> anyhow::Result<()> {
  closing_says_why(webkit()).await
}

/// Leave `page` with a request that is never answered in full. The receiver
/// resolves when its connection ends, which is when the browser does.
async fn held_open(page: &Page) -> anyhow::Result<oneshot::Receiver<()>> {
  let listener = TcpListener::bind("127.0.0.1:0").await?;
  let origin = format!("http://{}", listener.local_addr()?);
  let (ended, end) = oneshot::channel();
  tokio::spawn(async move {
    let mut ended = Some(ended);
    while let Ok((mut stream, _)) = listener.accept().await {
      let mut request = vec![0; 8192];
      let read = stream.read(&mut request).await.unwrap_or(0);
      if !request[..read].starts_with(b"GET /held ") {
        let page = b"HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello";
        let _ = stream.write_all(page).await;
        continue;
      }
      let begun = b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 9999\r\n\r\nbegun";
      let _ = stream.write_all(begun).await;
      let Some(ended) = ended.take() else { continue };
      tokio::spawn(async move {
        while stream.read(&mut request).await.is_ok_and(|read| read > 0) {}
        let _ = ended.send(());
      });
    }
  });
  page.goto(&origin).await?;
  page
    .evaluate::<()>("async () => { window.held = await fetch('/held'); }")
    .await?;
  Ok(end)
}

async fn ends(end: oneshot::Receiver<()>) -> anyhow::Result<()> {
  tokio::time::timeout(Duration::from_secs(15), end)
    .await
    .map_err(|_| anyhow::anyhow!("the browser still runs"))??;
  Ok(())
}

async fn goes_with_its_last_handle(browser: BrowserType) -> anyhow::Result<()> {
  // A page keeps the browser it is of, and so does a context.
  let launched = browser.launch().headless(true).await?;
  let context = launched.new_context().await?;
  let page = context.new_page().await?;
  page.on(event::Console, |_| {});
  let logged = page.expect_event(event::Console, || {
    page.evaluate::<()>("() => console.log({ a: 1 }, document.body)")
  });
  assert_eq!(logged.await?.0.args().len(), 2);
  let mut end = held_open(&page).await?;
  drop((launched, context));
  tokio::time::sleep(Duration::from_secs(1)).await;
  assert_eq!(page.evaluate::<u32>("1 + 1").await?, 2);
  let context = page.context().cloned();
  drop(page);
  tokio::time::sleep(Duration::from_secs(1)).await;
  assert!(end.try_recv().is_err(), "the browser closed under its context");
  if let Some(context) = &context {
    context.new_page().await?;
  }

  // Nobody can reach it any more.
  drop(context);
  ends(end).await
}

#[tokio::test(flavor = "multi_thread")]
async fn chromium_goes_with_its_last_handle() -> anyhow::Result<()> {
  goes_with_its_last_handle(chromium()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn firefox_goes_with_its_last_handle() -> anyhow::Result<()> {
  goes_with_its_last_handle(firefox()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn webkit_goes_with_its_last_handle() -> anyhow::Result<()> {
  goes_with_its_last_handle(webkit()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_persistent_context_goes_with_its_last_handle() -> anyhow::Result<()> {
  let profile = tempfile::tempdir()?;
  let mut persistent = ferridriver::options::LaunchPersistentContextOptions::default();
  persistent.launch.headless = Some(true);
  let context = chromium()
    .launch_persistent_context(profile.path())
    .options(persistent)
    .await?;
  let page = context.new_page().await?;
  let end = held_open(&page).await?;
  drop((page, context));
  ends(end).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_connected_to_stays() -> anyhow::Result<()> {
  let server = chromium()
    .launch_server(ferridriver::browser_server::LaunchServerOptions::default())
    .await?;
  let attached = chromium().connect_over_cdp(server.ws_endpoint()).await?;
  drop(attached);
  tokio::time::sleep(Duration::from_secs(1)).await;
  let again = chromium().connect_over_cdp(server.ws_endpoint()).await?;
  let page = again.new_page().await?;
  assert_eq!(page.evaluate::<u32>("1 + 1").await?, 2);
  server.close().await?;
  Ok(())
}
