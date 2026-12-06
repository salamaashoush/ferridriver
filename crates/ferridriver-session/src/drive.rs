//! Watching and driving a bound browser from somewhere else: screencast
//! frames and the page list out, input events and page selection in, and a
//! recorder whose actions stream back.
//!
//! These are verbs of their own rather than scripts because each is either a
//! stream (`screencast`, `recorder.start`) or something sent many times a
//! second (`input`), where compiling a script per event would cost more than
//! the event.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use ferridriver::backend::{ImageFormat, ScreenshotCapture, ScreenshotScale};
use ferridriver::options::MouseButton;
use ferridriver::page::{MouseDownOptions, MouseUpOptions};
use ferridriver::{Browser, Page};
use ferridriver_codegen::emitter::{CodeEmitter, TypeScriptTestEmitter};
use ferridriver_codegen::recorder::{Recorder, RecorderEvent, RecorderMode, Secrets};
use ferridriver_codegen::{OutputLanguage, Scaffold};
use rustc_hash::FxHashMap;
use tokio::sync::watch;

use crate::browser_dispatch::{context_key_for, page_for, page_with_target_id};
use crate::dispatch::EventSink;
use crate::pacer::{
  ACK_PACING_TIMEOUT, MAX_SETTLE_PNG_BYTES, RESIZE_DEBOUNCE, SCREENCAST_QUALITY_LEGACY_DEFAULT, SCREENCAST_QUALITY_LOW,
  SCREENCAST_QUALITY_NORMAL, SETTLE_DELAY, ScreencastView, Screencasts,
};
use crate::protocol::{
  EventPayload, FrameFormat, InputEvent, InputRequest, PageAssertion, PageEntry, PageSelectRequest, QualityTier,
  RecorderAssertRequest, RecorderModeRequest, RecorderNavigateRequest, RecorderSecretRequest, RecorderStartRequest,
  RecordingResult, ScreencastAckRequest, ScreencastRequest, ScreencastResizeRequest,
};

pub(crate) type Outcome<T> = std::result::Result<T, String>;

pub(crate) fn parse<T: serde::de::DeserializeOwned>(verb: &str, args: serde_json::Value) -> Outcome<T> {
  serde_json::from_value(args).map_err(|e| format!("malformed {verb} request: {e}"))
}

pub(crate) async fn page(browser: &Browser, context: &str) -> Outcome<Arc<Page>> {
  page_for(browser, context)
    .await
    .map_err(|e| format!("opening a page for context '{context}': {e}"))
}

pub(crate) fn now_millis() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .ok()
    .and_then(|d| u64::try_from(d.as_millis()).ok())
    .unwrap_or(0)
}

// ── input ──

fn button(name: Option<&str>) -> Outcome<MouseButton> {
  match name {
    None => Ok(MouseButton::Left),
    Some(name) => MouseButton::parse(name).ok_or_else(|| format!("unknown mouse button '{name}'")),
  }
}

/// Dispatch one input event through the page's own input devices, which
/// speak the backend's input protocol directly (CDP `Input.*` on Chromium):
/// to the page the request names, or else to the context's selected page.
pub(crate) async fn input(browser: &Browser, context: &str, args: serde_json::Value) -> Outcome<()> {
  let InputRequest { event, page: target } = parse("input", args)?;
  let page = match target {
    Some(target) => page_with_target_id(browser, context, &target)
      .await
      .map_err(|e| e.to_string())?,
    None => page(browser, context).await?,
  };
  let mouse = page.mouse();
  let keyboard = page.keyboard();
  let result = match event {
    InputEvent::MouseMove { x, y } => mouse.r#move(x, y).await,
    InputEvent::MouseDown {
      x,
      y,
      button: name,
      click_count,
    } => {
      let button = button(name.as_deref())?;
      // Each command reaches a fresh page handle, so the pointer is put
      // where the press happens rather than trusted to be there.
      mouse.r#move(x, y).await.map_err(|e| e.to_string())?;
      mouse
        .down()
        .options(MouseDownOptions {
          button: Some(button),
          click_count: Some(click_count),
        })
        .await
    },
    InputEvent::MouseUp {
      x,
      y,
      button: name,
      click_count,
    } => {
      let button = button(name.as_deref())?;
      mouse.r#move(x, y).await.map_err(|e| e.to_string())?;
      mouse
        .up()
        .options(MouseUpOptions {
          button: Some(button),
          click_count: Some(click_count),
        })
        .await
    },
    InputEvent::MouseWheel { x, y, delta_x, delta_y } => {
      mouse.r#move(x, y).await.map_err(|e| e.to_string())?;
      mouse.wheel(delta_x, delta_y).await
    },
    // A viewer on another layout sends characters the US keyboard has no
    // key for; they arrive as the text they type.
    InputEvent::KeyDown { key } if typed_without_a_key(&key) => keyboard.insert_text(&key).await,
    InputEvent::KeyUp { key } if typed_without_a_key(&key) => Ok(()),
    InputEvent::KeyDown { key } => keyboard.down(&key).await,
    InputEvent::KeyUp { key } => keyboard.up(&key).await,
    InputEvent::InsertText { text } => keyboard.insert_text(&text).await,
  };
  result.map_err(|e| e.to_string())
}

