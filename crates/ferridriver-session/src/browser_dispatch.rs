//! [`BrowserDispatcher`]: runs scripts against a live [`ferridriver::Browser`].
//!
//! This is the [`crate::Dispatcher`] a bound browser runs. Its main verb is
//! [`crate::protocol::RUN_VERB`]: everything a client wants to do — snapshot,
//! click, read state, mock a route, drive a whole flow — is a script, so the
//! protocol carries a script rather than a table of verbs that would forever
//! lag the scripting API behind it. The remaining verbs (`input`,
//! `page.select`, `screencast`, `recorder.*`) watch and drive the browser
//! from elsewhere, which is streaming and per-event work no script expresses
//! well.
//!
//! Running the script is delegated to a [`ScriptHost`] supplied by a higher
//! crate, because the scripting engine lives above this crate in the
//! dependency graph.

use std::sync::Arc;

use async_trait::async_trait;
use ferridriver::response::Secrets;
use ferridriver::state::{BrowserState, SessionKey};
use ferridriver::{Browser, Page};
use tokio::sync::RwLock;

use crate::dispatch::{Dispatcher, EventSink, ScriptHost};
use crate::drive::{Recordings, Selections};
use crate::pacer::Screencasts;
use crate::protocol::{
  ANNOTATE_CLEAR_VERB, ANNOTATE_INSPECT_VERB, ANNOTATE_PIN_DELETE_VERB, ANNOTATE_PIN_UPDATE_VERB, ANNOTATE_PIN_VERB,
  ANNOTATE_SUBMIT_VERB, ANNOTATE_VERIFY_VERB, CHROME_VERB, Command, EMULATION_SET_VERB, EVIDENCE_SUBSCRIBE_VERB,
  INPUT_VERB, PAGE_SELECT_VERB, PICKER_HIT_TEST_VERB, PICKER_SELECT_VERB, RECORDER_ASSERT_VERB, RECORDER_MODE_VERB,
  RECORDER_NAVIGATE_VERB, RECORDER_SECRET_VERB, RECORDER_START_VERB, RECORDER_STOP_VERB, RUN_VERB, Response,
  SCREENCAST_ACK_VERB, SCREENCAST_RESIZE_VERB, SCREENCAST_VERB, ScriptRequest,
};

/// Runs session commands against a live browser.
pub struct BrowserDispatcher {
  browser: Browser,
  browser_name: String,
  script_host: Option<Arc<dyn ScriptHost>>,
  recordings: Recordings,
  selections: Selections,
  screencasts: Screencasts,
  secrets: Secrets,
}

impl BrowserDispatcher {
  /// Build a dispatcher retaining the bound browser's product identity.
  #[must_use]
  pub fn new(browser: &Browser) -> Self {
    Self {
      browser: browser.clone(),
      browser_name: browser_name_for(browser).to_owned(),
      script_host: None,
      recordings: Recordings::default(),
      selections: Selections::default(),
      screencasts: Screencasts::default(),
      secrets: Secrets::default(),
    }
  }

  /// Register the script host. Without it the session has no usable surface,
  /// so every bind path installs one; a dispatcher without a host answers
  /// every command with a "scripting is not available" error rather than
  /// pretending to work.
  #[must_use]
  pub fn with_script_host(mut self, host: Arc<dyn ScriptHost>) -> Self {
    self.script_host = Some(host);
    self
  }

  /// Install the host's secret redactor used to scrub outbound evidence
  /// events before they cross the wire.
  #[must_use]
  pub fn with_secrets(mut self, secrets: Secrets) -> Self {
    self.secrets = secrets;
    self
  }

  /// The secret redactor attached to this dispatcher.
  #[must_use]
  pub fn secrets(&self) -> &Secrets {
    &self.secrets
  }

  /// The browser-engine name for the registry descriptor.
  #[must_use]
  pub fn browser_name(&self) -> &str {
    &self.browser_name
  }

  /// The shared browser state this dispatcher drives.
  #[must_use]
  pub fn state(&self) -> &Arc<RwLock<BrowserState>> {
    self.browser.state()
  }

  fn context_of(command: &Command) -> &str {
    command.context.as_deref().unwrap_or("default")
  }

