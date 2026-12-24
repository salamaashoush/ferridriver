//! How a browser ends for the program that started it.

use ferridriver::prelude::*;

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
