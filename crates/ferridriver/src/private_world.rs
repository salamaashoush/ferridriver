//! A script world of ferridriver's own in every frame of a page.
//!
//! Code in it shares the DOM with the page and nothing else: the page sees neither its globals nor
//! its changes to built-in objects, and cannot imitate what it reports. That is what a feature
//! needs that shows something on a page or examines it while a person uses it. Every backend has
//! one; classic `WebDriver` offers no isolation, so there it is the page's own world.
//!
//! Nothing is sent to a page until [`PrivateWorld::of`] is called on it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use rustc_hash::FxHashMap;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::backend::AnyPage;
use crate::element_handle::ElementHandle;
use crate::error::Result;
use crate::frame::Frame;
use crate::page::Page;

/// Global function of the world that sends a string to whoever [`PrivateWorld::listen`]s: the name
/// of the channel, a colon, and the text.
pub const TELL: &str = "__fdTell";

/// Deepest nesting of iframes followed to a point.
const MAX_FRAMES: usize = 8;

/// A message code in the world sent with [`TELL`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateMessage {
  /// Id of the frame that sent it.
  pub frame: String,
  pub text: String,
}

/// An element the world keeps hold of. Plain data: it neither keeps the page alive nor the element,
/// and stops resolving once the element or its document is gone.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PrivateNode {
  frame: Option<String>,
  key: u64,
}

impl PrivateNode {
  /// Id of the frame the element is in, `None` for the page's main frame.
  #[must_use]
  pub fn frame(&self) -> Option<&str> {
    self.frame.as_deref()
  }

  fn expression(&self) -> String {
    format!("globalThis.__fdHeld?.get({})?.deref()", self.key)
  }
}

/// Where the document of a frame is in the page.
#[derive(Default)]
pub struct FramePlace {
  /// The iframe elements from the page's document down to the frame. Empty for the main frame.
  pub owners: Vec<ElementHandle>,
  /// Top-left corner of the frame's viewport in the page's.
  pub origin: (f64, f64),
}

/// The execution context the world has in a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorldContext {
  pub session: Option<String>,
  pub id: i64,
}

/// What a page keeps of its private world, whatever the backend.
#[derive(Default)]
pub(crate) struct WorldState {
  /// Random: worlds are shared by name between all clients of a browser.
  pub name: String,
  pub contexts: RwLock<FxHashMap<String, WorldContext>>,
  pub scripts: Mutex<Vec<InstalledScript>>,
  listeners: Mutex<FxHashMap<&'static str, mpsc::UnboundedSender<PrivateMessage>>>,
}

pub(crate) struct InstalledScript {
  pub id: u64,
  pub source: String,
  /// What the browser calls it, per session it is registered in.
  pub registrations: Vec<(Option<String>, String)>,
}

impl WorldState {
  pub(crate) fn tell(&self, frame: &str, said: &str) {
    let Some((channel, text)) = said.split_once(':') else {
      return;
    };
    let listeners = self.listeners.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(listener) = listeners.get(channel) {
      let _ = listener.send(PrivateMessage {
        frame: frame.to_owned(),
        text: text.to_owned(),
      });
    }
  }

  pub(crate) fn context(&self, frame: &str) -> Option<WorldContext> {
    let contexts = self.contexts.read().unwrap_or_else(PoisonError::into_inner);
    contexts.get(frame).cloned()
  }

  pub(crate) fn enter(&self, frame: &str, context: WorldContext) {
    let mut contexts = self.contexts.write().unwrap_or_else(PoisonError::into_inner);
    contexts.insert(frame.to_owned(), context);
  }

  pub(crate) fn leave(&self, gone: impl Fn(&str, &WorldContext) -> bool) {
    let mut contexts = self.contexts.write().unwrap_or_else(PoisonError::into_inner);
    contexts.retain(|frame, context| !gone(frame, context));
  }

  pub(crate) fn frame_of(&self, session: Option<&str>, id: i64) -> Option<String> {
    let contexts = self.contexts.read().unwrap_or_else(PoisonError::into_inner);
    let mut known = contexts.iter();
    known
      .find(|(_, context)| context.id == id && context.session.as_deref() == session)
      .map(|(frame, _)| frame.clone())
  }

  /// Everything a new document has to run, for backends that start it themselves.
  pub(crate) fn sources(&self) -> Vec<String> {
    let scripts = self.scripts.lock().unwrap_or_else(PoisonError::into_inner);
    scripts.iter().map(|script| script.source.clone()).collect()
  }
}

