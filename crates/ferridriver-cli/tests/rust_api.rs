//! The shape of the API a Rust program writes against: launch options and
//! call options chained, events by type, closures and plain values taken as
//! they are. Each step has an effect that is only there when what it was
//! given arrived.

use std::time::Duration;

use anyhow::{Context as _, ensure};
use ferridriver::JSHandle;
use ferridriver::options::ActionScroll;
use ferridriver::prelude::*;

#[path = "rust_api/ergonomics.rs"]
mod ergonomics;

const ORIGIN: &str = "http://rust-api.test";

const WAIT: u64 = 30_000;

async fn answered(page: &Page, path: &str) -> Result<String> {
  page
    .evaluate("path => fetch(path).then(answer => answer.text()).catch(() => 'nothing')")
    .arg(path)
    .await
}

async fn routes(page: &Page) -> anyhow::Result<()> {
  let api = page.route("**/api/*", |route| route.fulfill().json("every")).await?;
  page
    .route("**/api/*", |route| route.fulfill().json("once"))
    .times(1)
    .await?;
  page
    .route("**/api/slow", |route| async move {
      tokio::time::sleep(Duration::from_millis(20)).await;
      route.fulfill().json("slow").await
    })
    .await?;
  ensure!(answered(page, "/api/a").await? == "\"once\"", "the route of one time");
  ensure!(answered(page, "/api/a").await? == "\"every\"", "the route under it");
  ensure!(answered(page, "/api/slow").await? == "\"slow\"", "the async route");
  page.unroute("**/api/slow").await?;
  ensure!(answered(page, "/api/slow").await? == "\"every\"", "the route unrouted");
  api.dispose().await?;
  ensure!(answered(page, "/api/a").await? == "page", "the route disposed of");
  Ok(())
}

async fn events(page: &Page) -> anyhow::Result<()> {
  let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
  let listener = page.on(event::Console, move |message| {
    let _ = tell.send(message.text().to_string());
  });
  let second = page
    .wait_for_event(event::Console)
    .matching(|message| message.text() == "second")
    .timeout(WAIT);
  page
    .evaluate::<()>("() => { console.log('first'); console.log('second'); }")
    .await?;
  ensure!(second.await?.text() == "second");
  let heard = tokio::time::timeout(Duration::from_millis(WAIT), async {
    [told.recv().await, told.recv().await]
  });
  ensure!(heard.await? == [Some("first".into()), Some("second".into())]);
  page.off(listener);

  page.on(event::Dialog, |dialog| async move { dialog.accept_with("Ada").await });
  let named: String = page.evaluate("() => prompt('Who?')").await?;
  ensure!(named == "Ada", "the prompt was answered {named:?}");
  Ok(())
}

/// Handlers written as closures: for a `WebSocket`, a call from the page and
/// an overlay in the way.
async fn handlers(context: &BrowserContext) -> anyhow::Result<()> {
  let page = context.new_page().await?;
  let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
  page
    .route_web_socket("**/chat", move |socket| {
      let tell = tell.clone();
      async move {
        let answers = socket.clone();
        socket.on_message(move |message| {
          let answers = answers.clone();
          async move {
            // The first answer takes longest, and still comes first.
            let WsMessage::Text(text) = message else { return };
            if text == "slow" {
              tokio::time::sleep(Duration::from_millis(50)).await;
            }
            answers.send(format!("re: {text}")).await;
            if text == "bye" {
              answers.close_with((4001, "done")).await;
            }
          }
        });
        socket.on_close(move |code, _| {
          let _ = tell.send(code);
          async {}
        });
        socket.send("welcome").await;
      }
    })
    .await?;
  page.goto(format!("{ORIGIN}/")).await?;
  let heard: Vec<String> = page
    .evaluate(
      "() => new Promise(done => {
        const heard = [];
        const socket = new WebSocket('ws://rust-api.test/chat');
        socket.onopen = () => ['slow', 'fast', 'bye'].forEach(text => socket.send(text));
        socket.onmessage = message => heard.push(message.data);
        socket.onclose = event => done([...heard, `${event.code} ${event.reason}`]);
      })",
    )
    .await?;
  ensure!(
    heard == ["welcome", "re: slow", "re: fast", "re: bye", "4001 done"],
    "{heard:?}"
  );
  page
    .evaluate::<()>(
      "() => { const socket = new WebSocket('ws://rust-api.test/chat'); socket.onopen = () => socket.close(4002); }",
    )
    .await?;
  let codes = tokio::time::timeout(Duration::from_millis(WAIT), async {
    [told.recv().await, told.recv().await]
  });
  let codes = codes.await?;
  ensure!(codes == [Some(Some(4001)), Some(Some(4002))], "{codes:?}");

  page
    .expose_binding("whoami", |source, (name,): (String,)| async move {
      let page = source.live_page().ok_or("no page")?;
      Ok::<_, &str>(format!("{name} at {}", page.url()))
    })
    .await?;
  let told: String = page.evaluate("() => window.whoami('Ada')").await?;
  ensure!(told == format!("Ada at {ORIGIN}/"), "{told:?}");

  page
    .set_content(
      "<style>#ad { position: fixed; inset: 0 }</style><button onclick='window.clicks = (window.clicks ?? 0) + 1'>Go</button>
      <div id=ad hidden onclick='this.hidden = true; window.adsClosed = (window.adsClosed ?? 0) + 1'>ad</div>",
    )
    .await?;
  page
    .add_locator_handler(&page.locator("#ad"), |ad| async move { ad.click().await })
    .times(1)
    .await?;
  for expected in [Some(1), None] {
    page
      .evaluate::<()>("() => { document.querySelector('#ad').hidden = false }")
      .await?;
    let clicked = page.click("button").timeout(1_500).await;
    ensure!(clicked.is_ok() == expected.is_some(), "{clicked:?}");
  }
  let counts: (u32, u32) = page.evaluate("() => [window.clicks, window.adsClosed]").await?;
  ensure!(counts == (1, 1), "{counts:?}");
  page.close().await?;
  Ok(())
}

