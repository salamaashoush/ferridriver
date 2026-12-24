use ferridriver_webdriver_proto::Command;
use ferridriver_webdriver_proto::cookies::{self, AddCookie, Cookie, DeleteCookie, GetAllCookies};
use ferridriver_webdriver_proto::element::ElementReference;
use ferridriver_webdriver_proto::navigation::{Back, Forward, Refresh};
use ferridriver_webdriver_proto::session::SetTimeouts;
use ferridriver_webdriver_proto::window::GetWindowHandle;
use serde::Deserialize;
use serde_json::{Value, json};

use super::page::WebDriverPage;
use super::session::Request;
use crate::backend::{AnyElement, FrameInfo, NavLifecycle};
use crate::error::{FerriError, Result};

impl WebDriverPage {
  pub fn attach_listeners(
    &self,
    console_log: std::sync::Arc<tokio::sync::RwLock<Vec<crate::console_message::ConsoleMessage>>>,
    network_log: std::sync::Arc<tokio::sync::RwLock<Vec<crate::network::Request>>>,
    dialog_log: std::sync::Arc<tokio::sync::RwLock<Vec<crate::state::DialogEvent>>>,
  ) {
    let mut events = self.events.subscribe();
    tokio::spawn(async move {
      while let Some(event) = events.recv().await {
        match event {
          crate::events::PageEvent::Console(message) => {
            crate::state::push_capped(&mut *console_log.write().await, message, crate::state::CONSOLE_LOG_CAP);
          },
          crate::events::PageEvent::Request(request) => {
            crate::state::push_capped(&mut *network_log.write().await, request, crate::state::NETWORK_LOG_CAP);
          },
          crate::events::PageEvent::Dialog(dialog) => crate::state::push_capped(
            &mut *dialog_log.write().await,
            crate::state::DialogEvent {
              dialog_type: dialog.dialog_type().as_str().into(),
              message: dialog.message().into(),
              action: "opened".into(),
            },
            crate::state::DIALOG_LOG_CAP,
          ),
          crate::events::PageEvent::Close => break,
          _ => {},
        }
      }
    });
  }

  pub(crate) fn frame_id(&self) -> String {
    frame_id_of(&self.target)
  }

  pub(crate) fn in_frame(&self, frame_id: Option<&str>) -> Result<Self> {
    let mut page = self.clone();
    if let Some(frame_id) = frame_id {
      let (window, frames): (Option<String>, Vec<ElementReference>) =
        serde_json::from_str(frame_id).map_err(|error| FerriError::invalid_argument("frame", error.to_string()))?;
      if window != self.target.window {
        return Err(FerriError::invalid_argument("frame", "frame belongs to another window"));
      }
      std::sync::Arc::make_mut(&mut page.target).frames = frames;
    }
    Ok(page)
  }

  pub(crate) fn page_guid(&self) -> String {
    self.target.window.clone().unwrap_or_default()
  }

  /// # Errors
  ///
  /// Returns `FerriError::InvalidArgument` when `frame_id` is malformed or belongs to another
  /// window, and an error when injecting the selector engine or the `WebDriver`
  /// `POST /session/{id}/execute/sync` command fails.
  pub async fn evaluate_in_frame(&self, expression: &str, frame_id: &str) -> Result<Option<Value>> {
    let page = self.in_frame(Some(frame_id))?;
    if expression.contains("window.__fd") {
      page.ensure_engine_injected().await?;
    }
    page.evaluate(expression).await
  }

  /// # Errors
  ///
  /// Returns `FerriError::TargetClosed` if this window was closed, and an error when switching to
  /// the window for the `WebDriver` `GET /session/{id}/window` command fails. On `XCUITest`, forwards
  /// the error from activating the page in the native context.
  pub async fn bring_to_front(&self) -> Result<()> {
    self.ensure_open()?;
    if super::capabilities::uses_xcuitest(&self.capabilities) {
      return self
        .session
        .activate_native_page((*self.target).clone(), self.timeout_ms)
        .await;
    }
    self.send(&GetWindowHandle {}).await.map(|_| ())
  }