#[derive(Default)]
struct Slot(tokio::sync::OnceCell<Arc<WorldState>>);

/// The private world of one page. Cheap to make again with [`Self::of`]: the page keeps the world.
#[derive(Clone)]
pub struct PrivateWorld {
  page: Arc<Page>,
  state: Arc<WorldState>,
}

impl std::fmt::Debug for PrivateWorld {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("PrivateWorld").finish_non_exhaustive()
  }
}

impl PrivateWorld {
  /// The page's private world, made on first use.
  ///
  /// # Errors
  ///
  /// Returns the protocol error of a browser that cannot make one, or that the page closed.
  pub async fn of(page: &Arc<Page>) -> Result<Self> {
    let slot = page.extensions().get_or_insert_with(Slot::default);
    let state = slot
      .0
      .get_or_try_init(|| async {
        let state = Arc::new(WorldState {
          name: format!("fd-{}", crate::browser_server::random_secret()),
          ..WorldState::default()
        });
        match page.inner() {
          AnyPage::Cdp(cdp) => cdp.open_world(&state).await?,
          #[cfg(feature = "firefox")]
          AnyPage::Juggler(page) => page.open_world(&state).await?,
          #[cfg(feature = "webdriver")]
          AnyPage::Bidi(bidi) => bidi.open_world(&state).await?,
          #[cfg(feature = "webkit")]
          AnyPage::WebKit(webkit) => webkit.open_world(&state).await?,
          #[cfg(feature = "webdriver")]
          AnyPage::WebDriver(classic) => classic.open_world(&state),
        }
        Ok::<_, crate::error::FerriError>(state)
      })
      .await?;
    Ok(Self {
      page: Arc::clone(page),
      state: Arc::clone(state),
    })
  }

  /// Receive what code in the world sends on `channel`, in place of whoever did before.
  #[must_use]
  pub fn listen(&self, channel: &'static str) -> mpsc::UnboundedReceiver<PrivateMessage> {
    let (sender, receiver) = mpsc::unbounded_channel();
    let mut listeners = self.state.listeners.lock().unwrap_or_else(PoisonError::into_inner);
    listeners.insert(channel, sender);
    drop(listeners);
    receiver
  }

  /// Run `source` in the frames the page has, and in every document that loads later before the
  /// document's own scripts where the browser allows it. Returns what to [`Self::uninstall`].
  ///
  /// # Errors
  ///
  /// Returns the protocol error if the script cannot be registered.
  pub async fn install(&self, source: &str) -> Result<u64> {
    let id = next_key();
    // A document that loads meanwhile gets the script both ways.
    let source =
      format!("if (!(globalThis.__fdRan ??= new Set()).has({id})) {{ globalThis.__fdRan.add({id});\n{source}\n}}");
    let registrations = match self.page.inner() {
      AnyPage::Cdp(cdp) => cdp.register_in_world(&self.state, &source).await?,
      #[cfg(feature = "firefox")]
      AnyPage::Juggler(page) => page.register_in_world(&self.state, &source).await?,
      #[cfg(feature = "webdriver")]
      AnyPage::Bidi(bidi) => bidi.register_in_world(&self.state, &source).await?,
      _ => Vec::new(),
    };
    {
      let mut scripts = self.state.scripts.lock().unwrap_or_else(PoisonError::into_inner);
      scripts.push(InstalledScript {
        id,
        source: source.clone(),
        registrations,
      });
    }
    self.evaluate_everywhere(&source, None).await;
    Ok(id)
  }

  /// Stop running a script in new documents. What it did to the present ones stays.
  pub async fn uninstall(&self, id: u64) {
    let script = {
      let mut scripts = self.state.scripts.lock().unwrap_or_else(PoisonError::into_inner);
      let index = scripts.iter().position(|script| script.id == id);
      index.map(|index| scripts.remove(index))
    };
    let Some(script) = script else { return };
    match self.page.inner() {
      AnyPage::Cdp(cdp) => cdp.unregister_in_world(script.registrations).await,
      #[cfg(feature = "firefox")]
      AnyPage::Juggler(page) => page.unregister_in_world(script.registrations).await,
      #[cfg(feature = "webdriver")]
      AnyPage::Bidi(bidi) => bidi.unregister_in_world(script.registrations).await,
      _ => {},
    }
  }