fn typed_without_a_key(key: &str) -> bool {
  key.chars().count() == 1 && ferridriver_types::keyboard::describe(key, false).is_none()
}

// ── pages ──

/// Who has to hear that a context's selection moved: the screencasts
/// following it. A page opening, loading or closing reaches them as a
/// context event; a selection made over another connection does not.
#[derive(Default)]
pub(crate) struct Selections {
  by_context: Mutex<FxHashMap<String, watch::Sender<u64>>>,
}

impl Selections {
  fn sender(&self, key: &str) -> watch::Sender<u64> {
    self
      .by_context
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .entry(key.to_string())
      .or_insert_with(|| watch::channel(0).0)
      .clone()
  }

  fn subscribe(&self, key: &str) -> watch::Receiver<u64> {
    self.sender(key).subscribe()
  }

  pub(crate) fn moved(&self, key: &str) {
    self.sender(key).send_modify(|generation| *generation += 1);
  }
}

/// The open pages of the context `key` names, in the order they opened,
/// and the one selected.
pub(crate) async fn open_pages(browser: &Browser, key: &str) -> Outcome<(Vec<Arc<Page>>, Option<usize>)> {
  let (pages, selected) = browser
    .state()
    .write()
    .await
    .open_pages(key)
    .map_err(|e| e.to_string())?;
  let context = ferridriver::context::ContextRef::new_async(Arc::clone(browser.state()), key.to_string())
    .await
    .with_browser(browser.clone());
  let pages = pages
    .into_iter()
    .map(|page| Page::with_context(page, context.clone()))
    .collect();
  Ok((pages, selected))
}

/// What a viewer is told about `pages`. The title is read from the
/// backend page, so the read never shows in a traced run's actions.
pub(crate) async fn entries(pages: &[Arc<Page>], selected: Option<usize>) -> Vec<PageEntry> {
  let mut entries = Vec::with_capacity(pages.len());
  for (index, page) in pages.iter().enumerate() {
    entries.push(PageEntry {
      page: page.main_frame().id().to_string(),
      url: page.url(),
      title: page.inner().title().await.ok().flatten().unwrap_or_default(),
      selected: selected == Some(index),
    });
  }
  entries
}

/// Select the page the request names and answer with the context's pages.
pub(crate) async fn select(
  browser: &Browser,
  context: &str,
  args: serde_json::Value,
  selections: &Selections,
) -> Outcome<Vec<PageEntry>> {
  let PageSelectRequest { page: target } = parse("page.select", args)?;
  let page = page_with_target_id(browser, context, &target)
    .await
    .map_err(|e| e.to_string())?;
  let key = key(browser, context)?;
  browser
    .state()
    .write()
    .await
    .select_open_page(&key, page.inner())
    .map_err(|e| e.to_string())?;
  selections.moved(&key);
  // The selected page is the one in front, as the browser's own tab strip
  // has it: a page behind another draws on a throttled clock, if at all,
  // and its screencast with it.
  page.inner().bring_to_front().await.map_err(|e| e.to_string())?;
  let (pages, selected) = open_pages(browser, &key).await?;
  Ok(entries(&pages, selected).await)
}

/// Tells a screencast that the context's page list may have changed, for
/// as long as it is held, and keeps a wrapper of every listed page alive:
/// a context event about a page is delivered only while one is.
struct PagesWatch {
  context: ferridriver::context::ContextRef,
  listeners: Vec<ferridriver::events::ListenerId>,
  changed: tokio::sync::mpsc::UnboundedReceiver<()>,
  held: Vec<Arc<Page>>,
}

impl PagesWatch {
  async fn start(browser: &Browser, key: &str) -> Self {
    use ferridriver::events::ContextEvent;
    let context = ferridriver::context::ContextRef::new_async(Arc::clone(browser.state()), key.to_string())
      .await
      .with_browser(browser.clone());
    let (tx, changed) = tokio::sync::mpsc::unbounded_channel();
    let listeners = ["page", "pageload", "pageclose", "framenavigated"]
      .into_iter()
      .map(|name| {
        let tx = tx.clone();
        context.on(
          name,
          Arc::new(move |event| {
            let relevant = match &event {
              ContextEvent::FrameNavigated { page, frame_id } => **page.main_frame().id() == **frame_id,
              _ => true,
            };
            if relevant {
              let _ = tx.send(());
            }
          }),
        )
      })
      .collect();
    let held = context.pages();
    Self {
      context,
      listeners,
      changed,
      held,
    }
  }