/// What a registration answers with undoes that one, and no other.
async fn registrations(context: &BrowserContext) -> anyhow::Result<()> {
  let page = context.new_page().await?;
  let on_context = context
    .route_web_socket("**/live", |socket| async move { socket.send("context").await })
    .await?;
  let on_page = page
    .route_web_socket("**/live", |socket| async move { socket.send("page").await })
    .await?;
  let echo = page
    .expose_function("echo", |(text,): (String,)| async move { Ok::<_, FerriError>(text) })
    .await?;
  page.goto(format!("{ORIGIN}/")).await?;
  let first = "() => new Promise(done => {
    const socket = new WebSocket('ws://rust-api.test/live');
    socket.onmessage = message => done(message.data);
    socket.onerror = () => done('nobody');
  })";
  ensure!(page.evaluate::<String>(first).await? == "page");
  on_page.dispose().await?;
  ensure!(page.evaluate::<String>(first).await? == "context");
  on_context.dispose().await?;
  ensure!(page.evaluate::<String>(first).await? == "nobody");
  let later = context.new_page().await?;
  later.goto(format!("{ORIGIN}/")).await?;
  ensure!(later.evaluate::<String>(first).await? == "nobody");
  later.close().await?;

  ensure!(page.evaluate::<String>("() => window.echo('hi')").await? == "hi");
  echo.dispose().await?;
  page.goto(format!("{ORIGIN}/")).await?;
  ensure!(page.evaluate::<String>("() => typeof window.echo").await? == "undefined");

  page
    .set_content(
      "<style>#ad { position: fixed; inset: 0 }</style><button>Go</button><div id=ad onclick='this.remove()'>ad</div>",
    )
    .await?;
  let overlay = page
    .add_locator_handler(&page.locator("#ad"), |ad| async move { ad.click().await })
    .await?;
  overlay.dispose().await?;
  ensure!(page.click("button").timeout(500).await.is_err());

  let dir = tempfile::tempdir()?;
  let archive = dir.path().join("recorded.har");
  let recording = page.route_from_har(&archive).update(true).await?;
  ensure!(answered(&page, "/recorded").await? == "page");
  recording.dispose().await?;
  let recorded = std::fs::read_to_string(&archive)?;
  ensure!(recorded.contains("/recorded"), "{recorded}");
  let elsewhere = recorded.replace("rust-api.test/recorded", "rust-api.test/replayed");
  std::fs::write(&archive, elsewhere)?;
  let replay = context.route_from_har(&archive).await?;
  ensure!(answered(&page, "/replayed").await? == "page");
  // Requests the archive does not have fail while it answers.
  ensure!(answered(&page, "/other").await? == "nothing");
  replay.dispose().await?;
  ensure!(answered(&page, "/other").await? == "page");
  page.close().await?;
  Ok(())
}

