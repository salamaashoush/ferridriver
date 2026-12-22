//! The `/annotate/*` surface a remote viewer uses, against a real browser: pins staged
//! over HTTP, the event stream that keeps the viewer's picture current, and the
//! `collect` call that waits for the batch.

use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Context as _, bail, ensure};
use serde_json::{Value, json};
use tokio::sync::mpsc;

const TOKEN: &str = "annotate-control";
const PAGE: &str = "data:text/html,<title>first</title><body style=margin:0;height:3000px>\
<button id=one style=position:absolute;left:10px;top:100px;width:100px;height:40px;transition:1s>One</button>\
<button id=two style=position:absolute;left:10px;top:900px;width:100px;height:40px>Two</button>";
const OTHER: &str = "data:text/html,<title>second</title><body style=margin:0>\
<button id=other style=position:absolute;left:10px;top:100px;width:100px;height:40px>Other</button>";

struct Server {
  child: Option<Child>,
  extra: Vec<String>,
  /// Home directory, for tests that must not see this machine's real state.
  home: Option<std::path::PathBuf>,
  base: String,
  http: reqwest::Client,
  mcp_session: String,
  dir: tempfile::TempDir,
}

impl Drop for Server {
  fn drop(&mut self) {
    self.stop();
  }
}

impl Server {
  async fn start(extra: &[&str]) -> anyhow::Result<Self> {
    let mut server = Self {
      child: None,
      extra: extra.iter().map(|arg| (*arg).to_owned()).collect(),
      home: None,
      base: String::new(),
      http: reqwest::Client::builder().no_proxy().build()?,
      mcp_session: String::new(),
      dir: tempfile::tempdir()?,
    };
    server.restart().await?;
    Ok(server)
  }

  /// Kill the server, if one runs, and start one in the same directory.
  async fn restart(&mut self) -> anyhow::Result<()> {
    self.stop();
    self.mcp_session.clear();
    let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let binary = binary();
    self.child = Some(
      Command::new(binary)
        .args(["mcp", "--headless", "--no-inherit", "--transport", "http", "--port"])
        .arg(port.to_string())
        .args(if self.home.is_some() {
          &[][..]
        } else {
          &["--annotate-mode", "remote", "--annotate-token", TOKEN][..]
        })
        .args(&self.extra)
        .envs(
          self
            .home
            .iter()
            .flat_map(|home| [("HOME", home.clone()), ("XDG_CACHE_HOME", home.join("cache"))]),
        )
        .current_dir(self.dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()?,
    );
    self.base = format!("http://127.0.0.1:{port}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err() {
      ensure!(tokio::time::Instant::now() < deadline, "the MCP server never listened");
      tokio::time::sleep(Duration::from_millis(50)).await;
    }
    self.initialize().await
  }

  /// Another agent on the same server.
  async fn colleague(&self) -> anyhow::Result<Self> {
    let mut agent = Self {
      child: None,
      extra: Vec::new(),
      home: None,
      base: self.base.clone(),
      http: self.http.clone(),
      mcp_session: String::new(),
      dir: tempfile::tempdir()?,
    };
    agent.initialize().await?;
    Ok(agent)
  }

  async fn initialize(&mut self) -> anyhow::Result<()> {
    let init = self
      .mcp_post(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}))
      .await?;
    init
      .headers()
      .get("mcp-session-id")
      .and_then(|value| value.to_str().ok())
      .context("an MCP session id")?
      .clone_into(&mut self.mcp_session);
    init.text().await?;
    self
      .mcp_post(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
      .await?;
    Ok(())
  }

  fn stop(&mut self) {
    if let Some(mut child) = self.child.take() {
      let _ = child.kill();
      let _ = child.wait();
    }
  }

  async fn mcp_post(&self, body: &Value) -> anyhow::Result<reqwest::Response> {
    let mut request = self
      .http
      .post(format!("{}/mcp", self.base))
      .header("accept", "application/json, text/event-stream")
      .timeout(Duration::from_secs(60))
      .json(body);
    if !self.mcp_session.is_empty() {
      request = request.header("mcp-session-id", &self.mcp_session);
    }
    Ok(request.send().await?)
  }