  /// Resolve once something changed, with every change queued so far
  /// taken, so a burst of events costs one page list.
  async fn changed(&mut self) {
    if self.changed.recv().await.is_none() {
      std::future::pending::<()>().await;
    }
    while self.changed.try_recv().is_ok() {}
  }

  fn hold(&mut self, pages: &[Arc<Page>]) {
    self.held = pages.to_vec();
  }
}

impl Drop for PagesWatch {
  fn drop(&mut self) {
    for listener in self.listeners.drain(..) {
      self.context.off(listener);
    }
    self.held.clear();
  }
}

// ── screencast ──

/// The CSS-pixel viewport, which the frame events report so a viewer can
/// map a click on a scaled image back to page coordinates.
async fn viewport(page: &Page) -> (u32, u32) {
  let emulated = page
    .viewport_size()
    .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)));
  if let Some(size) = emulated {
    return size;
  }
  let measured = page
    .inner()
    .evaluate("JSON.stringify([window.innerWidth, window.innerHeight])")
    .await
    .ok()
    .flatten()
    .and_then(|value| {
      value
        .as_str()
        .and_then(|raw| serde_json::from_str::<(u32, u32)>(raw).ok())
    });
  measured.unwrap_or((1280, 720))
}

fn frame_millis(seconds: f64) -> u64 {
  std::time::Duration::try_from_secs_f64(seconds)
    .map_or(0, |clock| u64::try_from(clock.as_millis()).unwrap_or(u64::MAX))
}

/// The frames of one page.
struct Cast {
  page: Arc<Page>,
  frames: ferridriver::page::ScreencastFrames,
  viewport: (u32, u32),
}

impl Cast {
  async fn start(page: Arc<Page>, quality: u8, max_width: Option<u32>, max_height: Option<u32>) -> Outcome<Self> {
    let (viewport_width, viewport_height) = viewport(&page).await;
    let frames = page
      .screencast_frames(
        quality,
        max_width.unwrap_or(viewport_width),
        max_height.unwrap_or(viewport_height),
      )
      .await
      .map_err(|e| format!("starting the screencast: {e}"))?;
    Ok(Self {
      page,
      frames,
      viewport: (viewport_width, viewport_height),
    })
  }

  fn current_viewport(&self) -> (u32, u32) {
    self
      .page
      .viewport_size()
      .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)))
      .unwrap_or(self.viewport)
  }

  fn send(&self, events: &EventSink, (data, timestamp): (Vec<u8>, f64), seq: u64, quality_tier: Option<QualityTier>) {
    let (viewport_width, viewport_height) = self.current_viewport();
    events.send(EventPayload::Frame {
      data: base64::engine::general_purpose::STANDARD.encode(data),
      timestamp_ms: frame_millis(timestamp),
      viewport_width,
      viewport_height,
      seq,
      format: FrameFormat::Jpeg,
      settle: false,
      quality_tier,
    });
  }
}

/// What a screencast does about the page list it just read.
struct Watched {
  pages: Vec<Arc<Page>>,
  selected: Option<Arc<Page>>,
}

/// Read the page list, tell the client when it differs from the last one
/// it was told, and name the page to cast.
async fn watch_pages(
  browser: &Browser,
  key: &str,
  events: &EventSink,
  told: &mut Option<Vec<PageEntry>>,
) -> Outcome<Watched> {
  let (pages, selected) = open_pages(browser, key).await?;
  let listed = entries(&pages, selected).await;
  if told.as_ref() != Some(&listed) {
    events.send(EventPayload::Pages { pages: listed.clone() });
    *told = Some(listed);
  }
  let selected = selected.and_then(|index| pages.get(index).cloned());
  Ok(Watched { pages, selected })
}

type SettleResult = Option<(u64, Vec<u8>, (u32, u32))>;

fn cancel_settle(
  deadline: &mut Option<(tokio::time::Instant, u64)>,
  task: &mut Option<tokio::task::JoinHandle<SettleResult>>,
) {
  *deadline = None;
  if let Some(handle) = task.take() {
    handle.abort();
  }
}

async fn next_cast_frame(cast: &mut Option<Cast>) -> Option<(Vec<u8>, f64)> {
  match cast {
    Some(c) => c.frames.next().await,
    None => std::future::pending().await,
  }
}