/// Options set one by one, each seen to arrive.
async fn options(browser: &Browser) -> anyhow::Result<()> {
  let context = browser
    .new_context()
    .permissions(["geolocation"])
    .geolocation((48.5, 2.25))
    .extra_http_headers([("x-from", "options")])
    .test_id_attribute("data-qa")
    .await?;
  context
    .route("https://options.test/**", |route| {
      let from = route.request().headers().get("x-from").cloned().unwrap_or_default();
      let body = format!("<!doctype html><title>{from}</title><a href=/next data-qa=next>next</a>");
      route.fulfill().body(body).content_type("text/html")
    })
    .await?;
  let page = context.new_page().await?;
  page
    .route("**/slow", |route| async move {
      std::future::pending::<()>().await;
      drop(route);
    })
    .await?;

  page
    .goto("https://options.test/")
    .referer("https://options.test/before")
    .await?;
  let referrer: String = page.evaluate("() => document.referrer").await?;
  ensure!(referrer == "https://options.test/before", "{referrer:?}");
  ensure!(page.title().await? == "options");
  let place: (f64, f64) = page
    .evaluate(
      "() => new Promise((done, failed) => navigator.geolocation.getCurrentPosition(
        ({ coords }) => done([coords.latitude, coords.longitude]), failed))",
    )
    .await?;
  ensure!(
    (place.0 - 48.5).abs() < 0.01 && (place.1 - 2.25).abs() < 0.01,
    "{place:?}"
  );

  let next = page
    .wait_for_navigation()
    .url("**/next")
    .wait_until(LoadState::Commit)
    .timeout(WAIT);
  page.get_by_test_id("next").click().await?;
  let next = next.await?.context("a response")?;
  ensure!(next.url().ends_with("/next"), "{}", next.url());
  page.go_back().wait_until(LoadState::Load).timeout(WAIT).await?;
  ensure!(page.url() == "https://options.test/", "{}", page.url());

  let slow = "<script>fetch('/slow')</script><div id=host></div>
    <script>document.querySelector('#host').attachShadow({ mode: 'open' }).innerHTML = '<b>within</b>'</script>";
  let idle = page
    .set_content(slow)
    .wait_until(LoadState::NetworkIdle)
    .timeout(700)
    .await;
  ensure!(idle.as_ref().is_err_and(FerriError::is_timeout_error), "{idle:?}");
  page.goto("https://options.test/").await?;
  page
    .set_content(slow)
    .wait_until(LoadState::DomContentLoaded)
    .timeout(WAIT)
    .await?;
  let seen = |content: String| content.matches("<b>within</b>").count();
  ensure!(seen(page.content().await?) == 1, "the script's text alone");
  ensure!(seen(page.content().include_shadow(true).await?) == 2);

  page.goto("https://options.test/").await?;
  page
    .set_content("<div style='height: 3000px'></div><button>Far</button>")
    .await?;
  let unscrolled = page.click("button").scroll(ActionScroll::None).timeout(500).await;
  ensure!(unscrolled.is_err(), "clicked out of view");
  page.click("button").scroll(ActionScroll::Auto).await?;

  let whereabouts = "() => new Promise(done => navigator.geolocation.getCurrentPosition(
    ({ coords }) => done(Math.round(coords.latitude)), () => done(null), { timeout: 500 }))";
  context.set_geolocation((10.0, 20.0)).await?;
  let latitude: Option<f64> = page.evaluate(whereabouts).await?;
  ensure!(latitude == Some(10.0), "{latitude:?}");
  context
    .set_http_credentials(HttpCredentials::new("ada", "secret"))
    .await?;
  let shown = format!("{browser:?} {context:?} {page:?} {:?}", context.request());
  ensure!(shown.contains("options.test") && !shown.contains("secret"), "{shown}");
  context.clear_http_credentials().await?;
  context.close().await?;
  Ok(())
}

