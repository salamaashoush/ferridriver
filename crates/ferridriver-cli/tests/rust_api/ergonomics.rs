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

/// A handler answers with nothing, an action or a future, and one that fails
/// lets no request out.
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

/// What an error says, and by which variant a program tells it from others.
pub(crate) async fn errors(browser: &Browser) -> anyhow::Result<()> {
  let context = browser.new_context().await?;
  let page = context.new_page().await?;
  page.set_content("<ul><li>one</li><li>two</li></ul>").await?;

  let thrown = page.evaluate::<()>("() => { throw new Error('no such luck') }").await;
  let shown = thrown.as_ref().err().map(ToString::to_string).unwrap_or_default();
  ensure!(matches!(thrown, Err(FerriError::Evaluation(_))), "{thrown:?}");
  // Firefox tells the message without the name of the error.
  ensure!(
    shown.trim_start_matches("Error: ").starts_with("no such luck"),
    "{shown}"
  );

  let late = page.locator("#nobody").click().timeout(50).await;
  let shown = late.as_ref().err().map(ToString::to_string).unwrap_or_default();
  ensure!(
    matches!(late, Err(FerriError::Timeout { timeout_ms: 50, .. })),
    "{late:?}"
  );
  ensure!(
    shown.starts_with("click: Timeout 50ms exceeded.\nCall log:\n  - waiting for locator('#nobody')"),
    "{shown}"
  );

  let items = page.locator("li");
  for many in [
    items.click().await.err(),
    items.inner_text().await.err(),
    items.fill("x").await.err(),
  ] {
    let shown = many.as_ref().map(ToString::to_string).unwrap_or_default();
    ensure!(
      shown.starts_with("strict mode violation: locator('li') resolved to 2 elements:\n    1) <li>one</li> aka getByText('one')\n    2) <li>two</li>"),
      "{shown}"
    );
  }

  let unused = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
  let nowhere = format!("http://{unused}/");
  let lost = page.goto(&nowhere).await;
  ensure!(
    matches!(&lost, Err(FerriError::Navigation { url, .. }) if *url == nowhere),
    "{lost:?}"
  );

  let missing = browser.new_context().storage_state("/no/such/state.json").await.err();
  let also = context.set_storage_state("/no/such/state.json").await.err();
  for missing in [missing, also] {
    let shown = missing.as_ref().map(ToString::to_string).unwrap_or_default();
    ensure!(
      matches!(&missing, Some(FerriError::Io(io)) if io.kind() == std::io::ErrorKind::NotFound),
      "{missing:?}"
    );
    ensure!(shown.starts_with("storageState: read /no/such/state.json"), "{shown}");
  }
  context.close().await?;
  Ok(())
}

/// Values are taken in the form they are written: paths, whole numbers, an
/// address for a proxy, a closure for a URL.
pub(crate) async fn conversions(browser: &Browser) -> anyhow::Result<()> {
  let dir = tempfile::tempdir()?;
  let (one, two) = (dir.path().join("one.txt"), dir.path().join("two.txt"));
  std::fs::write(&one, "1")?;
  std::fs::write(&two, "2")?;
  let context = browser.new_context().record_video(dir.path().join("video")).await?;
  context
    .route(format!("{ORIGIN}/**"), |route| {
      let html = "<input type=file multiple><script>onclick = event => window.at = [event.x, event.y]</script>";
      route.fulfill().content_type("text/html").body(html)
    })
    .await?;
  let page = context.new_page().await?;
  page.goto(format!("{ORIGIN}/")).await?;

  let second = two.display().to_string();
  let chosen = async || {
    page
      .evaluate::<Vec<String>>("() => [...document.querySelector('input').files].map(file => file.name)")
      .await
  };
  let input = page.locator("input");
  input.set_input_files(&one).await?;
  ensure!(chosen().await? == ["one.txt"]);
  input.set_input_files(second.clone()).await?;
  ensure!(chosen().await? == ["two.txt"]);
  input.set_input_files([&one, &two]).await?;
  ensure!(chosen().await? == ["one.txt", "two.txt"]);
  input.set_input_files(vec![second.as_str()]).await?;
  ensure!(chosen().await? == ["two.txt"]);
  input
    .set_input_files([FilePayload {
      name: "made.txt".into(),
      mime_type: "text/plain".into(),
      buffer: b"made".to_vec(),
    }])
    .await?;
  ensure!(chosen().await? == ["made.txt"]);

  page.locator("html").click().position((40, 60)).await?;
  let at: (f64, f64) = page.evaluate("() => window.at").await?;
  let html: (f64, f64) = page
    .evaluate("() => { const box = document.documentElement.getBoundingClientRect(); return [box.x, box.y]; }")
    .await?;
  ensure!((at.0 - html.0, at.1 - html.1) == (40.0, 60.0), "{at:?} in {html:?}");

  let post = page.wait_for_request(|request: &Request| request.method() == "POST");
  let answer = page.wait_for_response(|response: &Response| response.url().ends_with("/second"));
  page
    .evaluate::<()>("async () => { await fetch('/first'); await fetch('/second', { method: 'POST' }); history.pushState({}, '', '/done'); }")
    .await?;
  ensure!(post.await?.url().ends_with("/second"));
  ensure!(answer.await?.status() == 200);
  page
    .wait_for_url(|url: &str| url.ends_with("/done"))
    .timeout(5_000)
    .await?;
  let video = page.video().ok_or_else(|| anyhow::anyhow!("no video"))?;
  context.close().await?;
  ensure!(video.path().await?.starts_with(dir.path().join("video")));

  let elsewhere = browser.new_context().proxy("http://127.0.0.1:9").await?;
  let unreached = elsewhere.new_page().await?.goto("http://proxied.test/").await;
  ensure!(matches!(unreached, Err(FerriError::Navigation { .. })), "{unreached:?}");
  elsewhere.close().await?;
  Ok(())
}