  /// Evaluate in the world of a frame, the main one for `None`.
  ///
  /// # Errors
  ///
  /// Returns an evaluation error if the expression throws, and the protocol error if the frame or
  /// the page is gone.
  pub async fn evaluate(&self, frame: Option<&str>, expression: &str) -> Result<Option<Value>> {
    match self.page.inner() {
      AnyPage::Cdp(page) => page.evaluate_in_world(&self.state, frame, expression).await,
      #[cfg(feature = "firefox")]
      AnyPage::Juggler(page) => page.evaluate_in_world(&self.state, frame, expression).await,
      #[cfg(feature = "webdriver")]
      AnyPage::Bidi(page) => page.evaluate_in_world(&self.state, frame, expression).await,
      #[cfg(feature = "webkit")]
      AnyPage::WebKit(page) => page.evaluate_in_world(&self.state, frame, expression).await,
      #[cfg(feature = "webdriver")]
      AnyPage::WebDriver(page) => page.evaluate_in_world(frame, expression).await,
    }
  }

  /// Evaluate in every frame but `except`. A frame that went away is no error.
  pub async fn evaluate_everywhere(&self, expression: &str, except: Option<&str>) {
    let main = self.page.main_frame().id().to_string();
    let frames = self.page.frames();
    let runs = frames.iter().map(Frame::id).filter(|id| Some(&***id) != except);
    futures::future::join_all(runs.map(|id| {
      let frame = (**id != *main).then_some(&**id);
      async move {
        if let Err(error) = self.evaluate(frame, expression).await {
          tracing::debug!(%error, frame, "a frame did not run a private script");
        }
      }
    }))
    .await;
  }

  /// Keep hold of the element `expression` yields in the world of a frame. `None` if it yields
  /// none. The frame may be the main one, by its id or as `None`.
  ///
  /// # Errors
  ///
  /// See [`Self::evaluate`].
  pub async fn hold(&self, frame: Option<&str>, expression: &str) -> Result<Option<PrivateNode>> {
    let frame = frame.filter(|id| **id != **self.page.main_frame().id());
    let key = next_key();
    let held = self
      .evaluate(
        frame,
        &format!(
          "(() => {{ const el = {expression}; if (!el) return false;
            (globalThis.__fdHeld ??= new Map()).set({key}, new WeakRef(el)); return true; }})()"
        ),
      )
      .await?;
    Ok((held == Some(Value::Bool(true))).then(|| PrivateNode {
      frame: frame.map(str::to_owned),
      key,
    }))
  }

  /// Call a function with the element as `this`. `None` if the element is gone.
  ///
  /// # Errors
  ///
  /// See [`Self::evaluate`].
  pub async fn call(&self, node: &PrivateNode, function: &str, args: &[Value]) -> Result<Option<Value>> {
    let expression = format!(
      "(() => {{ const el = {}; return el ? JSON.stringify(({function}).apply(el, {}) ?? null) : null; }})()",
      node.expression(),
      Value::Array(args.to_vec()),
    );
    match self.evaluate(node.frame(), &expression).await? {
      Some(Value::String(text)) => Ok(Some(serde_json::from_str(&text)?)),
      _ => Ok(None),
    }
  }

  /// The element as the page's own scripts see it.
  ///
  /// # Errors
  ///
  /// Returns the protocol error if the element is gone.
  pub async fn element(&self, node: &PrivateNode) -> Result<ElementHandle> {
    let expression = node.expression();
    let element = match self.page.inner() {
      AnyPage::Cdp(page) => page.element_of_world(&self.state, node.frame(), &expression).await?,
      #[cfg(feature = "firefox")]
      AnyPage::Juggler(page) => page.element_of_world(&self.state, node.frame(), &expression).await?,
      #[cfg(feature = "webdriver")]
      AnyPage::Bidi(page) => page.element_of_world(&self.state, node.frame(), &expression).await?,
      #[cfg(feature = "webkit")]
      AnyPage::WebKit(page) => page.element_of_world(&self.state, node.frame(), &expression).await?,
      #[cfg(feature = "webdriver")]
      AnyPage::WebDriver(page) => page.element_of_world(node.frame(), &expression).await?,
    };
    ElementHandle::from_any_element(Arc::clone(&self.page), element).await
  }

  /// The element at a point of the page's viewport, through iframes and shadow roots; through
  /// closed ones only in Chromium. Elements inside one marked `data-fd-internal` are looked past.
  ///
  /// # Errors
  ///
  /// See [`Self::evaluate`].
  pub async fn node_at(&self, x: f64, y: f64) -> Result<Option<PrivateNode>> {
    let mut frame: Option<String> = None;
    let (mut x, mut y) = (x, y);
    for _ in 0..MAX_FRAMES {
      let hit = format!("({TOPMOST_JS})({x}, {y})");
      let Some(node) = self.hold(frame.as_deref(), &hit).await? else {
        return Ok(None);
      };
      let shape = self.call(&node, HIT_SHAPE_JS, &[]).await?;
      match shape.and_then(|shape| serde_json::from_value::<HitShape>(shape).ok()) {
        Some(HitShape::Frame { left, top }) => {
          let Some(inner) = self.element(&node).await?.content_frame().await? else {
            return Ok(Some(node));
          };
          (x, y) = (x - left, y - top);
          frame = Some(inner.id().to_string());
        },
        Some(HitShape::Custom) => return self.pierce(node, (x, y)).await.map(Some),
        _ => return Ok(Some(node)),
      }
    }
    Ok(None)
  }

  /// What is at a point of the frame's viewport inside a closed shadow root of `node`, or `node`
  /// itself: only Chromium tells.
  ///
  /// # Errors
  ///
  /// See [`Self::evaluate`].
  pub async fn pierce(&self, node: PrivateNode, point: (f64, f64)) -> Result<PrivateNode> {
    if let AnyPage::Cdp(page) = self.page.inner() {
      let key = next_key();
      if page
        .hold_in_closed_shadow(&self.state, &node.expression(), node.frame(), point, key)
        .await?
      {
        return Ok(PrivateNode { frame: node.frame, key });
      }
    }
    Ok(node)
  }

  /// The element's `backendNodeId`, for what only Chromium's protocol tells about it. `None` in
  /// other browsers.
  ///
  /// # Errors
  ///
  /// Returns the protocol error if the element is gone.
  pub async fn backend_node_id(&self, node: &PrivateNode) -> Result<Option<i64>> {
    match self.page.inner() {
      AnyPage::Cdp(page) => {
        let id = page
          .node_id_in_world(&self.state, node.frame(), &node.expression())
          .await?;
        Ok(Some(id))
      },
      _ => Ok(None),
    }
  }

  /// Where a frame is in the page now. `None` if it is gone.
  pub async fn place_of(&self, frame: &str) -> Option<FramePlace> {
    let mut place = FramePlace::default();
    let mut current: Frame = self.page.frame_for_id(frame);
    while let Some(parent) = current.parent_frame() {
      let owner = current.frame_element().await.ok()?;
      let start = owner.any_element().call_js_fn_value(VIEWPORT_START_JS).await.ok()??;
      let (left, top): (f64, f64) = serde_json::from_value(start).ok()?;
      place.origin.0 += left;
      place.origin.1 += top;
      place.owners.insert(0, owner);
      current = parent;
    }
    Some(place)
  }
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum HitShape {
  Plain,
  Custom,
  Frame { left: f64, top: f64 },
}