/// What is optional is a setter on what is awaited, and a plain value where a
/// call has one.
async fn builders(context: &BrowserContext) -> anyhow::Result<()> {
  let page = context.new_page().await?;
  let every = page.add_init_script("window.every = 'document'").await?;
  let greet = InitScriptSource::Function {
    body: "name => { window.greeting = `hello ${name}`; }".into(),
  };
  page.add_init_script(greet).arg("Ada").await?;
  page.goto(format!("{ORIGIN}/")).await?;
  let set: (String, String) = page.evaluate("() => [window.every, window.greeting]").await?;
  ensure!(set == ("document".into(), "hello Ada".into()), "{set:?}");
  every.dispose().await?;
  page.goto(format!("{ORIGIN}/")).await?;
  ensure!(page.evaluate::<String>("() => typeof window.every").await? == "undefined");

  page
    .set_content(
      "<p>one</p><p>two</p><input onkeydown='window.key = event.key'><button disabled>late</button>
      <script>setTimeout(() => { document.querySelector('button').disabled = false }, 100)</script>",
    )
    .await?;
  page
    .dispatch_event("input", "keydown")
    .event_init(serde_json::json!({ "key": "Escape" }))
    .timeout(WAIT)
    .await?;
  ensure!(page.evaluate::<String>("() => window.key").await? == "Escape");
  let first = page.query_selector("p").await?.context("a paragraph")?;
  ensure!(first.text_content().await?.as_deref() == Some("one"));
  let several = page.query_selector("p").strict(true).await.err();
  ensure!(
    several.as_ref().is_some_and(FerriError::is_strict_mode_violation),
    "{several:?}"
  );
  let button = page.query_selector("button").await?.context("a button")?;
  let early = button.wait_for_element_state(ElementState::Hidden).timeout(50).await;
  ensure!(early.is_err_and(|error| error.is_timeout_error()));
  button
    .wait_for_element_state(ElementState::Enabled)
    .timeout(WAIT)
    .await?;
  page
    .wait_for_load_state()
    .state(LoadState::NetworkIdle)
    .timeout(WAIT)
    .await?;

  page.route("**/taken", |route| route.fulfill().body("taken")).await?;
  ensure!(answered(&page, "/taken").await? == "taken");
  page.unroute_all().await?;
  ensure!(answered(&page, "/taken").await? == "page");

  let clock = context.clock();
  clock.install().time("2024-02-02T10:00:00Z").await?;
  clock.pause_at("2024-02-02T11:00:00Z").await?;
  clock.fast_forward(Duration::from_secs(90)).await?;
  clock.run_for("00:30").await?;
  let now: String = page.evaluate("() => new Date().toISOString()").await?;
  ensure!(now == "2024-02-02T11:02:00.000Z", "{now}");
  clock
    .set_fixed_time(std::time::UNIX_EPOCH + Duration::from_secs(1))
    .await?;
  ensure!((page.evaluate::<f64>("() => Date.now()").await? - 1000.0).abs() < f64::EPSILON);
  clock.resume().await?;
  page.close().await?;
  Ok(())
}

/// Each way to resolve a route, against a server that says what reached it.
async fn verbs(context: &BrowserContext) -> anyhow::Result<()> {
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
  let origin = format!("http://{}", listener.local_addr()?);
  let server = tokio::spawn(async move {
    while let Ok((mut stream, _)) = listener.accept().await {
      tokio::spawn(async move {
        let mut head = vec![0; 8192];
        let read = stream.read(&mut head).await.unwrap_or(0);
        let head = String::from_utf8_lossy(&head[..read]).to_lowercase();
        let line = head.lines().next().unwrap_or_default();
        let tag = head.lines().find(|line| line.starts_with("x-tag")).unwrap_or("no tag");
        let body = format!("{line} | {tag}");
        let answer = format!(
          "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
          body.len()
        );
        let _ = stream.write_all(answer.as_bytes()).await;
      });
    }
  });

  let page = context.new_page().await?;
  page.goto(format!("{origin}/")).await?;
  page
    .route("**/changed", |route| {
      route.continue_route().method("PUT").headers([("x-tag", "changed")])
    })
    .await?;
  let changed = answered(&page, "/changed").await?;
  ensure!(
    changed.starts_with("put /changed") && changed.ends_with("x-tag: changed"),
    "{changed}"
  );

  page.route("**/passed", Route::continue_route).await?;
  page
    .route("**/passed", |route| route.fallback().headers([("x-tag", "passed")]))
    .await?;
  page.route("**/passed", Route::fallback).await?;
  let passed = answered(&page, "/passed").await?;
  ensure!(passed.ends_with("x-tag: passed"), "{passed}");

  page
    .route("**/fetched", |route| async move {
      let fetched = route.fetch().headers([("x-tag", "fetched")]).timeout(WAIT).await?;
      let answer = route
        .fulfill()
        .header("x-seen", "yes")
        .header("Content-Type", "text/seen");
      answer.response(&fetched).status(203).await
    })
    .await?;
  let (status, seen, kind, body): (u16, String, String, String) = page
    .evaluate(
      "() => fetch('/fetched').then(async answer =>
        [answer.status, answer.headers.get('x-seen'), answer.headers.get('content-type'), await answer.text()])",
    )
    .await?;
  ensure!(
    (status, seen.as_str(), kind.as_str()) == (203, "yes", "text/seen"),
    "{status} {seen} {kind}"
  );
  ensure!(body.ends_with("x-tag: fetched"), "{body}");

  page.route("**/failed", Route::abort).await?;
  page
    .route("**/blocked", |route| route.abort().reason(AbortReason::BlockedByClient))
    .await?;
  for path in ["/failed", "/blocked"] {
    ensure!(answered(&page, path).await? == "nothing", "{path}");
  }
  page.close().await?;
  server.abort();
  Ok(())
}