  /// # Errors
  ///
  /// Returns an error when the `WebDriver` `POST /session/{id}/execute/sync` command fails in any
  /// frame, and `FerriError::Protocol` when a frame's metadata lacks its URL or child frame list.
  pub async fn get_frame_tree(&self) -> Result<Vec<FrameInfo>> {
    let mut pending = vec![(self.in_frame(None)?, None)];
    let mut frames = Vec::new();
    while let Some((page, parent_frame_id)) = pending.pop() {
      let told: FrameTold = page
        .ask(
          "return {name:window.name,url:location.href,children:Array.from(document.querySelectorAll('iframe,frame'))};",
          vec![],
        )
        .await?;
      let frame_id = page.frame_id();
      frames.push(FrameInfo {
        frame_id: frame_id.clone(),
        parent_frame_id,
        name: told.name.unwrap_or_default(),
        url: told.url,
      });
      for element in told.children.into_iter().rev() {
        let mut child = page.clone();
        std::sync::Arc::make_mut(&mut child.target).frames.push(element);
        pending.push((child, Some(frame_id.clone())));
      }
    }
    Ok(frames)
  }

  /// # Errors
  ///
  /// Returns an error when the `WebDriver` `POST /session/{id}/execute/sync` command that reads the
  /// element's tag name fails, for example when the element reference is stale.
  pub async fn content_frame_id(&self, object_id: &str) -> Result<Option<String>> {
    let element = ElementReference::from(object_id.to_owned());
    let hosts: bool = self
      .ask(
        "return /^(IFRAME|FRAME)$/.test(arguments[0].tagName);",
        vec![json!(element)],
      )
      .await?;
    if !hosts {
      return Ok(None);
    }
    let mut child = self.clone();
    std::sync::Arc::make_mut(&mut child.target).frames.push(element);
    Ok(Some(child.frame_id()))
  }

  /// # Errors
  ///
  /// Returns `FerriError::InvalidArgument` when either frame id is malformed or belongs to another
  /// window, or `child_frame_id` names a main frame, and an error when the `WebDriver`
  /// `POST /session/{id}/execute/sync` command in the parent frame fails.
  pub async fn mark_snapshot_iframe(
    &self,
    child_frame_id: &str,
    parent_frame_id: &str,
    streamer_global: &str,
  ) -> Result<()> {
    let child = self.in_frame(Some(child_frame_id))?;
    let element = child
      .target
      .frames
      .last()
      .ok_or_else(|| FerriError::invalid_argument("frame", "main frame has no owner element"))?;
    self
      .in_frame(Some(parent_frame_id))?
      .execute_script(
        "const streamer=window[arguments[0]]; if(streamer) streamer.markIframe(arguments[1],arguments[2]);",
        vec![json!(streamer_global), json!(element), json!(child_frame_id)],
      )
      .await?;
    Ok(())
  }