  async fn dispatch_drive(
    &self,
    id: u64,
    context: &str,
    verb: &str,
    args: serde_json::Value,
    events: &EventSink,
  ) -> Option<Response> {
    let json = |value: std::result::Result<serde_json::Value, String>| match value {
      Ok(value) => Response::ok_json(id, &value),
      Err(error) => Response::err(id, error),
    };
    let unit = |res: std::result::Result<(), String>| match res {
      Ok(()) => Response::ok(id, ""),
      Err(error) => Response::err(id, error),
    };
    let response = match verb {
      INPUT_VERB => unit(crate::drive::input(&self.browser, context, args).await),
      PAGE_SELECT_VERB => {
        let result = crate::drive::select(&self.browser, context, args, &self.selections).await;
        json(result.and_then(|pages| to_json(&pages)))
      },
      SCREENCAST_VERB => unit(
        crate::drive::screencast(
          &self.browser,
          context,
          args,
          events,
          &self.selections,
          &self.screencasts,
        )
        .await,
      ),
      SCREENCAST_ACK_VERB => unit(crate::drive::screencast_ack(
        &self.browser,
        context,
        args,
        &self.screencasts,
      )),
      SCREENCAST_RESIZE_VERB => unit(crate::drive::screencast_resize(
        &self.browser,
        context,
        args,
        &self.screencasts,
      )),
      EMULATION_SET_VERB => {
        let result = Box::pin(crate::emulation::set(&self.browser, context, args)).await;
        json(result.and_then(|r| to_json(&r)))
      },
      PICKER_HIT_TEST_VERB => {
        let result = crate::picker::hit_test(&self.browser, context, args).await;
        json(result.and_then(|p| to_json(&p)))
      },
      PICKER_SELECT_VERB => {
        let result = crate::picker::select(&self.browser, context, args).await;
        json(result.and_then(|r| to_json(&r)))
      },
      CHROME_VERB => {
        let result = crate::picker::chrome(&self.browser, context, args, &self.selections).await;
        json(result.and_then(|r| to_json(&r)))
      },
      EVIDENCE_SUBSCRIBE_VERB => {
        unit(crate::evidence::subscribe(&self.browser, context, args, events, &self.secrets).await)
      },
      RECORDER_START_VERB => {
        let result = self.recordings.start(&self.browser, context, args, events).await;
        json(result.and_then(|r| to_json(&r)))
      },
      RECORDER_STOP_VERB => {
        let result = self.recordings.stop(&self.browser, context).await;
        json(result.and_then(|r| to_json(&r)))
      },
      RECORDER_MODE_VERB => {
        let result = self.recordings.mode(&self.browser, context, args).await;
        json(result.map(|mode| serde_json::json!({ "mode": mode.as_str() })))
      },
      RECORDER_ASSERT_VERB => {
        let result = self.recordings.assert(&self.browser, context, args).await;
        json(result.and_then(|a| to_json(&a)))
      },
      RECORDER_SECRET_VERB => json(self.recordings.secret(&self.browser, context, args).await),
      RECORDER_NAVIGATE_VERB => {
        let result = self.recordings.navigate(&self.browser, context, args).await;
        json(result.and_then(|a| to_json(&a)))
      },
      _ => return self.dispatch_annotate(id, context, verb, args).await,
    };
    Some(response)
  }

  async fn dispatch_annotate(&self, id: u64, context: &str, verb: &str, args: serde_json::Value) -> Option<Response> {
    let json = |value: std::result::Result<serde_json::Value, String>| match value {
      Ok(value) => Response::ok_json(id, &value),
      Err(error) => Response::err(id, error),
    };
    let response = match verb {
      ANNOTATE_INSPECT_VERB => {
        let result = crate::annotate::inspect(&self.browser, context, args).await;
        json(result.and_then(|r| to_json(&r)))
      },
      ANNOTATE_PIN_VERB => {
        let result = Box::pin(crate::annotate::pin(&self.browser, context, args)).await;
        json(result.and_then(|r| to_json(&r)))
      },
      ANNOTATE_PIN_UPDATE_VERB => {
        let result = crate::annotate::pin_update(&self.browser, context, args).await;
        json(result.and_then(|r| to_json(&r)))
      },
      ANNOTATE_PIN_DELETE_VERB => {
        let result = crate::annotate::pin_delete(&self.browser, context, args).await;
        json(result.and_then(|r| to_json(&r)))
      },
      ANNOTATE_CLEAR_VERB => {
        let result = crate::annotate::clear(&self.browser, context, args).await;
        json(result.and_then(|r| to_json(&r)))
      },
      ANNOTATE_SUBMIT_VERB => {
        let result = Box::pin(crate::annotate::submit(&self.browser, context, args)).await;
        json(result.and_then(|r| to_json(&r)))
      },
      ANNOTATE_VERIFY_VERB => {
        let result = Box::pin(crate::annotate::verify(&self.browser, context, args)).await;
        json(result.and_then(|r| to_json(&r)))
      },
      _ => return None,
    };
    Some(response)
  }
}