/// Values as a program has them: paths and lists in any form, answers by type.
async fn types(browser: &Browser) -> anyhow::Result<()> {
  #[derive(Debug, PartialEq, serde::Deserialize)]
  struct User {
    name: String,
  }

  let context = browser.new_context().await?;
  context
    .route(format!("{ORIGIN}/**"), |route| {
      if route.request().url().ends_with("/user") {
        route.fulfill().status(201).body(r#"{ "name": "Ada" }"#)
      } else {
        let frames = "<iframe srcdoc='<p>first</p>'></iframe><iframe srcdoc='<p>second</p>'></iframe>";
        route.fulfill().content_type("text/html").body(frames)
      }
    })
    .await?;
  let page = context.new_page().await?;
  page.goto(format!("{ORIGIN}/")).await?;

  let response = page.wait_for_response("**/user").timeout(WAIT);
  page.evaluate::<()>("() => { fetch('/user') }").await?;
  let response = response.await?;
  let status: u16 = response.status();
  ensure!(status == 201, "{status}");
  let user: User = response.json().await?;
  ensure!(user == User { name: "Ada".into() }, "{user:?}");

  let frames = page.frame_locator("iframe");
  for (frame, expected) in [
    (frames.first(), "first"),
    (frames.last(), "second"),
    (frames.nth(1), "second"),
  ] {
    let text = frame.locator("p").text_content().timeout(WAIT).await?;
    ensure!(text.as_deref() == Some(expected), "{text:?}");
  }
  let unnamed = page.frame_locator(None).first().locator("p");
  let error = unnamed.click().timeout(2_000).await.err();
  ensure!(
    error
      .as_ref()
      .is_some_and(|error| error.to_string().contains("nth frame is not allowed")),
    "{error:?}"
  );

  context
    .add_cookies([CookieData::new("kept", "yes").url(ORIGIN)])
    .await?;
  page
    .evaluate::<()>("() => localStorage.setItem('theme', 'dark')")
    .await?;
  ensure!(context.cookies().urls([ORIGIN]).await?.len() == 1);
  ensure!(context.cookies().urls(["http://elsewhere.test"]).await?.is_empty());
  let whole = context.storage_state().await?;
  let own = page.storage_state().await?;
  ensure!(own.origins == whole.origins && own.cookies.len() == 1, "{own:?}");

  let other = browser.new_context().storage_state(&own).await?;
  other
    .route(format!("{ORIGIN}/**"), |route| {
      route.fulfill().content_type("text/html")
    })
    .await?;
  let copy = other.new_page().await?;
  copy.goto(format!("{ORIGIN}/")).await?;
  let kept: (Option<String>, String) = copy
    .evaluate("() => [localStorage.getItem('theme'), document.cookie]")
    .await?;
  ensure!(kept == (Some("dark".into()), "kept=yes".into()), "{kept:?}");
  other.close().await?;
  context.close().await?;
  Ok(())
}

/// What brings an event about and the event, from a page, its context and the
/// browser. A dialog waited for is left to the caller, and only that one.
async fn expectations(browser: &Browser, context: &BrowserContext) -> anyhow::Result<()> {
  let page = context.new_page().await?;
  page.goto(format!("{ORIGIN}/")).await?;
  let ask = "() => setTimeout(() => { window.answers = [confirm('one'), confirm('two')]; }, 0)";
  let (dialog, _) = page
    .expect_dialog(|| page.evaluate::<serde_json::Value>(ask))
    .timeout(WAIT)
    .await?;
  ensure!(dialog.message() == "one", "{dialog:?}");
  dialog.accept().await?;
  let answers: Vec<bool> = page
    .evaluate("() => new Promise(done => { const look = () => window.answers ? done(window.answers) : setTimeout(look, 10); look(); })")
    .await?;
  ensure!(answers == [true, false], "{answers:?}");

  page
    .set_content(
      "<input type=file><a download='rust.txt'>get</a>
      <script>document.querySelector('a').href = URL.createObjectURL(new Blob(['text']))</script>",
    )
    .await?;
  let (chooser, ()) = page.expect_file_chooser(|| page.click("input")).timeout(WAIT).await?;
  ensure!(!chooser.is_multiple());
  let (download, ()) = context.expect_download(|| page.click("a")).timeout(WAIT).await?;
  ensure!(download.suggested_filename() == "rust.txt", "{download:?}");

  let (said, seen) = context
    .expect_event(event::Console, || {
      page.evaluate::<u32>("() => { console.log('no'); console.log('yes'); return 7; }")
    })
    .matching(|message| message.text() == "yes")
    .timeout(WAIT)
    .await?;
  ensure!(said.text() == "yes" && seen == 7);
  let (opened, page) = context.expect_page(|| context.new_page()).timeout(WAIT).await?;
  ensure!(opened == page);
  let silent = page
    .expect_console(|| async { Ok(()) })
    .timeout(Duration::from_millis(50))
    .await
    .err();
  ensure!(
    matches!(silent, Some(FerriError::Timeout { timeout_ms: 50, .. })),
    "{silent:?}"
  );
  let refused = page
    .expect_console(|| async { Err::<(), _>(FerriError::invalid_argument("it", "is not")) })
    .await
    .err();
  ensure!(
    matches!(refused, Some(FerriError::InvalidArgument { .. })),
    "{refused:?}"
  );
  let (closed, waited) = tokio::join!(
    page.close().into_future(),
    page.wait_for_event(event::Popup).timeout(WAIT).into_future()
  );
  closed?;
  ensure!(waited.is_err_and(|error| error.is_target_closed_error()));

  let (announced, made) = browser.expect_context(|| browser.new_context()).timeout(WAIT).await?;
  ensure!(announced.name() == made.name());
  made.close().await?;
  Ok(())
}

async fn workers(page: &Page) -> anyhow::Result<()> {
  let started = page.wait_for_event(event::Worker).timeout(WAIT);
  page
    .evaluate::<()>(
      "() => {
        const source = 'onmessage = message => console.log(message.data)';
        window.worker = new Worker(URL.createObjectURL(new Blob([source])));
      }",
    )
    .await?;
  let worker = started.await?;

  let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
  let every = worker.on(event::Console, {
    let tell = tell.clone();
    move |message| {
      let _ = tell.send(format!("every {}", message.text()));
    }
  });
  worker.once(event::Console, move |message| {
    let _ = tell.send(format!("once {}", message.text()));
  });
  for said in ["one", "two", "three"] {
    if said == "three" {
      worker.off(every);
    }
    let logged = worker
      .wait_for_event(event::Console)
      .matching(move |message| message.text() == said)
      .timeout(WAIT);
    page
      .evaluate::<()>("said => window.worker.postMessage(said)")
      .arg(&said)
      .await?;
    logged.await?;
  }
  let mut heard = Vec::new();
  while let Ok(line) = told.try_recv() {
    heard.push(line);
  }
  ensure!(heard == ["every one", "once one", "every two"], "{heard:?}");

  page.set_default_timeout(Duration::from_millis(50));
  let silent = worker.wait_for_event(event::Console).await.err();
  page.set_default_timeout(WAIT);
  ensure!(
    matches!(silent, Some(FerriError::Timeout { timeout_ms: 50, .. })),
    "{silent:?}"
  );

  let (logged, closed) = (
    worker.wait_for_event(event::Console),
    worker.wait_for_event(event::Close),
  );
  page.evaluate::<()>("() => window.worker.terminate()").await?;
  ensure!(closed.await?.is_same(&worker));
  let error = logged.await.err();
  ensure!(
    error.as_ref().is_some_and(FerriError::is_target_closed_error),
    "{error:?}"
  );
  Ok(())
}

