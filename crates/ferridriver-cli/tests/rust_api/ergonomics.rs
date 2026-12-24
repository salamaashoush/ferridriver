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

/// A handler answers with nothing, an action or a future, and what goes wrong
/// in a route leaves the request to the network.
pub(crate) async fn answers(context: &BrowserContext) -> anyhow::Result<()> {
  let page = context.new_page().await?;
  page.goto(format!("{ORIGIN}/")).await?;
  let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
  page
    .route("**/held", move |route| {
      let _ = tell.send(route);
    })
    .await?;
  page
    .route("**/broken", |route| async move {
      std::fs::read("/no/such/file")?;
      route.abort().await
    })
    .await?;
  page
    .route("**/both", |route| route.fulfill().body("text").json("json"))
    .await?;
  let held = page.evaluate::<String>("() => fetch('/held').then(answer => answer.text())");
  let answer = async {
    let route = told.recv().await.ok_or(FerriError::NotConnected)?;
    let request = route_of(&route);
    route.fulfill().body(request).await
  };
  let (held, answered) = tokio::join!(held.into_future(), answer);
  answered?;
  ensure!(held? == "GET /held");
  // There is no such host for the request to go on to.
  for path in ["/broken", "/both"] {
    let body = crate::answered(&page, path).await?;
    ensure!(body == "nothing", "{path} read {body:?}");
  }

  page.once(event::Dialog, |dialog| async move { dialog.accept().await });
  ensure!(page.evaluate::<bool>("() => confirm('Sure?')").await?);
  page.close().await?;
  Ok(())
}

fn route_of(route: &Route) -> String {
  let request = route.request();
  let path = request.url().rsplit('/').next().unwrap_or_default();
  format!("{} /{path}", request.method())
}