#[async_trait]
impl Dispatcher for BrowserDispatcher {
  async fn dispatch(&self, command: Command, events: EventSink) -> Response {
    let id = command.id;
    let context = Self::context_of(&command).to_owned();
    if command.verb != RUN_VERB {
      if let Some(response) = self
        .dispatch_drive(id, &context, command.verb.as_str(), command.args, &events)
        .await
      {
        return response;
      }
      return Response::err(
        id,
        format!(
          "unknown command verb '{}': a bound browser accepts {}",
          command.verb,
          self.verbs().join(", ")
        ),
      );
    }
    let Some(host) = &self.script_host else {
      return Response::err(command.id, "scripting is not available on this session server");
    };
    let request: ScriptRequest = match serde_json::from_value(command.args.clone()) {
      Ok(r) => r,
      Err(e) => return Response::err(command.id, format!("malformed run request: {e}")),
    };
    match host.run(Self::context_of(&command), request, events).await {
      Ok(value) => Response::ok_json(command.id, &value),
      Err(msg) => Response::err(command.id, msg),
    }
  }

  async fn close(&self) -> std::result::Result<(), String> {
    let release = Box::pin(async { self.browser.close().await.map_err(|error| error.to_string()) });
    match &self.script_host {
      Some(host) => host.close(release).await,
      None => release.await,
    }
  }

  fn verbs(&self) -> Vec<&'static str> {
    vec![
      RUN_VERB,
      INPUT_VERB,
      PAGE_SELECT_VERB,
      SCREENCAST_VERB,
      SCREENCAST_ACK_VERB,
      SCREENCAST_RESIZE_VERB,
      EMULATION_SET_VERB,
      PICKER_HIT_TEST_VERB,
      PICKER_SELECT_VERB,
      CHROME_VERB,
      EVIDENCE_SUBSCRIBE_VERB,
      RECORDER_START_VERB,
      RECORDER_STOP_VERB,
      RECORDER_MODE_VERB,
      RECORDER_ASSERT_VERB,
      RECORDER_SECRET_VERB,
      RECORDER_NAVIGATE_VERB,
      ANNOTATE_INSPECT_VERB,
      ANNOTATE_PIN_VERB,
      ANNOTATE_PIN_UPDATE_VERB,
      ANNOTATE_PIN_DELETE_VERB,
      ANNOTATE_CLEAR_VERB,
      ANNOTATE_SUBMIT_VERB,
      ANNOTATE_VERIFY_VERB,
    ]
  }
}

fn to_json<T: serde::Serialize>(value: &T) -> std::result::Result<serde_json::Value, String> {
  serde_json::to_value(value).map_err(|e| e.to_string())
}

/// Normalize the reported browser product for the registry descriptor.
#[must_use]
pub fn browser_name_for(browser: &Browser) -> &str {
  let version = browser.version();
  let product = version.split('/').next().unwrap_or(version);
  if ["Chrome", "HeadlessChrome", "Chromium"]
    .iter()
    .any(|name| product.eq_ignore_ascii_case(name))
  {
    "chromium"
  } else if product.eq_ignore_ascii_case("firefox") {
    "firefox"
  } else if product.eq_ignore_ascii_case("safari") {
    "safari"
  } else if product.eq_ignore_ascii_case("ladybird") {
    "ladybird"
  } else if product.eq_ignore_ascii_case("lightpanda") {
    "lightpanda"
  } else if ["webkit", "webkit-playwright"]
    .iter()
    .any(|name| product.eq_ignore_ascii_case(name))
  {
    "webkit"
  } else {
    product
  }
}