async fn values(context: &BrowserContext, page: &Page) -> anyhow::Result<()> {
  page
    .expose_function("add", |(a, b): (f64, f64)| async move {
      if b < 0.0 {
        return Err("no subtraction");
      }
      Ok(a + b)
    })
    .await?;
  let sum: f64 = page.evaluate("() => window.add(20, 22)").await?;
  ensure!((sum - 42.0).abs() < f64::EPSILON, "20 + 22 is {sum}");
  let refused: String = page
    .evaluate("() => window.add(1, -1).catch(error => error.message)")
    .await?;
  ensure!(refused.contains("no subtraction"), "the page was told {refused:?}");

  context
    .add_cookies([
      CookieData::new("beta", "1").url(ORIGIN),
      CookieData::new("theme", "dark").url(ORIGIN),
    ])
    .await?;
  let cookies: String = page.evaluate("() => document.cookie").await?;
  ensure!(
    cookies.contains("beta=1") && cookies.contains("theme=dark"),
    "{cookies}"
  );

  let request = page.wait_for_request("**/headers").timeout(WAIT);
  context.set_extra_http_headers([("x-from", "rust")]).await?;
  answered(page, "/headers").await?;
  let headers = request.await?.all_headers().await?;
  ensure!(
    headers.get("x-from").is_some_and(|value| value == "rust"),
    "{headers:?}"
  );
  Ok(())
}

