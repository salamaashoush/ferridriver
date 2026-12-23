//! Keeps what a person does while a page can be annotated, so that a flow can be sent of what they
//! recorded or of what just happened.
//!
//! One per browser context: a flow goes on in the tabs it opens. Everything stays in memory until
//! the person sends it.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use ferridriver::context::ContextRef;
use ferridriver::error::{FerriError, Result};
use ferridriver::options::StorageState;
use ferridriver::page::Page;
use ferridriver_codegen::recorder::{RecordedPages, Recorder, RecorderEvent, RecorderSettings, Secrets};
use ferridriver_codegen::{Action, RecordedAction};
use rustc_hash::FxHashMap;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::flow::{Flow, FlowStep, MAX_STEPS, StepOutcome, changed_lines, hide_secrets, look};
use super::now_ms;

/// How far back "what just happened" goes.
const LOOK_BACK_MS: u64 = 5 * 60 * 1000;

/// When to look at the page after an action. A later look replaces an earlier one, since what an
/// action leads to can take a while to show.
const LOOKS: [Duration; 3] = [
  Duration::from_millis(250),
  Duration::from_millis(900),
  Duration::from_millis(2000),
];

/// An action as it is kept here.
struct Kept {
  action: RecordedAction,
  at_ms: u64,
  /// Address of its page before it.
  from: String,
  after: Option<StepOutcome>,
  picture: Option<Arc<[u8]>>,
}

/// A recording in progress: where it began.
struct Open {
  /// Number of the first action that is part of it, counted since the recorder was attached.
  first: u64,
  start_state: Option<Arc<StorageState>>,
}

#[derive(Default)]
struct Memory {
  actions: VecDeque<Kept>,
  /// How many actions were dropped from the front of `actions`.
  dropped: u64,
  open: Option<Open>,
  secrets: FxHashMap<String, String>,
}

/// A flow with what is not part of what gets sent.
#[derive(Clone)]
pub(crate) struct TakenFlow {
  /// As recorded, before any editing.
  pub flow: Flow,
  /// Pictures of the steps that have one, by step number.
  pub pictures: Vec<(u32, Arc<[u8]>)>,
}

/// What doing a flow again needs that stays on this machine.
#[derive(Clone, Default)]
pub(crate) struct Kit {
  /// Values of the secrets typed, by name. In memory only.
  pub secrets: FxHashMap<String, String>,
  pub start_state: Option<Arc<StorageState>>,
}

/// How long a start state is kept on disk, as long as the feedback it belongs to.
const KEEP: Duration = Duration::from_hours(7 * 24);

fn kits() -> &'static Mutex<FxHashMap<String, Kit>> {
  static KITS: OnceLock<Mutex<FxHashMap<String, Kit>>> = OnceLock::new();
  KITS.get_or_init(Mutex::default)
}

fn state_dir() -> Option<PathBuf> {
  Some(dirs::data_local_dir()?.join("ferridriver").join("flows"))
}

/// What is known here of the flow `id`, which may have been recorded by another process.
pub(crate) fn kit(id: &str) -> Kit {
  let remembered = lock(kits()).get(id).cloned();
  if let Some(kit) = remembered {
    return kit;
  }
  let named = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric());
  let saved = state_dir()
    .filter(|_| named)
    .and_then(|dir| std::fs::read(dir.join(format!("{id}.json"))).ok());
  Kit {
    start_state: saved
      .and_then(|saved| serde_json::from_slice(&saved).ok())
      .map(Arc::new),
    ..Kit::default()
  }
}