  /// Call a tool and return its text.
  async fn tool(&self, name: &str, arguments: Value) -> anyhow::Result<String> {
    let reply = self
      .mcp_post(&json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": name, "arguments": arguments}}))
      .await?
      .text()
      .await?;
    let message: Value = reply
      .lines()
      .map(|line| line.strip_prefix("data:").unwrap_or(line).trim())
      .filter_map(|line| serde_json::from_str::<Value>(line).ok())
      .find(|message| message.get("result").is_some() || message.get("error").is_some())
      .with_context(|| format!("no reply to {name}: {reply}"))?;
    let text = message["result"]["content"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(|block| block["text"].as_str())
      .collect::<Vec<_>>()
      .join("\n");
    ensure!(
      message["result"]["isError"] != true && message.get("error").is_none(),
      "{name} failed: {message}"
    );
    Ok(text)
  }

  async fn script(&self, source: &str) -> anyhow::Result<()> {
    self.tool("run_script", json!({"source": source})).await.map(drop)
  }

  async fn annotate(&self, path: &str, body: Value) -> anyhow::Result<(u16, Value)> {
    let reply = self
      .http
      .post(format!("{}/annotate/{path}", self.base))
      .bearer_auth(TOKEN)
      .timeout(Duration::from_secs(30))
      .json(&body)
      .send()
      .await?;
    let status = reply.status().as_u16();
    Ok((status, reply.json().await?))
  }

  async fn pin(&self, body: Value) -> anyhow::Result<Value> {
    let (status, view) = self.annotate("pins", body).await?;
    ensure!(status == 200, "staging answered {status}: {view}");
    Ok(view)
  }

  async fn events(&self) -> anyhow::Result<mpsc::UnboundedReceiver<Value>> {
    let mut stream = self
      .http
      .get(format!("{}/annotate/events", self.base))
      .bearer_auth(TOKEN)
      .send()
      .await?
      .error_for_status()?;
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
      let mut buffer = String::new();
      while let Ok(Some(chunk)) = stream.chunk().await {
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(end) = buffer.find("\n\n") {
          let frame: String = buffer.drain(..end + 2).collect();
          if let Some(data) = frame.lines().find_map(|line| line.strip_prefix("data:"))
            && let Ok(event) = serde_json::from_str(data.trim())
            && tx.send(event).is_err()
          {
            return;
          }
        }
      }
    });
    Ok(rx)
  }
}

async fn until(
  events: &mut mpsc::UnboundedReceiver<Value>,
  what: &str,
  wanted: impl Fn(&Value) -> bool,
) -> anyhow::Result<Value> {
  let mut seen = Vec::new();
  let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
  loop {
    match tokio::time::timeout_at(deadline, events.recv()).await {
      Ok(Some(event)) if wanted(&event) => return Ok(event),
      Ok(Some(event)) => seen.push(event),
      Ok(None) => bail!("the stream ended before {what}: {seen:#?}"),
      Err(_) => bail!("never saw {what}: {seen:#?}"),
    }
  }
}