async fn sleep_until_opt(deadline: Option<tokio::time::Instant>) {
  match deadline {
    Some(when) => tokio::time::sleep_until(when).await,
    None => std::future::pending().await,
  }
}

async fn poll_settle_task(
  task: &mut Option<tokio::task::JoinHandle<SettleResult>>,
) -> std::result::Result<SettleResult, tokio::task::JoinError> {
  match task {
    Some(handle) => handle.await,
    None => std::future::pending().await,
  }
}

fn effective_quality(request: &ScreencastRequest, view: ScreencastView, tier: QualityTier) -> u8 {
  let normal = view.quality.or(request.quality).unwrap_or(if request.adaptive {
    SCREENCAST_QUALITY_NORMAL
  } else {
    SCREENCAST_QUALITY_LEGACY_DEFAULT
  });
  if !request.adaptive {
    return normal;
  }
  let low = request.low_quality.unwrap_or(SCREENCAST_QUALITY_LOW).min(normal);
  match tier {
    QualityTier::Normal => normal,
    QualityTier::Low => low,
  }
}

async fn start_cast_or_follow(
  browser: &Browser,
  key: &str,
  events: &EventSink,
  watch: &mut PagesWatch,
  told: &mut Option<Vec<PageEntry>>,
  mut next: Arc<Page>,
  quality: u8,
  view: ScreencastView,
) -> Outcome<Option<(Arc<Page>, Cast)>> {
  loop {
    match Cast::start(Arc::clone(&next), quality, view.max_width, view.max_height).await {
      Ok(started) => return Ok(Some((next, started))),
      Err(_) if next.is_closed() => {
        let watched = watch_pages(browser, key, events, told).await?;
        watch.hold(&watched.pages);
        let Some(selected) = watched.selected else {
          return Ok(None);
        };
        next = selected;
      },
      Err(error) => return Err(error),
    }
  }
}

/// Acknowledge frames up to `seq` on active screencast streams for `context`.
pub(crate) fn screencast_ack(
  browser: &Browser,
  context: &str,
  args: serde_json::Value,
  screencasts: &Screencasts,
) -> Outcome<()> {
  let ScreencastAckRequest { seq } = parse("screencast.ack", args)?;
  let key = key(browser, context)?;
  screencasts.ack(&key, seq);
  Ok(())
}

/// Update target dimensions, quality, or pause state (`0x0` pauses emission)
/// on active screencast streams for `context`.
pub(crate) fn screencast_resize(
  browser: &Browser,
  context: &str,
  args: serde_json::Value,
  screencasts: &Screencasts,
) -> Outcome<()> {
  let resize: ScreencastResizeRequest = parse("screencast.resize", args)?;
  let key = key(browser, context)?;
  screencasts.resize(&key, resize);
  Ok(())
}

fn spawn_settle_capture(
  active_page: &Arc<Page>,
  fallback_vp: (u32, u32),
  expected_seq: u64,
) -> tokio::task::JoinHandle<SettleResult> {
  let capture_page = Arc::clone(active_page);
  tokio::spawn(async move {
    let capture = ScreenshotCapture {
      format: ImageFormat::Png,
      document_rect: None,
      viewport_rect: None,
      quality: None,
      fits_viewport: true,
      scale: ScreenshotScale::Css,
    };
    let png = capture_page.inner().take_screenshot(capture).await.ok()?;
    let vp = capture_page
      .viewport_size()
      .and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?)))
      .unwrap_or(fallback_vp);
    Some((expected_seq, png, vp))
  })
}

struct ScreencastRunner<'a> {
  browser: &'a Browser,
  key: String,
  request: ScreencastRequest,
  events: &'a EventSink,
  pacer: Arc<crate::pacer::FramePacer>,
  watch: PagesWatch,
  told: Option<Vec<PageEntry>>,
  view: ScreencastView,
  active_page: Arc<Page>,
  cast: Option<Cast>,
  casting: bool,
  resize_deadline: Option<tokio::time::Instant>,
  settle_deadline: Option<(tokio::time::Instant, u64)>,
  settle_task: Option<tokio::task::JoinHandle<SettleResult>>,
  settle_delay: Duration,
  max_settle_bytes: usize,
  ack_pacing: Duration,
}