/// Build a dispatcher straight from a [`Browser`] handle, reading its backend
/// identity and sharing its state. The most common construction path for a host
/// that already holds a `Browser`.
#[must_use]
pub fn dispatcher_for(browser: &Browser) -> BrowserDispatcher {
  BrowserDispatcher::new(browser)
}

/// Resolve a context name to its selected `Page` on `state`, opening one on
/// first use. Shared by every script host so "the session's page" means the same
/// thing regardless of which crate asks.
///
/// # Errors
///
/// Returns whatever launching the instance or opening the page failed with.
pub async fn page_for(browser: &Browser, context: &str) -> ferridriver::Result<Arc<Page>> {
  let state = browser.state();
  let key = context_key_for(browser, context)?;
  let context = key.to_composite();
  let ctx_ref = ferridriver::context::ContextRef::new_async(Arc::clone(state), context.clone())
    .await
    .with_browser(browser.clone());
  {
    let guard = state.read().await;
    if let Ok(any_page) = guard.active_page(&context) {
      let any_page = any_page.clone();
      return Ok(Page::with_context(any_page, ctx_ref));
    }
  }
  Box::pin(ctx_ref.new_page()).await
}

/// How long a target id the context does not know yet is waited for. A
/// popup is configured before its context announces it, while a client
/// watching the browser itself learns its id the moment it is created.
const ADOPTION_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// The page of `context` whose target id (its main frame id) is
/// `target_id`, waiting `ADOPTION_GRACE` for one the context is still
/// adopting.
///
/// # Errors
///
/// Rejects a context of another bound browser instance, and answers an
/// invalid argument when no open page of the context has that id.
pub async fn page_with_target_id(browser: &Browser, context: &str, target_id: &str) -> ferridriver::Result<Arc<Page>> {
  let key = context_key_for(browser, context)?;
  let ctx_ref = ferridriver::context::ContextRef::new_async(Arc::clone(browser.state()), key.to_composite())
    .await
    .with_browser(browser.clone());
  let named = |page: &Arc<Page>| !page.is_closed() && &**page.main_frame().id() == target_id;
  // Listening before looking, so a page announced in between is not missed.
  let (announced, mut opened) = tokio::sync::mpsc::unbounded_channel();
  let listener = ctx_ref.on(
    "page",
    Arc::new(move |event| {
      if let ferridriver::events::ContextEvent::Page(page) = event {
        let _ = announced.send(page);
      }
    }),
  );
  let found = async {
    if let Some(page) = ctx_ref.pages().into_iter().find(|page| named(page)) {
      return Some(page);
    }
    while let Some(page) = opened.recv().await {
      if named(&page) {
        return Some(page);
      }
    }
    None
  };
  let page = tokio::time::timeout(ADOPTION_GRACE, found).await.ok().flatten();
  ctx_ref.off(listener);
  page.ok_or_else(|| {
    ferridriver::FerriError::invalid_argument(
      "page",
      format!("no open page of context '{context}' has target id '{target_id}'"),
    )
  })
}

/// # Errors
/// Rejects a qualified context that belongs to a different bound browser instance.
pub fn context_key_for(browser: &Browser, context: &str) -> ferridriver::Result<SessionKey> {
  let mut key = SessionKey::parse(&browser.default_context().composite());
  if context.contains(':') {
    let requested = SessionKey::parse(context);
    if requested.instance != key.instance {
      return Err(ferridriver::FerriError::invalid_argument(
        "context",
        "context belongs to another browser instance",
      ));
    }
    return Ok(requested);
  }
  key.context = Arc::from(context);
  Ok(key)
}

/// Parse a session key into its `instance:context` halves. Re-exported so the
/// CLI and hosts share ferridriver core's parsing.
///
/// Vocabulary-free: a bare name is a CONTEXT. The session CLI addresses
/// browsers it bound itself and has no config document declaring instance
/// names — a host that does have one resolves keys through
/// `BrowserState::session_key` instead.
#[must_use]
pub fn parse_session_key(s: &str) -> SessionKey {
  SessionKey::parse(s)
}