fn is_snapshot(event: &Value) -> bool {
  event["type"] == "snapshot"
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_pins_scrolls_switches_tabs_and_answers_collect() -> anyhow::Result<()> {
  let server = Server::start(&[]).await?;
  server.tool("navigate", json!({"url": PAGE})).await?;
  let mut events = server.events().await?;
  let first = until(&mut events, "the first snapshot", is_snapshot).await?;
  assert_eq!(first["staged"], json!([]));

  // The rect a viewer sends may belong to whatever it hovered before.
  let one = server
    .pin(
      json!({"pin": {"pinId": "a", "note": "first", "clientX": 50, "clientY": 120,
      "rect": {"x": 0, "y": 0, "width": 900, "height": 9}}}),
    )
    .await?;
  assert_eq!(one["exactSelector"], "#one");
  assert_eq!(
    one["rect"],
    json!({"x": 10.0, "y": 100.0, "width": 100.0, "height": 40.0})
  );

  // Scrolling moves the pin and takes it off screen; hit testing follows the scroll.
  server
    .script("await page.evaluate(() => window.scrollTo(0, 800))")
    .await?;
  let scrolled = until(&mut events, "the pin moving", |event| {
    is_snapshot(event) && event["staged"][0]["rect"]["y"] == -700.0
  })
  .await?;
  assert_eq!(scrolled["staged"][0]["visible"], false);
  let two = server
    .pin(json!({"pin": {"pinId": "b", "note": "second", "clientX": 50, "clientY": 120}}))
    .await?;
  assert_eq!(two["exactSelector"], "#two");
  assert_eq!(two["number"], 2);

  let (status, nothing) = server
    .annotate("pins", json!({"pin": {"clientX": 5000, "clientY": 5000}}))
    .await?;
  assert_eq!(status, 400, "{nothing}");

  // Deleting renumbers what is left.
  server
    .http
    .delete(format!("{}/annotate/pins/a", server.base))
    .bearer_auth(TOKEN)
    .send()
    .await?;
  let renumbered = until(&mut events, "the new numbering", |event| {
    is_snapshot(event) && event["staged"].as_array().is_some_and(|staged| staged.len() == 1)
  })
  .await?;
  assert_eq!(renumbered["staged"][0]["pinId"], "b");
  assert_eq!(renumbered["staged"][0]["number"], 1);

  // The stream follows the agent to another tab, and pins on the first one stay.
  server
    .script(&format!(
      "const other = await context.newPage(); await other.goto({OTHER:?}); await other.bringToFront();"
    ))
    .await?;
  server
    .tool("page", json!({"action": "select", "page_index": 1}))
    .await?;
  until(&mut events, "the second tab's snapshot", |event| {
    is_snapshot(event) && event["staged"] == json!([])
  })
  .await?;
  let other = server
    .pin(json!({"pin": {"pinId": "c", "note": "third", "clientX": 50, "clientY": 120}}))
    .await?;
  assert_eq!(other["exactSelector"], "#other");
  server
    .tool("page", json!({"action": "select", "page_index": 0}))
    .await?;
  let back = until(&mut events, "the first tab's pins", |event| {
    is_snapshot(event) && event["staged"][0]["pinId"] == "b"
  })
  .await?;
  assert_eq!(back["collecting"], false);

  // An agent waiting in `collect` gets the batch the viewer sends.
  let collect = server.tool("annotate", json!({"action": "collect", "timeout_ms": 20_000}));
  let answer = async {
    until(&mut events, "the request", |event| event["type"] == "collect_requested").await?;
    let (status, batch) = server.annotate("submit", json!({})).await?;
    ensure!(status == 200, "submit answered {status}: {batch}");
    Ok(batch)
  };
  let (collected, batch) = tokio::try_join!(collect, answer)?;
  ensure!(collected.contains("second"), "{collected}");
  assert_eq!(batch["pins"][0]["target"]["exactSelector"], "#two");
  let sent = until(&mut events, "the batch", |event| event["type"] == "batch_finalized").await?;
  assert_eq!(sent["pin_ids"], json!(["b"]));
  until(&mut events, "the acknowledgement", |event| {
    is_snapshot(event) && event["pending_batches"] == 0 && event["collecting"] == false
  })
  .await?;
  Ok(())
}

fn binary() -> std::ffi::OsString {
  std::env::var_os("FERRIDRIVER_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_ferridriver").into())
}

/// A browser other processes attach to, and its endpoint.
async fn serve_browser() -> anyhow::Result<(tokio::process::Child, String)> {
  let mut browser = tokio::process::Command::new(binary())
    .args(["browser", "serve", "--port", "0"])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true)
    .spawn()?;
  let stdout = browser.stdout.take().context("the browser's output")?;
  let endpoint = tokio::time::timeout(
    Duration::from_secs(30),
    tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(stdout)).next_line(),
  )
  .await??
  .context("the browser's endpoint")?;
  Ok((browser, endpoint))
}