impl ScreencastRunner<'_> {
  async fn restart_cast(&mut self, target: Arc<Page>) -> Outcome<bool> {
    if let Some(old) = self.cast.take() {
      old.frames.stop().await;
    }
    let quality = effective_quality(&self.request, self.view, self.pacer.quality_tier());
    match start_cast_or_follow(
      self.browser,
      &self.key,
      self.events,
      &mut self.watch,
      &mut self.told,
      target,
      quality,
      self.view,
    )
    .await?
    {
      Some((next_page, started)) => {
        self.active_page = next_page;
        self.cast = Some(started);
        self.casting = true;
        Ok(true)
      },
      None => Ok(false),
    }
  }

  async fn on_frame(&mut self, frame: (Vec<u8>, f64)) -> Outcome<bool> {
    cancel_settle(&mut self.settle_deadline, &mut self.settle_task);
    if self.request.adaptive {
      self.pacer.wait_for_pacing(self.ack_pacing).await;
    }
    let produced = self.pacer.on_produced();
    let tier = self.request.adaptive.then_some(produced.tier);
    if let Some(active) = &self.cast {
      active.send(self.events, frame, produced.seq, tier);
    }
    if self.request.settle_png {
      self.settle_deadline = Some((tokio::time::Instant::now() + self.settle_delay, produced.seq));
    }
    if self.request.adaptive && produced.tier_changed && !self.view.paused {
      return self.restart_cast(Arc::clone(&self.active_page)).await;
    }
    Ok(true)
  }

  async fn on_settle_due(&mut self) -> Outcome<bool> {
    let Some((_, expected_seq)) = self.settle_deadline.take() else {
      return Ok(true);
    };
    if self.view.paused || !self.casting {
      return Ok(true);
    }
    if self.request.adaptive {
      if self.pacer.recover_if_uncongested() && !self.restart_cast(Arc::clone(&self.active_page)).await? {
        return Ok(false);
      }
      if self.pacer.is_congested() {
        return Ok(true);
      }
    }
    let fallback_vp = self.cast.as_ref().map_or((1280, 720), Cast::current_viewport);
    self.settle_task = Some(spawn_settle_capture(&self.active_page, fallback_vp, expected_seq));
    Ok(true)
  }

  fn on_settle_done(&mut self, completed: std::result::Result<SettleResult, tokio::task::JoinError>) {
    self.settle_task = None;
    if let Ok(Some((expected_seq, png, (viewport_width, viewport_height)))) = completed
      && !self.view.paused
      && self.casting
      && self.pacer.produced() == expected_seq
      && png.len() <= self.max_settle_bytes
    {
      let produced = self.pacer.on_produced();
      self.events.send(EventPayload::Frame {
        data: base64::engine::general_purpose::STANDARD.encode(png),
        timestamp_ms: now_millis(),
        viewport_width,
        viewport_height,
        seq: produced.seq,
        format: FrameFormat::Png,
        settle: true,
        quality_tier: self.request.adaptive.then_some(produced.tier),
      });
    }
  }

  async fn on_view_change(&mut self, next_view: ScreencastView) -> Outcome<bool> {
    if next_view == self.view {
      return Ok(true);
    }
    let was_paused = self.view.paused;
    self.view = next_view;
    cancel_settle(&mut self.settle_deadline, &mut self.settle_task);
    if self.view.paused {
      self.resize_deadline = None;
      if let Some(old) = self.cast.take() {
        old.frames.stop().await;
      }
      self.casting = false;
      Ok(true)
    } else if was_paused {
      self.resize_deadline = None;
      self.restart_cast(Arc::clone(&self.active_page)).await
    } else {
      self.resize_deadline = Some(tokio::time::Instant::now() + RESIZE_DEBOUNCE);
      Ok(true)
    }
  }

  async fn on_pages_changed(&mut self, ended: bool) -> Outcome<bool> {
    let watched = watch_pages(self.browser, &self.key, self.events, &mut self.told).await?;
    self.watch.hold(&watched.pages);
    let Some(next) = watched.selected else { return Ok(false) };
    if next.inner().same_backend_page(self.active_page.inner()) {
      if ended {
        self.casting = false;
        return Ok(true);
      }
      if self.casting || self.view.paused {
        return Ok(true);
      }
    }
    cancel_settle(&mut self.settle_deadline, &mut self.settle_task);
    self.resize_deadline = None;
    self.active_page = Arc::clone(&next);
    if self.view.paused {
      if let Some(old) = self.cast.take() {
        old.frames.stop().await;
      }
      self.casting = false;
      return Ok(true);
    }
    self.restart_cast(next).await
  }
}

