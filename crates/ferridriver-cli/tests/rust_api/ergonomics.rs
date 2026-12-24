//! What a newcomer writes without looking anything up: owned strings, plain
//! values and closures where the documentation shows a literal.

use anyhow::ensure;
use ferridriver::prelude::*;

use crate::ORIGIN;

/// Text is taken however the program holds it, by value or by reference.
pub(crate) async fn strings(context: &BrowserContext) -> anyhow::Result<()> {
  let url = format!("{ORIGIN}/");
  let input = String::from("#name");
  let (name, key) = (String::from("Ada"), std::borrow::Cow::from("End"));
  let page = context.new_page().await?;
  page.goto(&url).await?;
  page.goto(url).await?;
  page
    .set_content(String::from("<input id=name><iframe srcdoc='<b>in</b>'></iframe>"))
    .await?;

  page.fill(&input, &name).await?;
  ensure!(page.input_value(&input).await? == name);
  let field = page.locator(&input);
  field.press(&key).await?;
  field.press_sequentially(String::from("!")).await?;
  ensure!(field.input_value().await? == "Ada!");
  page.keyboard().press(String::from("Backspace")).await?;
  ensure!(field.input_value().await? == name);
  page.main_frame().fill(input.clone(), name.to_uppercase()).await?;
  ensure!(field.input_value().await? == "ADA");

  let framed = page.frame_locator(String::from("iframe")).locator(String::from("b"));
  ensure!(framed.inner_text().await? == "in");
  let handle = page.query_selector(&input).await?;
  let handle = handle.ok_or_else(|| anyhow::anyhow!("no field"))?;
  ensure!(handle.get_attribute(String::from("id")).await?.as_deref() == Some("name"));
  let source = String::from("() => document.querySelectorAll('input').length");
  ensure!(page.evaluate::<u32>(&source).await? == 1);
  page.close().await?;
  Ok(())
}

/// The `Result` of the prelude takes another error where one is named.
pub(crate) async fn results(page: &Page) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
  let count: String = page.evaluate("() => '12'").await?;
  if count.parse::<u32>()? != 12 {
    return Err(count.into());
  }
  Ok(())
}