const TOPMOST_JS: &str = r"(x, y) => {
  const visible = root => root.elementsFromPoint(x, y).find(e => !e.closest('[data-fd-internal]'));
  let el = visible(document);
  while (el && el.shadowRoot) {
    const inner = visible(el.shadowRoot);
    if (!inner || inner === el || !el.shadowRoot.contains(inner)) break;
    el = inner;
  }
  return el;
}";

const VIEWPORT_START_JS: &str = r"function() {
  const box = this.getBoundingClientRect(), style = getComputedStyle(this);
  return [box.left + this.clientLeft + (parseFloat(style.paddingLeft) || 0),
    box.top + this.clientTop + (parseFloat(style.paddingTop) || 0)];
}";

/// An element that can have a shadow root but shows none may have a closed one.
const HIT_SHAPE_JS: &str = r"function() {
  const name = this.localName;
  if (name === 'iframe' || name === 'frame') {
    const box = this.getBoundingClientRect(), style = getComputedStyle(this);
    return { kind: 'frame', left: box.left + this.clientLeft + (parseFloat(style.paddingLeft) || 0),
      top: box.top + this.clientTop + (parseFloat(style.paddingTop) || 0) };
  }
  const hosts = ['article', 'aside', 'blockquote', 'body', 'div', 'footer', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6',
    'header', 'main', 'nav', 'p', 'section', 'span'];
  return { kind: !this.shadowRoot && (name.includes('-') || hosts.includes(name)) ? 'custom' : 'plain' };
}";

fn next_key() -> u64 {
  static NEXT: AtomicU64 = AtomicU64::new(1);
  NEXT.fetch_add(1, Ordering::Relaxed)
}