impl<'a> ScreencastRunner<'a> {
  async fn init(
    browser: &'a Browser,
    context: &str,
    key: String,
    request: ScreencastRequest,
    events: &'a EventSink,
    pacer: Arc<crate::pacer::FramePacer>,
    view: ScreencastView,
  ) -> Outcome<Self> {
    let mut watch = PagesWatch::start(browser, &key).await;
    let mut told = None;
    let active_page = page(browser, context).await?;
    let cast = if view.paused {
      None
    } else {
      let quality = effective_quality(&request, view, pacer.quality_tier());
      Some(Cast::start(Arc::clone(&active_page), quality, view.max_width, view.max_height).await?)
    };
    let watched = watch_pages(browser, &key, events, &mut told).await?;
    watch.hold(&watched.pages);

    Ok(Self {
      browser,
      key,
      settle_delay: Duration::from_millis(
        request
          .settle_delay_ms
          .unwrap_or_else(|| u64::try_from(SETTLE_DELAY.as_millis()).unwrap_or(220)),
      ),
      max_settle_bytes: request.max_settle_bytes.unwrap_or(MAX_SETTLE_PNG_BYTES),
      ack_pacing: Duration::from_millis(
        request
          .ack_pacing_ms
          .unwrap_or_else(|| u64::try_from(ACK_PACING_TIMEOUT.as_millis()).unwrap_or(50)),
      ),
      request,
      events,
      pacer,
      watch,
      told,
      view,
      active_page,
      casting: cast.is_some(),
      cast,
      resize_deadline: None,
      settle_deadline: None,
      settle_task: None,
    })
  }

  async fn shutdown(&mut self) {
    cancel_settle(&mut self.settle_deadline, &mut self.settle_task);
    if let Some(old) = self.cast.take() {
      old.frames.stop().await;
    }
  }
}

/// Stream the selected page's frames to `events`, moving to whichever page
/// is selected next, with the page list each time it changes, until the
/// client hangs up or no page is left.
pub(crate) async fn screencast(
  browser: &Browser,
  context: &str,
  args: serde_json::Value,
  events: &EventSink,
  selections: &Selections,
  screencasts: &Screencasts,
) -> Outcome<()> {
  let request: ScreencastRequest = parse("screencast", args)?;
  let key = key(browser, context)?;
  let (guard, mut view_rx) = screencasts.register(&key, &request);
  let pacer = Arc::clone(&guard.pacer);
  let mut selection = selections.subscribe(&key);
  let initial_view = *view_rx.borrow_and_update();
  let mut runner = ScreencastRunner::init(browser, context, key, request, events, pacer, initial_view).await?;

  loop {
    let settle_at = runner.settle_deadline.map(|(when, _)| when);
    let ended = tokio::select! {
      () = events.closed() => break,
      frame = next_cast_frame(&mut runner.cast), if runner.casting => match frame {
        Some(frame) => {
          if !runner.on_frame(frame).await? {
            break;
          }
          continue;
        },
        None => true,
      },
      () = sleep_until_opt(runner.resize_deadline), if runner.resize_deadline.is_some() => {
        runner.resize_deadline = None;
        if !runner.view.paused {
          cancel_settle(&mut runner.settle_deadline, &mut runner.settle_task);
          if !runner.restart_cast(Arc::clone(&runner.active_page)).await? {
            break;
          }
        }
        continue;
      },
      () = sleep_until_opt(settle_at), if settle_at.is_some() && runner.settle_task.is_none() => {
        if !runner.on_settle_due().await? {
          break;
        }
        continue;
      },
      completed = poll_settle_task(&mut runner.settle_task), if runner.settle_task.is_some() => {
        runner.on_settle_done(completed);
        continue;
      },
      changed = view_rx.changed() => {
        if changed.is_ok() {
          let next_view = *view_rx.borrow_and_update();
          if !runner.on_view_change(next_view).await? {
            break;
          }
        }
        continue;
      },
      () = runner.watch.changed() => false,
      changed = selection.changed() => {
        if changed.is_err() {
          break;
        }
        false
      },
    };
    if !runner.on_pages_changed(ended).await? {
      break;
    }
  }
  runner.shutdown().await;
  Ok(())
}

// ── recorder ──

/// The recordings running on one bound browser, by context.
#[derive(Default)]
pub(crate) struct Recordings {
  by_context: Mutex<FxHashMap<String, Arc<Recording>>>,
}

pub(crate) struct Recording {
  recorder: tokio::sync::Mutex<Option<Recorder>>,
  stop: tokio::sync::Notify,
  result: watch::Sender<Option<Arc<RecordingResult>>>,
  language: OutputLanguage,
  scaffold: Scaffold,
  title: Option<String>,
}

impl Recording {
  fn emitter(&self) -> Arc<dyn CodeEmitter> {
    match (&self.title, self.language, self.scaffold) {
      (Some(title), OutputLanguage::TypeScript, Scaffold::Test) => Arc::new(TypeScriptTestEmitter::new(title.clone())),
      _ => ferridriver_codegen::emitter_for(self.language, self.scaffold),
    }
  }
}