async fn page_functions(page: &Page) -> anyhow::Result<()> {
  #[derive(serde::Serialize)]
  struct Pick<'a> {
    from: &'a JSHandle,
    at: usize,
  }

  page
    .set_content("<ul><li>one</li><li>two</li></ul><iframe srcdoc='<b>in</b>'></iframe>")
    .await?;
  let items: u32 = page
    .evaluate("sel => document.querySelectorAll(sel).length")
    .arg("li")
    .await?;
  ensure!(items == 2, "{items} items");
  page.evaluate::<()>("() => { window.list = ['a', 'b', 'c']; }").await?;

  let list = page.evaluate_handle("() => window.list").await?;
  let same: bool = page.evaluate("list => list === window.list").arg(&list).await?;
  ensure!(same, "the handle is not the object it points at");
  let picked: (String, Option<String>) = page
    .evaluate("([one, two]) => [one.from[one.at], two.from[two.at]]")
    .arg(&[Pick { from: &list, at: 1 }, Pick { from: &list, at: 9 }])
    .await?;
  ensure!(picked == ("b".into(), None), "{picked:?}");
  let joined: String = list.evaluate("(list, by) => list.join(by)").arg("+").await?;
  ensure!(joined == "a+b+c", "{joined}");
  let length = list.evaluate_handle("list => list.length").await?;
  ensure!(
    page.evaluate::<u8>("n => n + 1").arg(&length).await? == 4,
    "a number by its handle"
  );
  list.dispose().await?;
  let gone = page.evaluate::<bool>("list => !!list").arg(&list).await;
  ensure!(
    matches!(&gone, Err(error) if error.is_target_closed_error()),
    "a handle disposed of: {gone:?}"
  );

  let texts: Vec<String> = page
    .locator("li")
    .evaluate_all("(els, end) => els.map(el => el.textContent + end)")
    .arg("!")
    .await?;
  ensure!(texts == ["one!", "two!"], "{texts:?}");
  let second = page.locator("li").nth(1);
  let text: String = second
    .evaluate("(el, end) => el.textContent + end")
    .arg("?")
    .timeout(WAIT)
    .await?;
  ensure!(text == "two?", "{text}");
  let element = second.element_handle().await?;
  let siblings: usize = element
    .evaluate("(el, other) => el.compareDocumentPosition(other) & 2 ? el.parentNode.children.length : 0")
    .arg(&page.locator("li").first().element_handle().await?)
    .await?;
  ensure!(siblings == 2, "{siblings} siblings");
  let first: String = page
    .eval_on_selector("li", "(li, end) => li.textContent + end")
    .arg(".")
    .await?;
  ensure!(first == "one.", "{first}");

  let frame = page.frame_locator("iframe").locator("b").element_handle().await?;
  let inside: String = frame.evaluate("b => b.ownerDocument.body.innerHTML").await?;
  ensure!(inside.contains("in"), "{inside}");

  let worker = page.wait_for_event(event::Worker).timeout(WAIT);
  page
    .evaluate::<()>(
      "() => new Promise(done => {
        window.worker = new Worker('data:text/javascript,self.base = 40; postMessage(0)');
        window.worker.onmessage = () => done();
      })",
    )
    .await?;
  // The worker is there before its script has run.
  let sum: i32 = worker
    .await?
    .evaluate(
      "async n => {
        while (self.base === undefined) await new Promise(done => setTimeout(done, 10));
        return self.base + n;
      }",
    )
    .arg(&2)
    .await?;
  ensure!(sum == 42, "the worker gave {sum}");

  let refused = page
    .evaluate::<u32>("() => document.querySelector('li').textContent")
    .await;
  let Err(FerriError::UnexpectedResult { value, expected, .. }) = &refused else {
    anyhow::bail!("a text was taken for a number: {refused:?}");
  };
  ensure!((value.as_str(), expected.as_str()) == ("\"one\"", "u32"), "{refused:?}");
  Ok(())
}