/// A viewer opened next to a browser that is already running names the tab it shows, and
/// may do so before the agent has made any call.
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_names_a_tab_before_the_agent_does_anything() -> anyhow::Result<()> {
  let (_browser, endpoint) = serve_browser().await?;

  let app = ferridriver::BrowserType::with_backend(
    ferridriver::options::BrowserKind::Chromium,
    ferridriver::backend::BackendKind::CdpWs,
  )
  .connect_over_cdp(&endpoint, ferridriver::options::ConnectOverCdpOptions::default())
  .await?;
  let tab = app.page().await?;
  tab.goto(PAGE).await?;
  let target = tab.main_frame().id().to_string();

  let server = Server::start(&["--connect", &endpoint]).await?;
  let (status, hit) = server
    .annotate("inspect", json!({"page": target, "x": 50, "y": 120}))
    .await?;
  assert_eq!((status, &hit["exactSelector"]), (200, &json!("#one")), "{hit}");

  let (status, missing) = server
    .annotate("inspect", json!({"page": "GONE", "x": 1, "y": 1}))
    .await?;
  assert_eq!(status, 404, "{missing}");
  Ok(())
}

async fn try_edits(server: &Server) -> anyhow::Result<()> {
  let (status, tried) = server
    .annotate(
      "pins/a/edits",
      json!({"edits": [
      {"property": "text", "value": "Buy"}, {"property": "background-color", "value": "red"}]}),
    )
    .await?;
  assert_eq!(status, 200, "{tried}");
  assert_eq!(
    tried["edits"][0],
    json!({"property": "text", "before": "One", "after": "Buy"})
  );
  assert_eq!(tried["edits"][1]["after"], "rgb(255, 0, 0)");
  // Trying again starts from the original, not from the last try.
  let original = tried["edits"][1]["before"].clone();
  let (_, tried) = server
    .annotate(
      "pins/a/edits",
      json!({"edits": [
      {"property": "text", "value": "Buy"}, {"property": "background-color", "value": "blue"}]}),
    )
    .await?;
  assert_eq!(
    tried["edits"][1],
    json!({"property": "background-color", "before": original, "after": "rgb(0, 0, 255)"})
  );
  let (status, refused) = server
    .annotate(
      "pins/a/edits",
      json!({"edits": [{"property": "color", "value": "nope"}]}),
    )
    .await?;
  assert_eq!(status, 400, "{refused}");
  server
    .script(
      "if (await page.locator('#one').textContent() !== 'Buy') throw new Error('a refused change undid the others')",
    )
    .await?;
  Ok(())
}

async fn sent_pin_follows_the_page(server: &Server, events: &mut mpsc::UnboundedReceiver<Value>) -> anyhow::Result<()> {
  for (scroll, y, visible) in [(60, 40.0, true), (600, -500.0, false), (0, 100.0, true)] {
    server
      .script(&format!("await page.evaluate(() => scrollTo(0, {scroll}))"))
      .await?;
    let moved = until(events, "the sent pin to follow", |event| {
      is_snapshot(event) && event["sent"][0]["pins"][0]["rect"]["y"] == y
    })
    .await?;
    assert_eq!(moved["sent"][0]["pins"][0]["visible"], visible);
  }
  Ok(())
}