/// Removes a recording from the table when its `recorder.start` command
/// ends, however it ends (a stop, a hang-up, the session closing).
struct Registration<'a> {
  recordings: &'a Recordings,
  key: String,
  recording: Arc<Recording>,
}

impl Drop for Registration<'_> {
  fn drop(&mut self) {
    let mut table = self
      .recordings
      .by_context
      .lock()
      .unwrap_or_else(PoisonError::into_inner);
    if table
      .get(&self.key)
      .is_some_and(|current| Arc::ptr_eq(current, &self.recording))
    {
      table.remove(&self.key);
    }
  }
}

/// The table key for a context name: the composite it resolves to, so
/// `default` and `instance:default` name the same recording.
pub(crate) fn key(browser: &Browser, context: &str) -> Outcome<String> {
  context_key_for(browser, context)
    .map(|key| key.to_composite())
    .map_err(|e| e.to_string())
}

fn parse_target(language: OutputLanguage, target: Option<&str>) -> Outcome<Scaffold> {
  match (language, target) {
    (OutputLanguage::TypeScript, None) => Ok(Scaffold::Test),
    (_, None) => Ok(Scaffold::Script),
    (_, Some(target)) => Scaffold::parse(target),
  }
}

impl Recordings {
  fn get(&self, browser: &Browser, context: &str) -> Outcome<Arc<Recording>> {
    let key = key(browser, context)?;
    self
      .by_context
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get(&key)
      .cloned()
      .ok_or_else(|| format!("no recording is running on context '{context}'"))
  }

  /// Record until stopped or the client hangs up, streaming each action;
  /// answers with the whole recording.
  pub(crate) async fn start(
    &self,
    browser: &Browser,
    context: &str,
    args: serde_json::Value,
    events: &EventSink,
  ) -> Outcome<RecordingResult> {
    let request: RecorderStartRequest = parse("recorder.start", args)?;
    let language = OutputLanguage::parse_cli(request.language.as_deref().unwrap_or("ts"));
    let scaffold = parse_target(language, request.target.as_deref())?;
    let mode = request.mode.as_deref().map(RecorderMode::parse).transpose()?;
    let secrets = match request.secrets.as_deref() {
      None => Secrets::Literal,
      Some("env") => Secrets::Env,
      Some(other) => return Err(format!("unknown secrets '{other}': expected 'env'")),
    };
    let key = key(browser, context)?;

    // Claimed before anything slow happens, so two starts on one context
    // cannot both get through.
    let recording = Arc::new(Recording {
      recorder: tokio::sync::Mutex::new(None),
      stop: tokio::sync::Notify::new(),
      result: watch::channel(None).0,
      language,
      scaffold,
      title: request.title.clone(),
    });
    {
      let mut table = self.by_context.lock().unwrap_or_else(PoisonError::into_inner);
      if table.contains_key(&key) {
        return Err(format!("a recording is already running on context '{context}'"));
      }
      table.insert(key.clone(), Arc::clone(&recording));
    }
    let _registration = Registration {
      recordings: self,
      key,
      recording: Arc::clone(&recording),
    };
    let page = page(browser, context).await?;

    if let Some(url) = &request.url {
      page.goto(url).await.map_err(|e| format!("navigating to {url}: {e}"))?;
    }
    let line_emitter = recording.emitter();
    let sink_events = events.clone();
    let recorder = Recorder::attach_with(&page, secrets, move |event: RecorderEvent| match event {
      RecorderEvent::Action {
        action,
        replaces_previous,
        replaces_index,
      } => sink_events.send(EventPayload::Recorded {
        code: dedent(&line_emitter.action(&action)),
        action,
        replaces_previous,
        replaces_index,
      }),
      RecorderEvent::Mode(mode) => sink_events.send(EventPayload::RecorderMode {
        mode: mode.as_str().to_string(),
      }),
      RecorderEvent::Secret { name, value } => sink_events.send(EventPayload::Secret { name, value }),
    })
    .await
    .map_err(|e| format!("attaching the recorder: {e}"))?;
    // The client learns the recorder is in every page, and so that input
    // from now on is recorded, from the mode it starts in.
    match mode {
      Some(mode) if mode != recorder.mode() => recorder.set_mode(mode).await,
      _ => events.send(EventPayload::RecorderMode {
        mode: recorder.mode().as_str().to_string(),
      }),
    }
    *recording.recorder.lock().await = Some(recorder);

    tokio::select! {
      () = recording.stop.notified() => {},
      () = events.closed() => {},
    }
    let recorder = recording.recorder.lock().await.take();
    let finished = match recorder {
      Some(recorder) => recorder.finish().await,
      None => ferridriver_codegen::recorder::Recorded::default(),
    };
    let result = Arc::new(RecordingResult {
      source: ferridriver_codegen::emitter::render(&*recording.emitter(), &finished.actions),
      actions: finished.actions,
      secrets: finished.secrets,
    });
    recording.result.send_replace(Some(Arc::clone(&result)));
    Ok(Arc::unwrap_or_clone(result))
  }