/// Keep the start state of a flow that is being sent, readable by this user alone.
pub(crate) fn save_start_state(id: &str) {
  let kept = lock(kits()).get(id).and_then(|kit| kit.start_state.clone());
  let (Some(started), Some(dir)) = (kept, state_dir()) else {
    return;
  };
  let save = || -> std::io::Result<()> {
    std::fs::create_dir_all(&dir)?;
    for old in std::fs::read_dir(&dir)?.flatten() {
      let expired = old.metadata()?.modified()?.elapsed().is_ok_and(|age| age > KEEP);
      if expired {
        std::fs::remove_file(old.path())?;
      }
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(dir.join(format!("{id}.json")))?;
    std::io::Write::write_all(&mut file, &serde_json::to_vec(&*started)?)
  };
  if let Err(error) = save() {
    tracing::warn!(%error, "cannot keep the browser state a flow starts from");
  }
}

/// Records one browser context for as long as anybody holds it.
pub(crate) struct FlowRecorder {
  context: ContextRef,
  memory: Arc<Mutex<Memory>>,
  /// Taken when dropped, to detach.
  recorder: Option<Recorder>,
  /// How many steps the recording in progress has; `None` when there is none.
  recorded: watch::Sender<Option<usize>>,
}

type Registry = Mutex<FxHashMap<(usize, String), Weak<FlowRecorder>>>;

fn registry() -> &'static Registry {
  static RECORDERS: OnceLock<Registry> = OnceLock::new();
  RECORDERS.get_or_init(Registry::default)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FlowRecorder {
  /// The recorder of the page's browser context, started if there is none.
  ///
  /// # Errors
  ///
  /// Returns an error for a page without a context, one that somebody else records already, or one
  /// that takes no scripts.
  pub(crate) async fn of(page: &Arc<Page>) -> Result<Arc<Self>> {
    // One at a time: two tabs opening together must not both start one.
    static STARTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _starting = STARTING.lock().await;
    let context = page
      .context()
      .cloned()
      .ok_or_else(|| FerriError::invalid_argument("page", "a page outside any browser context cannot be recorded"))?;
    let key = (Arc::as_ptr(context.state()) as usize, context.composite());
    let running = lock(registry()).get(&key).and_then(Weak::upgrade);
    if let Some(running) = running {
      return Ok(running);
    }
    let memory: Arc<Mutex<Memory>> = Arc::default();
    let (events, seen) = mpsc::unbounded_channel();
    let settings = RecorderSettings {
      secrets: Secrets::Env,
      quiet: true,
    };
    let recorder = Recorder::attach_with(page, settings, events).await?;
    let steps = watch::channel(None).0;
    tokio::spawn(watch_actions(
      Arc::clone(&memory),
      recorder.pages(),
      steps.clone(),
      seen,
    ));
    let started = Arc::new(Self {
      context,
      memory,
      recorder: Some(recorder),
      recorded: steps,
    });
    let mut running = lock(registry());
    running.retain(|_, recorder| recorder.strong_count() > 0);
    running.insert(key, Arc::downgrade(&started));
    drop(running);
    Ok(started)
  }

  /// How many steps the recording in progress has, now and as it changes.
  pub(crate) fn recorded(&self) -> watch::Receiver<Option<usize>> {
    self.recorded.subscribe()
  }

  /// Begin a recording. One already in progress goes on.
  pub(crate) async fn start(&self) {
    if self.recorded.borrow().is_some() {
      return;
    }
    self.flush().await;
    let start_state = match self.context.storage_state().indexed_db(true).await {
      Ok(state) => Some(Arc::new(state)),
      Err(error) => {
        tracing::debug!(%error, "the flow starts without the browser's state");
        None
      },
    };
    let mut memory = lock(&self.memory);
    memory.open = Some(Open {
      first: memory.dropped + memory.actions.len() as u64,
      start_state,
    });
    drop(memory);
    self.recorded.send_replace(Some(0));
  }

  /// End the recording in progress and take its flow. `None` if nothing was done.
  pub(crate) async fn stop(&self) -> Option<TakenFlow> {
    self.flush().await;
    let taken = {
      let mut memory = lock(&self.memory);
      let open = memory.open.take()?;
      memory.take(open.first, open.start_state)
    };
    self.recorded.send_replace(None);
    taken
  }

  /// What was done in the last minutes, recorded or not.
  pub(crate) async fn recent(&self) -> Option<TakenFlow> {
    self.flush().await;
    let memory = lock(&self.memory);
    let since = now_ms().saturating_sub(LOOK_BACK_MS);
    memory.take(memory.first_since(since), None)
  }

  /// How the person got to the document that loaded at `loaded_ms` and what they did in it, for a
  /// pin on it. Without pictures and page texts.
  pub(crate) fn leading_to(&self, loaded_ms: u64) -> Option<Flow> {
    let memory = lock(&self.memory);
    let mut flow = memory.take(memory.first_since(loaded_ms), None)?.flow;
    for step in &mut flow.steps {
      if let Some(ref mut after) = step.after {
        after.text.clear();
      }
    }
    Some(flow)
  }

  async fn flush(&self) {
    if let Some(ref recorder) = self.recorder {
      recorder.flush().await;
    }
  }
}

impl Drop for FlowRecorder {
  fn drop(&mut self) {
    if let Some(recorder) = self.recorder.take()
      && let Ok(runtime) = tokio::runtime::Handle::try_current()
    {
      runtime.spawn(recorder.detach());
    }
  }
}

impl Memory {
  fn first_since(&self, since: u64) -> u64 {
    let before = self.actions.iter().take_while(|kept| kept.at_ms < since).count();
    self.dropped + before as u64
  }

  /// The flow of everything from action `first` on.
  fn take(&self, first: u64, start_state: Option<Arc<StorageState>>) -> Option<TakenFlow> {
    let skip = usize::try_from(first.saturating_sub(self.dropped)).unwrap_or(usize::MAX);
    let begin = self.actions.get(skip)?;
    let mut secrets = FxHashMap::default();
    let mut pictures = Vec::new();
    let mut steps: Vec<FlowStep> = Vec::new();
    let mut taken = self.actions.iter().skip(skip).peekable();
    while let Some(kept) = taken.next() {
      if taken
        .peek()
        .is_some_and(|next| only_focuses(&kept.action, &next.action))
      {
        continue;
      }
      let number = u32::try_from(steps.len() + 1).unwrap_or(u32::MAX);
      if let Some(name) = kept.action.action.secret()
        && let Some(value) = self.secrets.get(name)
      {
        secrets.insert(name.to_owned(), value.clone());
      }
      if let Some(ref picture) = kept.picture {
        pictures.push((number, Arc::clone(picture)));
      }
      steps.push(FlowStep {
        number,
        action: kept.action.clone(),
        at_ms: kept.at_ms.saturating_sub(begin.at_ms),
        note: None,
        image_uri: None,
        after: kept.after.clone().map(|mut after| {
          hide_secrets(&mut after, &self.secrets);
          after
        }),
      });
    }
    let mut names: Vec<String> = secrets.keys().cloned().collect();
    names.sort_unstable();
    let id = ferridriver::browser_server::random_secret();
    let has_start_state = start_state.is_some();
    if has_start_state || !secrets.is_empty() {
      lock(kits()).insert(id.clone(), Kit { secrets, start_state });
    }
    Some(TakenFlow {
      flow: Flow {
        id,
        url: begin.from.clone(),
        steps,
        dropped_steps: usize::try_from(self.dropped.saturating_sub(first)).unwrap_or(usize::MAX),
        secrets: names,
        has_start_state,
        ..Flow::default()
      },
      pictures,
    })
  }

  /// Keep an action, in place of the one at `replaces` in the order of the whole recording.
  fn keep(&mut self, action: RecordedAction, replaces: Option<usize>, from: String) -> u64 {
    if let Some(at) = replaces.map(|index| index as u64)
      && let Some(index) = at
        .checked_sub(self.dropped)
        .and_then(|index| usize::try_from(index).ok())
      && let Some(kept) = self.actions.get_mut(index)
    {
      kept.action = action;
      return at;
    }
    self.actions.push_back(Kept {
      action,
      at_ms: now_ms(),
      from,
      after: None,
      picture: None,
    });
    let open_from = self.open.as_ref().map(|open| open.first);
    let too_old = now_ms().saturating_sub(LOOK_BACK_MS);
    while self.actions.len() > 1
      && (self.actions.len() > MAX_STEPS
        || (open_from.is_none_or(|first| first > self.dropped) && self.actions[0].at_ms < too_old))
    {
      self.actions.pop_front();
      self.dropped += 1;
    }
    self.dropped + self.actions.len() as u64 - 1
  }

  /// What `page` said before action `number`, as far as it was looked at.
  fn text_before(&self, number: u64, page: &str) -> String {
    let index = usize::try_from(number.saturating_sub(self.dropped)).unwrap_or(usize::MAX);
    let mut earlier = self.actions.iter().take(index).rev();
    earlier
      .find_map(|kept| (kept.action.page == page).then_some(kept.after.as_ref()?.text.clone()))
      .unwrap_or_default()
  }

  fn at(&mut self, number: u64) -> Option<&mut Kept> {
    let index = usize::try_from(number.checked_sub(self.dropped)?).ok()?;
    self.actions.get_mut(index)
  }
}

/// Whether a click did nothing but put the cursor where `next` types.
fn only_focuses(action: &RecordedAction, next: &RecordedAction) -> bool {
  let (Action::Click { selector, options, .. }, Action::Fill { selector: typed_in, .. }) =
    (&action.action, &next.action)
  else {
    return false;
  };
  action.page == next.page && action.popup.is_none() && selector == typed_in && options.is_plain()
}

/// The action whose effect is still to be looked at.
struct Unseen {
  number: u64,
  page: String,
  done: Instant,
  done_ms: u64,
  looks: usize,
}

/// Keep every action the recorder reports, and look at the page once it took effect.
async fn watch_actions(
  memory: Arc<Mutex<Memory>>,
  pages: RecordedPages,
  recorded: watch::Sender<Option<usize>>,
  mut events: mpsc::UnboundedReceiver<RecorderEvent>,
) {
  let mut unseen: Option<Unseen> = None;
  loop {
    let next_look = unseen
      .as_ref()
      .and_then(|unseen| LOOKS.get(unseen.looks).map(|after| unseen.done + *after));
    let event = tokio::select! {
      event = events.recv() => match event {
        Some(event) => event,
        None => return,
      },
      () = tokio::time::sleep_until(next_look.unwrap_or_else(Instant::now)), if next_look.is_some() => {
        if let Some(ref mut unseen) = unseen {
          unseen.looks += 1;
          if let Some(page) = pages.named(&unseen.page) {
            see(&memory, &page, unseen, &events).await;
          }
        }
        continue;
      },
    };
    match event {
      RecorderEvent::Action {
        action, replaces_index, ..
      } => {
        let page = pages.named(&action.page);
        let name = action.page.clone();
        let steps = {
          let mut memory = lock(&memory);
          let from = memory
            .actions
            .iter()
            .rev()
            .find(|kept| kept.action.page == name)
            .and_then(|kept| Some(kept.after.as_ref()?.url.clone()))
            .or_else(|| page.as_ref().map(|page| page.url()))
            .unwrap_or_default();
          let number = memory.keep(action, replaces_index, from);
          // The opening of a popup is added to an action already looked at.
          let is_last = number + 1 == memory.dropped + memory.actions.len() as u64;
          if is_last {
            unseen = Some(Unseen {
              number,
              page: name,
              done: Instant::now(),
              done_ms: now_ms(),
              looks: 0,
            });
          }
          let total = memory.dropped + memory.actions.len() as u64;
          let open = memory.open.as_ref();
          open.map(|open| usize::try_from(total.saturating_sub(open.first)).unwrap_or(usize::MAX))
        };
        if steps.is_some() {
          recorded.send_replace(steps);
        }
      },
      RecorderEvent::Secret { name, value } => {
        lock(&memory).secrets.insert(name, value);
      },
      RecorderEvent::Mode(_) => {},
    }
  }
}

/// Look at what an action led to. A look during which the next action came is worth nothing.
async fn see(
  memory: &Mutex<Memory>,
  page: &Arc<Page>,
  unseen: &Unseen,
  events: &mpsc::UnboundedReceiver<RecorderEvent>,
) {
  let mut outcome = look(page, unseen.done_ms).await;
  let recording = lock(memory).open.is_some();
  let picture = if recording {
    page.screenshot().await.ok().map(Arc::from)
  } else {
    None
  };
  if !events.is_empty() {
    return;
  }
  let mut memory = lock(memory);
  let before = memory.text_before(unseen.number, &unseen.page);
  outcome.changes = changed_lines(&before, &outcome.text);
  if let Some(kept) = memory.at(unseen.number) {
    kept.after = Some(outcome);
    if picture.is_some() {
      kept.picture = picture;
    }
  }
}