/// One pin's life with an agent: asked about, answered, settled, reopened, and still there
/// after the server restarted.
#[tokio::test(flavor = "multi_thread")]
async fn agent_and_person_settle_a_pin_across_a_restart() -> anyhow::Result<()> {
  let mut server = Server::start(&[]).await?;
  server.tool("navigate", json!({"url": PAGE})).await?;
  let mut events = server.events().await?;
  until(&mut events, "the first snapshot", is_snapshot).await?;

  server
    .pin(
      json!({"pin": {"pinId": "a", "note": "Wrong label", "clientX": 50, "clientY": 120,
      "relatedPoints": [[50, 125]]}}),
    )
    .await?;
  try_edits(&server).await?;

  let (status, batch) = server.annotate("submit", json!({})).await?;
  assert_eq!(status, 200, "{batch}");
  let id = batch["id"].as_str().context("a batch id")?.to_owned();
  assert!(batch["pins"][0]["proposedImageUri"].is_string(), "{batch}");
  server
    .script("if (await page.locator('#one').textContent() !== 'One') throw new Error('the change was not undone')")
    .await?;

  let delivered = server.tool("annotate", json!({"action": "collect"})).await?;
  assert!(delivered.contains("`One` -> `Buy`"), "{delivered}");

  let asking = server.tool(
    "annotate",
    json!({"action": "ask", "pin": "1", "message": "Buy or Buy now?", "timeout_ms": 20_000}),
  );
  let answering = async {
    let asked = until(&mut events, "the question", |event| {
      is_snapshot(event) && event["sent"][0]["pins"][0]["status"] == "question"
    })
    .await?;
    assert_eq!(asked["sent"][0]["pins"][0]["thread"][0]["text"], "Buy or Buy now?");
    let (status, pin) = server
      .annotate(
        &format!("batches/{id}/pins/a/reply"),
        json!({"text": "Buy now", "author": {"id": "u", "name": "Salama"}}),
      )
      .await?;
    ensure!(status == 200, "{pin}");
    Ok(())
  };
  let (answer, ()) = tokio::try_join!(asking, answering)?;
  assert!(answer.contains("Person (Salama)"), "{answer}");
  assert!(
    answer.contains("<human-annotation-note>Buy now</human-annotation-note>"),
    "{answer}"
  );

  sent_pin_follows_the_page(&server, &mut events).await?;

  let done = server
    .tool(
      "annotate",
      json!({"action": "resolve", "pin": "1", "message": "It says Buy now"}),
    )
    .await?;
  assert!(done.contains("No pins of this batch are open"), "{done}");

  // A person writes again while no agent waits, and the server goes down.
  let (status, _) = server
    .annotate(&format!("batches/{id}/pins/a/reply"), json!({"text": "Still wrong"}))
    .await?;
  assert_eq!(status, 200);
  server
    .pin(json!({"pin": {"pinId": "draft", "note": "Not sent yet", "clientX": 50, "clientY": 120}}))
    .await?;
  tokio::time::sleep(Duration::from_millis(500)).await;
  server.restart().await?;

  server.tool("navigate", json!({"url": PAGE})).await?;
  let mut events = server.events().await?;
  let back = until(&mut events, "the unsent pin", |event| {
    is_snapshot(event) && event["staged"][0]["pinId"] == "draft"
  })
  .await?;
  assert_eq!(back["sent"][0]["pins"][0]["status"], "open");
  let reply = server.tool("annotate", json!({"action": "collect"})).await?;
  assert!(
    reply.contains("Still wrong [new]") || reply.contains("[new]: <human-annotation-note>Still wrong"),
    "{reply}"
  );
  Ok(())
}

/// Remote viewers have no overlay in the page to do the freezing.
#[tokio::test(flavor = "multi_thread")]
async fn freezing_holds_a_page_nobody_has_an_overlay_on() -> anyhow::Result<()> {
  let server = Server::start(&[]).await?;
  server.tool("navigate", json!({"url": PAGE})).await?;
  let mut events = server.events().await?;
  until(&mut events, "the first snapshot", is_snapshot).await?;
  server
    .script("await page.evaluate(() => { window.n = 0; setInterval(() => window.n++, 10); })")
    .await?;
  let (status, reply) = server.annotate("freeze", json!({"frozen": true})).await?;
  assert_eq!(status, 200, "{reply}");
  until(&mut events, "the frozen state", |event| {
    is_snapshot(event) && event["frozen"] == true
  })
  .await?;
  server
    .script(
      "const a = await page.evaluate(() => window.n); await new Promise(r => setTimeout(r, 200));
       if (await page.evaluate(() => window.n) !== a) throw new Error('it ticks');",
    )
    .await?;
  server.annotate("freeze", json!({"frozen": false})).await?;
  server
    .script(
      "const a = await page.evaluate(() => window.n); await new Promise(r => setTimeout(r, 200));
       if (await page.evaluate(() => window.n) === a) throw new Error('it stopped for good');",
    )
    .await?;
  Ok(())
}