  /// # Errors
  ///
  /// Forwards the error from `find_element`, including `FerriError::InvalidSelector` when no
  /// element carries the matching `data-fdref` attribute.
  pub async fn resolve_backend_node(&self, backend_node_id: i64, _ref_id: &str) -> Result<AnyElement> {
    let selector = format!("[data-fdref='{backend_node_id}']");
    self.find_element(&selector).await.map(AnyElement::WebDriver)
  }

  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when `referer` is set, and a timeout when navigating and
  /// waiting for `lifecycle` exceed `timeout_ms`. Otherwise forwards the error from `navigate`
  /// (`WebDriver` `POST /session/{id}/url`) or from reading the new document's state.
  pub async fn goto(
    &self,
    url: &str,
    lifecycle: NavLifecycle,
    timeout_ms: u64,
    referer: Option<&str>,
  ) -> Result<Option<crate::network::Response>> {
    if referer.is_some() {
      return Err(FerriError::unsupported(
        "Classic WebDriver cannot override navigation request headers",
      ));
    }
    let navigation = async {
      self.navigate(url, timeout_ms).await?;
      self.navigation_completed(lifecycle, timeout_ms).await
    };
    if timeout_ms == 0 {
      navigation.await?;
    } else {
      tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), navigation)
        .await
        .map_err(|_| FerriError::timeout("navigating WebDriver page", timeout_ms))??;
    }
    // Classic navigation returns no HTTP response metadata. Do not invent a status or headers.
    Ok(None)
  }

  async fn navigation_completed(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<()> {
    let event = match lifecycle {
      NavLifecycle::Commit => None,
      NavLifecycle::DomContentLoaded => Some("DOMContentLoaded"),
      NavLifecycle::Load => Some("load"),
    };
    let reached = self.navigation_metadata(event, timeout_ms).await?;
    let frame = FrameInfo {
      frame_id: self.frame_id(),
      parent_frame_id: None,
      name: reached.name.unwrap_or_default(),
      url: reached.url,
    };
    // The state observer runs in the dispatcher. Navigation must not return
    // before it has updated synchronous page and frame accessors.
    let observed = self.events.wait_for(
      |event| {
        matches!(event, crate::events::PageEvent::FrameNavigated(info)
        if info.frame_id == frame.frame_id && info.url == frame.url)
      },
      timeout_ms,
    );
    self
      .events
      .emit(crate::events::PageEvent::FrameNavigated(frame.clone()));
    observed.await?;
    if matches!(reached.state.as_str(), "interactive" | "complete") {
      self.events.emit(crate::events::PageEvent::DomContentLoaded);
    }
    if reached.state == "complete" {
      self.events.emit(crate::events::PageEvent::Load);
    }
    Ok(())
  }

  async fn navigation_metadata(&self, event: Option<&str>, timeout_ms: u64) -> Result<DocumentTold> {
    let read = async {
      loop {
        let result = self.ask("const event=arguments[0]; const result=()=>({name:window.name,url:location.href,state:document.readyState}); if(!event || document.readyState==='complete' || (event==='DOMContentLoaded' && document.readyState==='interactive')) return result(); return new Promise(resolve=>window.addEventListener(event,()=>resolve(result()),{once:true}));", vec![json!(event)]).await;
        // Appium can return this Inspector error inside HTTP 200 when history
        // navigation replaces the callback's realm. Only this read is replayed.
        if matches!(&result, Err(FerriError::Protocol { method, message })
          if method == "Runtime.awaitPromise" && message == "Missing injected script for given promiseObjectId")
        {
          continue;
        }
        return result;
      }
    };
    if timeout_ms == 0 {
      read.await
    } else {
      tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), read)
        .await
        .map_err(|_| FerriError::timeout("waiting for navigation document", timeout_ms))?
    }
  }

  /// # Errors
  ///
  /// Returns a timeout error when no `Load` page event arrives within the page's default timeout.
  pub async fn wait_for_navigation(&self) -> Result<()> {
    self
      .events
      .wait_for(|event| matches!(event, crate::events::PageEvent::Load), self.timeout_ms)
      .await?;
    Ok(())
  }

  async fn history_navigation(
    &self,
    command: &impl Command,
    lifecycle: NavLifecycle,
    timeout_ms: u64,
  ) -> Result<Option<crate::network::Response>> {
    self
      .session
      .execute_sequence(
        (*self.target).clone(),
        vec![
          Request::new(&SetTimeouts::page_load(timeout_ms))?,
          Request::new(command)?,
        ],
        timeout_ms,
      )
      .await?;
    self.navigation_completed(lifecycle, timeout_ms).await?;
    Ok(None)
  }

  /// # Errors
  ///
  /// Returns an error when the `WebDriver` `POST /session/{id}/timeouts` or
  /// `POST /session/{id}/refresh` command fails, or when reading the document state for `lifecycle`
  /// fails or exceeds `timeout_ms`.
  pub async fn reload(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<crate::network::Response>> {
    self.history_navigation(&Refresh {}, lifecycle, timeout_ms).await
  }

  /// # Errors
  ///
  /// Returns an error when the `WebDriver` `POST /session/{id}/timeouts` or `POST /session/{id}/back`
  /// command fails, or when reading the document state for `lifecycle` fails or exceeds
  /// `timeout_ms`.
  pub async fn go_back(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<crate::network::Response>> {
    self.history_navigation(&Back {}, lifecycle, timeout_ms).await
  }

  /// # Errors
  ///
  /// Returns an error when the `WebDriver` `POST /session/{id}/timeouts` or
  /// `POST /session/{id}/forward` command fails, or when reading the document state for `lifecycle`
  /// fails or exceeds `timeout_ms`.
  pub async fn go_forward(&self, lifecycle: NavLifecycle, timeout_ms: u64) -> Result<Option<crate::network::Response>> {
    self.history_navigation(&Forward {}, lifecycle, timeout_ms).await
  }

  /// # Errors
  ///
  /// Returns an error when the `WebDriver` `GET /session/{id}/cookie` command fails, and
  /// `FerriError::Protocol` when the response is not an array of cookie objects.
  pub async fn get_cookies(&self) -> Result<Vec<crate::backend::CookieData>> {
    let cookies = self.send(&GetAllCookies {}).await?;
    Ok(cookies.into_iter().map(cookie_data).collect())
  }

  /// # Errors
  ///
  /// Returns an error when the `WebDriver` `POST /session/{id}/cookie` command fails. On `XCUITest` it
  /// returns `FerriError::Unsupported` when the current document's host cannot hold a cookie for
  /// `cookie.domain`, and forwards the error from reading that host.
  pub async fn set_cookie(&self, cookie: crate::backend::CookieData) -> Result<()> {
    if super::capabilities::uses_xcuitest(&self.capabilities) {
      // Appium writes the cookie through the document, which drops one for
      // another host and reports success.
      let host: String = self.ask("return location.hostname;", vec![]).await?;
      let domain = cookie.domain.trim_start_matches('.');
      let held = host.eq_ignore_ascii_case(domain)
        || host
          .len()
          .checked_sub(domain.len() + 1)
          .and_then(|dot| host.get(dot..))
          .and_then(|tail| tail.strip_prefix('.'))
          .is_some_and(|tail| tail.eq_ignore_ascii_case(domain));
      if !held {
        return Err(FerriError::unsupported(format!(
          "Safari on iOS sets a cookie through the document it is on, and a document of {host:?} cannot hold one for {:?}",
          cookie.domain
        )));
      }
    }
    self
      .send(&AddCookie {
        cookie: &cookie_of(cookie),
      })
      .await
      .map(|_| ())
  }

  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when `domain` is given and another visible cookie shares the
  /// name, and an error when the `WebDriver` `GET /session/{id}/cookie` or
  /// `DELETE /session/{id}/cookie/{name}` command fails.
  pub async fn delete_cookie(&self, name: &str, domain: Option<&str>) -> Result<()> {
    if let Some(domain) = domain {
      let cookies = self.get_cookies().await?;
      if !cookies
        .iter()
        .any(|cookie| cookie.name == name && cookie.domain == domain)
      {
        return Ok(());
      }
      if cookies
        .iter()
        .any(|cookie| cookie.name == name && cookie.domain != domain)
      {
        return Err(FerriError::unsupported(
          "Classic WebDriver cannot delete only one domain's cookie when visible cookies share a name",
        ));
      }
    }
    self.send(&DeleteCookie { name }).await.map(|_| ())
  }

  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when `run_before_unload` is set, and otherwise forwards the
  /// error from `close` (`WebDriver` `DELETE /session/{id}/window`).
  pub async fn close_page(&self, opts: crate::options::PageCloseOptions) -> Result<()> {
    if opts.run_before_unload == Some(true) {
      return Err(FerriError::unsupported(
        "Classic WebDriver cannot request beforeunload handling when closing a window",
      ));
    }
    self.close().await
  }
}

/// What a document tells of itself and the frames in it.
#[derive(Deserialize)]
struct FrameTold {
  name: Option<String>,
  url: String,
  children: Vec<ElementReference>,
}

/// How far a document has come.
#[derive(Debug, PartialEq, Deserialize)]
struct DocumentTold {
  name: Option<String>,
  url: String,
  state: String,
}

fn cookie_data(cookie: Cookie) -> crate::backend::CookieData {
  crate::backend::CookieData {
    name: cookie.name,
    value: cookie.value,
    domain: cookie.domain.unwrap_or_default(),
    path: cookie.path.unwrap_or_else(|| "/".to_owned()),
    secure: cookie.secure,
    http_only: cookie.http_only,
    expires: Some(cookie.expiry.and_then(|expiry| expiry.as_f64()).unwrap_or(-1.0)),
    same_site: match cookie.same_site {
      Some(cookies::SameSite::Strict) => Some(crate::backend::SameSite::Strict),
      Some(cookies::SameSite::Lax) => Some(crate::backend::SameSite::Lax),
      Some(cookies::SameSite::None) => Some(crate::backend::SameSite::None),
      Some(cookies::SameSite::Unknown) | None => None,
    },
    url: None,
    partition_key: None,
  }
}

fn cookie_of(cookie: crate::backend::CookieData) -> Cookie {
  let given = |text: String| Some(text).filter(|text| !text.is_empty());
  Cookie {
    name: cookie.name,
    value: cookie.value,
    path: given(cookie.path),
    domain: given(cookie.domain),
    secure: cookie.secure,
    http_only: cookie.http_only,
    // The standard has whole seconds.
    expiry: cookie
      .expires
      .filter(|expires| *expires >= 0.0)
      .map(|expires| crate::backend::common::f64_to_u64_saturating(expires).into()),
    same_site: cookie.same_site.map(|same_site| match same_site {
      crate::backend::SameSite::Strict => cookies::SameSite::Strict,
      crate::backend::SameSite::Lax => cookies::SameSite::Lax,
      crate::backend::SameSite::None => cookies::SameSite::None,
    }),
  }
}

pub(super) fn frame_id_of(target: &super::session::Target) -> String {
  json!([target.window, target.frames]).to_string()
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::Arc;
  use tokio::io::AsyncWriteExt;

  fn missing_realm() -> Value {
    json!({"error":{"code":-32000,"message":"Missing injected script for given promiseObjectId"},"id":70})
  }

  async fn callback_page(values: Vec<Value>) -> (WebDriverPage, tokio::task::JoinHandle<usize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = reqwest::Url::parse(&format!("http://{}/session", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move {
      let mut calls = 0;
      loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let Some((request, _)) = super::super::session::tests::optional_request(&mut socket).await else {
          continue;
        };
        let value = match request.as_str() {
          "POST /session/callback/timeouts HTTP/1.1" | "DELETE /session/callback HTTP/1.1" => Value::Null,
          "POST /session/callback/execute/async HTTP/1.1" => {
            let value = values[calls.min(values.len() - 1)].clone();
            calls += 1;
            value
          },
          _ => panic!("unexpected request {request}"),
        };
        let body = json!({"value":value}).to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        if request == "DELETE /session/callback HTTP/1.1" {
          return calls;
        }
      }
    });
    let session =
      Arc::new(super::super::session::WebDriverSession::new(reqwest::Client::new(), endpoint, "callback").unwrap());
    let page = WebDriverPage::with_capabilities(
      session,
      super::super::session::Target::default(),
      1000,
      Arc::new(json!({"platformName":"iOS","automationName":"XCUITest"})),
    );
    (page, server)
  }

  #[tokio::test]
  async fn a_cookie_for_another_host_is_refused_before_it_is_sent() {
    let (page, server) = callback_page(vec![json!({"ok":true,"value":"shop.example.com"})]).await;
    let cookie = |domain: &str| crate::backend::CookieData {
      name: "session".into(),
      value: "1".into(),
      domain: domain.into(),
      path: "/".into(),
      secure: false,
      http_only: false,
      expires: None,
      same_site: None,
      url: None,
      partition_key: None,
    };
    // The server panics on a cookie request, so a refusal that came after
    // sending one would fail here.
    for domain in ["example.org", "p.example.com", "other.shop.example.com"] {
      let error = page.set_cookie(cookie(domain)).await.unwrap_err();
      assert!(error.is_unsupported(), "{domain}: {error}");
      assert!(error.to_string().contains(&format!("cannot hold one for {domain:?}")));
    }
    page.session.close().await.unwrap();
    assert_eq!(server.await.unwrap(), 3);
  }

  #[tokio::test]
  async fn navigation_metadata_retries_a_replaced_callback_realm() {
    let metadata = json!({"name":"","url":"https://example.com/restored","state":"complete"});
    let (page, server) = callback_page(vec![missing_realm(), json!({"ok":true,"value":metadata.clone()})]).await;
    let reached = page.navigation_metadata(Some("load"), 1000).await.unwrap();
    assert_eq!(reached, serde_json::from_value(metadata).unwrap());
    page.session.close().await.unwrap();
    assert_eq!(server.await.unwrap(), 2);
  }

  #[tokio::test]
  async fn user_evaluation_does_not_replay_after_a_replaced_callback_realm() {
    let (page, server) = callback_page(vec![missing_realm()]).await;
    let error = page.execute_script("window.counter++;", vec![]).await.unwrap_err();
    assert!(
      matches!(error, FerriError::Protocol { message, .. } if message == "Missing injected script for given promiseObjectId")
    );
    page.session.close().await.unwrap();
    assert_eq!(server.await.unwrap(), 1);
  }

  #[tokio::test]
  async fn navigation_metadata_preserves_other_script_errors() {
    let (page, server) = callback_page(vec![json!({"ok":false,"error":"Error: metadata failed"})]).await;
    assert!(
      matches!(page.navigation_metadata(Some("load"), 1000).await, Err(FerriError::Evaluation(message)) if &*message == "Error: metadata failed")
    );
    page.session.close().await.unwrap();
    assert_eq!(server.await.unwrap(), 1);
  }

  #[tokio::test]
  async fn navigation_metadata_retries_share_one_deadline() {
    let (page, server) = callback_page(vec![missing_realm()]).await;
    assert!(matches!(
      page.navigation_metadata(Some("load"), 25).await,
      Err(FerriError::Timeout { timeout_ms: 25, .. })
    ));
    page.session.close().await.unwrap();
    server.await.unwrap();
  }
}