/// A locator goes in by value or by reference, one just built included, and
/// so does what a page function is called with.
pub(crate) async fn references(context: &BrowserContext) -> anyhow::Result<()> {
  let page = context.new_page().await?;
  page
    .set_content(
      "<button>Save</button><i>note</i><ul><li><b>x</b></li><li></li></ul>
      <p draggable=true style='width:40px;height:20px'>drag</p><div style='width:80px;height:40px'>drop</div>
      <script>document.querySelector('div').ondragover = event => event.preventDefault();
      document.querySelector('div').ondrop = () => window.drops = (window.drops ?? 0) + 1;</script>",
    )
    .await?;
  let (button, note) = (page.locator("button"), page.locator("i"));
  ensure!(button.or(&note).count().await? == 2);
  ensure!(button.or(note).count().await? == 2);
  ensure!(button.and(page.get_by_role("button").name("Save")).count().await? == 1);
  ensure!(button.and(&page.get_by_text("Save")).count().await? == 1);
  let (items, bold) = (page.locator("li"), page.locator("b"));
  ensure!(items.filter().has(&bold).count().await? == 1);
  ensure!(items.filter().has(bold).count().await? == 1);
  let target = page.locator("div");
  page.locator("p").drag_to(&target).await?;
  page.locator("p").drag_to(target).await?;
  ensure!(page.evaluate::<u8>("() => window.drops").await? == 2);

  let name = String::from("Ada");
  for greeting in [
    page.evaluate::<String>("name => 'hi ' + name").arg(&name).await?,
    page.evaluate("name => 'hi ' + name").arg("Ada").await?,
    page.evaluate("([name]) => 'hi ' + name").arg([name]).await?,
  ] {
    ensure!(greeting == "hi Ada");
  }
  ensure!(page.evaluate::<i32>("n => n + 1").arg(2).await? == 3);
  page.close().await?;
  Ok(())
}

/// `()` is the answer of a script nobody asks anything of.
pub(crate) async fn nothing(page: &Page) -> anyhow::Result<()> {
  for source in [
    "() => 3",
    "() => ({ a: [1] })",
    "() => 'text'",
    "() => window.told = 7",
    "() => {}",
  ] {
    page.evaluate::<()>(source).await?;
  }
  ensure!(page.evaluate::<u8>("() => window.told").await? == 7);
  ensure!(page.evaluate::<u8>("() => 'text'").await.is_err());
  Ok(())
}

/// Names without `r#`, and one shape for the size of a viewport.
pub(crate) async fn names(browser: &Browser) -> anyhow::Result<()> {
  let context = browser.new_context().viewport((640, 480)).base_url(ORIGIN).await?;
  context
    .route(format!("{ORIGIN}/**"), |route| {
      let html = "<input style='position:fixed;left:0;top:0'><script>onmousemove = event => window.at = [event.x, event.y]</script>";
      route.fulfill().content_type("text/html").body(html)
    })
    .await?;
  let page = context.new_page().await?;
  page.goto("/").await?;

  let size = page.viewport_size().ok_or_else(|| anyhow::anyhow!("no viewport"))?;
  ensure!((size.width, size.height) == (640, 480), "{size:?}");
  page.set_viewport_size((500, 400)).await?;
  ensure!(page.evaluate::<(i64, i64)>("() => [innerWidth, innerHeight]").await? == (500, 400));
  page.set_viewport_size(size).await?;
  ensure!(page.viewport_size() == Some(size));

  page.mouse().move_to(200.0, 100.0).await?;
  ensure!(page.evaluate::<(f64, f64)>("() => window.at").await? == (200.0, 100.0));
  let field = page.locator("input");
  field.focus().await?;
  page.keyboard().type_text("by key").await?;
  ensure!(field.input_value().await? == "by key");
  field.clear().await?;
  page.type_text("input", "by page").await?;
  ensure!(field.input_value().await? == "by page");
  field.clear().await?;
  field.type_text("by locator").await?;
  ensure!(field.input_value().await? == "by locator");

  let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
  let address = server.local_addr()?;
  let serving = tokio::spawn(async move {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (mut stream, _) = server.accept().await?;
    let mut request = vec![0; 4096];
    let read = stream.read(&mut request).await?;
    stream
      .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
      .await?;
    std::io::Result::Ok(String::from_utf8_lossy(&request[..read]).to_lowercase())
  });
  let own = format!("http://{address}/");
  context
    .add_cookies([
      CookieData::new("kept", "yes").url(&own),
      CookieData::new("other", "no").url("http://other.test"),
    ])
    .await?;
  ensure!(context.request().get(&own).await?.status() == 204);
  let sent = serving.await??;
  ensure!(sent.contains("cookie: kept=yes"), "{sent}");
  ensure!(context.cookies().await?.len() == 2);
  for of_own in [
    context.cookies().urls([&own]).await?,
    context.request().cookies().urls([&own]).await?,
  ] {
    ensure!(of_own.len() == 1 && of_own[0].name == "kept", "{of_own:?}");
  }
  context.close().await?;
  Ok(())
}