  /// End the context's recording and answer with what it recorded.
  pub(crate) async fn stop(&self, browser: &Browser, context: &str) -> Outcome<RecordingResult> {
    let recording = self.get(browser, context)?;
    let mut finished = recording.result.subscribe();
    recording.stop.notify_one();
    let result = finished
      .wait_for(Option::is_some)
      .await
      .map_err(|_| "the recording ended without a result".to_string())?
      .clone();
    result
      .map(Arc::unwrap_or_clone)
      .ok_or_else(|| "the recording ended without a result".to_string())
  }

  pub(crate) async fn mode(&self, browser: &Browser, context: &str, args: serde_json::Value) -> Outcome<RecorderMode> {
    let request: RecorderModeRequest = parse("recorder.mode", args)?;
    let mode = RecorderMode::parse(&request.mode)?;
    let recording = self.get(browser, context)?;
    let recorder = recording.recorder.lock().await;
    let recorder = recorder
      .as_ref()
      .ok_or_else(|| format!("the recording on context '{context}' is still starting"))?;
    recorder.set_mode(mode).await;
    Ok(mode)
  }

  pub(crate) async fn assert(
    &self,
    browser: &Browser,
    context: &str,
    args: serde_json::Value,
  ) -> Outcome<ferridriver_codegen::RecordedAction> {
    let request: RecorderAssertRequest = parse("recorder.assert", args)?;
    let recording = self.get(browser, context)?;
    let recorder = recording.recorder.lock().await;
    let recorder = recorder
      .as_ref()
      .ok_or_else(|| format!("the recording on context '{context}' is still starting"))?;
    match request.kind {
      PageAssertion::Url => Ok(recorder.assert_url().await),
      PageAssertion::Title => recorder.assert_title().await.map_err(|e| e.to_string()),
    }
  }
}

/// `code` without the indent the scaffold puts every line of its body
/// at, keeping the indent within a statement that spans lines.
fn dedent(code: &str) -> String {
  let indent = code
    .lines()
    .filter(|line| !line.trim().is_empty())
    .map(|line| line.len() - line.trim_start().len())
    .min()
    .unwrap_or(0);
  code
    .lines()
    .map(|line| line.get(indent..).unwrap_or_else(|| line.trim_start()))
    .collect::<Vec<_>>()
    .join("\n")
}

impl Recordings {
  pub(crate) async fn navigate(
    &self,
    browser: &Browser,
    context: &str,
    args: serde_json::Value,
  ) -> Outcome<ferridriver_codegen::RecordedAction> {
    let request: RecorderNavigateRequest = parse("recorder.navigate", args)?;
    let recording = self.get(browser, context)?;
    let recorder = recording.recorder.lock().await;
    let recorder = recorder
      .as_ref()
      .ok_or_else(|| format!("the recording on context '{context}' is still starting"))?;
    Ok(recorder.record_navigate(request.url).await)
  }

  /// Make a recorded step's value a secret.
  pub(crate) async fn secret(
    &self,
    browser: &Browser,
    context: &str,
    args: serde_json::Value,
  ) -> Outcome<serde_json::Value> {
    let request: RecorderSecretRequest = parse("recorder.secret", args)?;
    let recording = self.get(browser, context)?;
    let recorder = recording.recorder.lock().await;
    let recorder = recorder
      .as_ref()
      .ok_or_else(|| format!("the recording on context '{context}' is still starting"))?;
    let steps = recorder
      .secret(request.step, &request.name)
      .await
      .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "name": request.name, "steps": steps }))
  }
}

#[cfg(test)]
mod tests {
  use super::{dedent, typed_without_a_key};

  #[test]
  fn a_statement_keeps_its_own_indent_without_the_bodys() {
    assert_eq!(
      dedent("  await page.locator('#a').click({\n    clickCount: 3\n  });\n"),
      "await page.locator('#a').click({\n  clickCount: 3\n});"
    );
    assert_eq!(dedent("    When I click \"#a\"\n"), "When I click \"#a\"");
  }

  #[test]
  fn only_a_character_the_us_keyboard_lacks_is_typed_as_text() {
    assert!(typed_without_a_key("é"));
    assert!(!typed_without_a_key("a"));
    assert!(!typed_without_a_key("A"));
    assert!(!typed_without_a_key("Enter"));
    assert!(!typed_without_a_key("Unidentified"));
  }
}