/// `ferridriver annotate` has the window; the agent's server starts later, in the same
/// project. What was sent reaches it, and what was not sent yet moves over with the page.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_hands_its_feedback_to_a_server_started_later() -> anyhow::Result<()> {
  let (_browser, endpoint) = serve_browser().await?;
  let project = tempfile::tempdir()?;
  let home = project.path().join("home");
  std::fs::create_dir_all(&home)?;
  let _window = tokio::process::Command::new(binary())
    .args(["annotate", PAGE, "--ws-endpoint", &endpoint])
    .env("HOME", &home)
    .env("XDG_CACHE_HOME", home.join("cache"))
    .current_dir(project.path())
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true)
    .spawn()?;

  let person = Person::on(&endpoint, "first").await?;
  person.drop_pin((50.0, 120.0), "sent before").await?;
  person.press_send().await?;
  tokio::time::sleep(Duration::from_millis(1500)).await;
  person.drop_pin((90.0, 105.0), "still a draft").await?;
  tokio::time::sleep(Duration::from_millis(800)).await;

  let mut server = Server {
    child: None,
    extra: Vec::new(),
    home: Some(home),
    base: String::new(),
    http: reqwest::Client::builder().no_proxy().build()?,
    mcp_session: String::new(),
    dir: project,
  };
  server.restart().await?;
  let first = server.tool("annotate", json!({"action": "collect"})).await?;
  assert!(
    first.contains("sent before") && !first.contains("still a draft"),
    "{first}"
  );

  let waiting = server.tool("annotate", json!({"action": "collect", "timeout_ms": 25_000}));
  let sending = async {
    tokio::time::sleep(Duration::from_millis(3000)).await;
    person.press_send().await
  };
  let (second, ()) = tokio::try_join!(waiting, sending)?;
  assert!(second.contains("still a draft"), "{second}");
  Ok(())
}

/// Somebody at the window: input that does not come from ferridriver's own page handles.
struct Person {
  cdp: ferridriver::cdp_session::CdpSession,
  _browser: ferridriver::Browser,
}

impl Person {
  async fn on(endpoint: &str, title: &str) -> anyhow::Result<Self> {
    let browser = ferridriver::BrowserType::with_backend(
      ferridriver::options::BrowserKind::Chromium,
      ferridriver::backend::BackendKind::CdpWs,
    )
    .connect_over_cdp(endpoint, ferridriver::options::ConnectOverCdpOptions::default())
    .await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
      for page in browser.default_context().pages() {
        if page.title().await.is_ok_and(|shown| shown == title) {
          // The window mounts its dock right after the page loaded.
          tokio::time::sleep(Duration::from_millis(1500)).await;
          let cdp = page.context().context("a context")?.new_cdp_session(&page).await?;
          return Ok(Self { cdp, _browser: browser });
        }
      }
      ensure!(
        tokio::time::Instant::now() < deadline,
        "the window never showed {title}"
      );
      tokio::time::sleep(Duration::from_millis(100)).await;
    }
  }

  async fn key(&self, key: &str, code: u32, modifiers: u32, text: Option<&str>) -> anyhow::Result<()> {
    for kind in ["keyDown", "keyUp"] {
      let mut event = json!({"type": kind, "key": key, "windowsVirtualKeyCode": code, "modifiers": modifiers});
      if let (Some(text), "keyDown") = (text, kind) {
        event["text"] = text.into();
      }
      self.cdp.send("Input.dispatchKeyEvent", event).await?;
    }
    Ok(())
  }

  async fn drop_pin(&self, (x, y): (f64, f64), note: &str) -> anyhow::Result<()> {
    for (kind, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
      let button = if kind == "mouseMoved" { "none" } else { "left" };
      self
        .cdp
        .send(
          "Input.dispatchMouseEvent",
          json!({"type": kind, "x": x, "y": y, "buttons": buttons, "button": button, "clickCount": 1}),
        )
        .await?;
    }
    for char in note.chars() {
      self.key(&char.to_string(), 0, 0, Some(&char.to_string())).await?;
    }
    self.key("Enter", 13, 0, Some("\r")).await
  }

  async fn press_send(&self) -> anyhow::Result<()> {
    self.key("Enter", 13, 2, None).await
  }
}