async fn waits(page: &Page) -> anyhow::Result<()> {
  page
    .evaluate::<()>("() => { window.calls = 0; setTimeout(() => { window.ready = { by: 3 }; }, 50); }")
    .await?;
  let ready = page
    .wait_for_function("n => window.ready && window.ready.by === n && window.ready")
    .arg(&3)
    .polling(10)
    .timeout(WAIT)
    .await?;
  let by: u8 = ready.evaluate("ready => ready.by").await?;
  ensure!(by == 3, "{by}");
  page
    .locator("ul")
    .wait_for_function("(ul, n) => ul.children.length === n && window.ready")
    .arg(&2)
    .timeout(WAIT)
    .await?;

  // A function that throws ends the wait, whatever its words: an error of
  // the browser's own about a node that is "not found" does not.
  let thrown = "() => { throw new Error('the node was not found, detached') }";
  for refused in [
    page.wait_for_function(thrown).timeout(WAIT).await.map(|_| ()),
    page.locator("ul").wait_for_function(thrown).timeout(WAIT).await,
    page.locator("ul").evaluate(thrown).timeout(WAIT).await,
  ] {
    ensure!(
      matches!(&refused, Err(FerriError::Evaluation(message)) if message.contains("was not found")),
      "{refused:?}"
    );
  }
  let many = page.locator("li").wait_for_function("() => true").timeout(WAIT).await;
  ensure!(
    matches!(many, Err(FerriError::StrictModeViolation { count: 2, .. })),
    "{many:?}"
  );
  Ok(())
}

async fn drives(browser: BrowserType) -> anyhow::Result<()> {
  let browser = browser.launch().headless(true).timeout(WAIT).await?;
  let context = browser.new_context().await?;
  context
    .route(format!("{ORIGIN}/**"), |route| {
      let page = route.request().url().ends_with(".test/");
      let body = if page {
        "<!doctype html><title>Rust</title>"
      } else {
        "page"
      };
      route.fulfill().content_type("text/html").body(body)
    })
    .await?;
  let (opened, page) = tokio::join!(
    context.wait_for_event(event::Page).timeout(WAIT).into_future(),
    context.new_page().into_future()
  );
  let page = page?;
  ensure!(opened? == page, "the page announced is not the one opened");
  page.goto(format!("{ORIGIN}/")).await?;
  routes(&page).await.context("routes")?;
  events(&page).await.context("events")?;
  workers(&page).await.context("workers")?;
  values(&context, &page).await.context("values")?;
  page_functions(&page).await.context("page functions")?;
  waits(&page).await.context("waits")?;
  handlers(&context).await.context("handlers")?;
  registrations(&context).await.context("registrations")?;
  expectations(&browser, &context).await.context("expectations")?;
  Box::pin(options(&browser)).await.context("options")?;
  Box::pin(types(&browser)).await.context("types")?;
  Box::pin(builders(&context)).await.context("builders")?;
  Box::pin(verbs(&context)).await.context("verbs")?;
  ergonomics::results(&page)
    .await
    .map_err(|error| anyhow::anyhow!(error))?;
  Box::pin(ergonomics::strings(&context)).await.context("strings")?;
  Box::pin(ergonomics::answers(&context)).await.context("answers")?;
  Box::pin(ergonomics::errors(&browser)).await.context("errors")?;
  Box::pin(ergonomics::conversions(&browser))
    .await
    .context("conversions")?;
  Box::pin(ergonomics::references(&context)).await.context("references")?;
  Box::pin(ergonomics::nothing(&page)).await.context("nothing")?;
  Box::pin(ergonomics::names(&browser)).await.context("names")?;
  browser.close().await?;
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rust_program_drives_chromium() -> anyhow::Result<()> {
  Box::pin(drives(chromium())).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rust_program_drives_firefox() -> anyhow::Result<()> {
  Box::pin(drives(firefox())).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rust_program_drives_webkit() -> anyhow::Result<()> {
  Box::pin(drives(webkit())).await
}

/// A permission granted to one origin is not granted to another.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_goes_to_the_origin_named() -> anyhow::Result<()> {
  let browser = chromium().launch().await?;
  let context = browser.new_context().await?;
  context
    .route("https://*.test/", |route| route.fulfill().body("page"))
    .await?;
  context
    .grant_permissions(["geolocation"])
    .origin("https://one.test")
    .await?;
  let page = context.new_page().await?;
  for (origin, expected) in [("https://one.test", "granted"), ("https://two.test", "prompt")] {
    page.goto(format!("{origin}/")).await?;
    let state: String = page
      .evaluate(
        "() => isSecureContext ? navigator.permissions.query({ name: 'geolocation' }).then(p => p.state) : 'insecure'",
      )
      .await?;
    ensure!(state == expected, "{origin} has geolocation {state}");
  }
  browser.close().await?;
  Ok(())
}