/// Two agents wait on one page; each batch goes to exactly one of them. The browser then
/// dies with a pin unsent, and the pin is there again in the next one.
#[tokio::test(flavor = "multi_thread")]
async fn two_agents_share_the_work_and_a_dead_browser_loses_nothing() -> anyhow::Result<()> {
  let server = Server::start(&[]).await?;
  let colleague = server.colleague().await?;
  server.tool("navigate", json!({"url": PAGE})).await?;
  let mut events = server.events().await?;
  until(&mut events, "the first snapshot", is_snapshot).await?;

  let send = async |id: &str| {
    server
      .pin(json!({"pin": {"pinId": id, "note": format!("note {id}"), "clientX": 50, "clientY": 120}}))
      .await?;
    let (status, batch) = server.annotate("submit", json!({})).await?;
    ensure!(status == 200, "{batch}");
    anyhow::Ok(())
  };
  let collect = json!({"action": "collect", "timeout_ms": 20_000});
  let sending = async {
    tokio::time::sleep(Duration::from_millis(1000)).await;
    send("first").await?;
    send("second").await
  };
  let (one, two, ()) = tokio::try_join!(
    server.tool("annotate", collect.clone()),
    colleague.tool("annotate", collect.clone()),
    sending
  )?;
  let holds = |text: &str| ["note first", "note second"].map(|note| text.contains(note));
  let mut got = [holds(&one), holds(&two)];
  got.sort_unstable();
  assert_eq!(got, [[false, true], [true, false]], "{one}\n---\n{two}");

  server
    .pin(json!({"pin": {"pinId": "kept", "note": "Survives", "clientX": 50, "clientY": 120}}))
    .await?;
  let pid = server.child.as_ref().context("a running server")?.id().to_string();
  let killed = Command::new("pkill").args(["-KILL", "-P", &pid]).status()?;
  ensure!(killed.success(), "the server had no browser to kill");
  tokio::time::sleep(Duration::from_millis(500)).await;
  server.tool("navigate", json!({"url": PAGE})).await?;
  let mut events = server.events().await?;
  let back = until(&mut events, "the unsent pin", |event| {
    is_snapshot(event) && event["staged"][0]["pinId"] == "kept"
  })
  .await?;
  assert_eq!(back["staged"][0]["note"], "Survives");
  Ok(())
}

/// Annotation is available in every default server. Until somebody asks for it, it must
/// leave no trace on the page, on disk, or in the browser.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_nobody_annotates_with_does_nothing_for_it() -> anyhow::Result<()> {
  let project = tempfile::tempdir()?;
  let home = project.path().join("home");
  std::fs::create_dir_all(&home)?;
  let mut server = Server {
    child: None,
    extra: Vec::new(),
    home: Some(home.clone()),
    base: String::new(),
    http: reqwest::Client::builder().no_proxy().build()?,
    mcp_session: String::new(),
    dir: project,
  };
  server.restart().await?;
  server.tool("navigate", json!({"url": PAGE})).await?;
  server.tool("snapshot", json!({})).await?;
  server.tool("screenshot", json!({})).await?;
  server
    .script(
      "await page.click('#one');
       await page.keyboard.press('Tab');
       const cdp = await context.newCDPSession(page);
       const worlds = [];
       cdp.on('Runtime.executionContextCreated', event => worlds.push(event.context.name));
       await cdp.send('Runtime.enable');
       await new Promise(resolve => setTimeout(resolve, 200));
       const found = await page.evaluate(() => [
         document.querySelectorAll('[data-fd-internal]').length,
         Object.getOwnPropertyNames(window).filter(name => /annotat/i.test(name)).length,
         setTimeout.toString().includes('[native code]'),
       ]);
       const seen = JSON.stringify([worlds.filter(name => /annotat/i.test(name)), ...found]);
       if (seen !== '[[],0,0,true]') throw new Error(seen);",
    )
    .await?;

  let mut left = Vec::new();
  let mut folders = vec![server.dir.path().to_path_buf()];
  while let Some(folder) = folders.pop() {
    for entry in std::fs::read_dir(folder)?.flatten() {
      if entry.file_name().to_string_lossy().to_lowercase().contains("annotat") {
        left.push(entry.path());
      } else if entry.file_type()?.is_dir() {
        folders.push(entry.path());
      }
    }
  }
  assert!(left.is_empty(), "{left:?}");
  Ok(())
}
