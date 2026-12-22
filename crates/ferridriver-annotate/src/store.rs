//! Bounded per-session annotation batch store and loopback-only runtime
//! discovery descriptor helpers for the `ferridriver annotate` <-> MCP bridge.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::broadcast;
use url::Host;

use ferridriver::error::{FerriError, Result};

use super::inbox::{Inbox, InboxItem};
use super::persist::{DraftPin, Persistence, RedactFn, Saved, SavedState};
use super::types::{
  AnnotateDiscoveryDescriptor, AnnotateEventDescriptor, Annotation, AnnotationAuthor, AnnotationBatch,
  AnnotationBatchState, MessageRole, PinMessage, PinStatus, VerifyReport,
};

/// Monotonic counter used to disambiguate atomic temp filenames within the same nanosecond.
static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Maximum number of [`AnnotationBatch`] entries retained per session.
pub const MAX_BATCHES: usize = 20;

/// Longest message about a pin, in characters.
pub const MAX_MESSAGE_CHARS: usize = 4_000;

/// Messages kept per pin. The oldest go first.
const MAX_THREAD: usize = 100;

/// Feedback of one session: the batches people sent, what was said about their pins,
/// and the pins not sent yet.
///
/// Holds up to [`MAX_BATCHES`] batches. [`Self::open`] keeps all of it on disk.
#[derive(Debug)]
pub struct AnnotationStore {
  state: Arc<StoreState>,
  persistence: Option<Persistence>,
  /// Where other processes leave feedback for this one.
  inboxes: RwLock<Vec<Inbox>>,
  /// Where this process leaves drafts another one's HUD takes over.
  outbox: RwLock<Option<Inbox>>,
  collects: RwLock<Vec<(u64, Option<String>)>>,
  next_collect: AtomicU64,
  events: broadcast::Sender<AnnotationStoreEvent>,
}

#[derive(Debug)]
struct StoreState {
  batches: RwLock<VecDeque<AnnotationBatch>>,
  next_seq: AtomicU64,
  drafts: RwLock<Vec<OwnedDrafts>>,
}

/// Unsent pins of one page. Nobody's once the page is gone.
#[derive(Debug)]
struct OwnedDrafts {
  hub_id: u64,
  page_closed: Option<Arc<AtomicBool>>,
  pins: Vec<DraftPin>,
}

impl OwnedDrafts {
  fn is_orphaned(&self) -> bool {
    self
      .page_closed
      .as_ref()
      .is_none_or(|closed| closed.load(Ordering::Acquire))
  }
}

impl Saved for StoreState {
  fn saved_state(&self) -> SavedState {
    let mut state = SavedState::default();
    state.next_seq = self.next_seq.load(Ordering::Relaxed);
    state.batches = read(&self.batches).iter().cloned().collect();
    state.drafts = read(&self.drafts)
      .iter()
      .flat_map(|owned| owned.pins.iter().cloned())
      .collect();
    state
  }
}

fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
  lock.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
  lock.write().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A person's message an agent has not seen, with what it is about.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinReply {
  pub batch_id: String,
  /// The pin with its whole thread. The new messages are its last ones.
  pub pin: Annotation,
}

/// Change notification published by an [`AnnotationStore`].
#[derive(Debug, Clone)]
pub enum AnnotationStoreEvent {
  /// A batch was pushed.
  Submitted(Arc<AnnotationBatch>),
  /// A retained batch was acknowledged, verified, or dismissed.
  StateChanged {
    batch_id: String,
    state: AnnotationBatchState,
  },
  /// A message was posted about a pin, or its status changed.
  ThreadChanged {
    batch_id: String,
    pin_id: String,
    role: MessageRole,
  },
  /// An agent started or stopped waiting for a batch.
  CollectChanged,
  /// Unsent pins of a page that is gone wait to be taken over.
  DraftsArrived,
}

/// Capacity of the [`AnnotationStoreEvent`] channel.
const EVENT_CAPACITY: usize = 32;

impl Default for AnnotationStore {
  fn default() -> Self {
    Self::new()
  }
}

impl AnnotationStore {
  /// Create an empty [`AnnotationStore`] that lives in memory only.
  #[must_use]
  pub fn new() -> Self {
    Self::with_state(SavedState::default())
  }

  /// Open the store kept at `path`, creating it when missing. `redact` takes secrets out
  /// of what is written.
  ///
  /// When another live process keeps its feedback there, or the file cannot be used, the
  /// store works in memory only and a warning is logged: losing the file must not stop a
  /// person from sending feedback.
  #[must_use]
  pub fn open(path: &Path, redact: Option<RedactFn>) -> Self {
    match Persistence::open(path, super::now_ms()) {
      Ok(Some((pending, saved))) => {
        let mut store = Self::with_state(saved);
        let shared: Arc<dyn Saved> = Arc::clone(&store.state) as Arc<dyn Saved>;
        match pending.start(Arc::downgrade(&shared), redact) {
          Ok(persistence) => store.persistence = Some(persistence),
          Err(err) => tracing::warn!(%err, "annotations are not saved: cannot start the writer"),
        }
        store
      },
      Ok(None) => {
        tracing::info!(path = %path.display(), "annotations are not saved: another process keeps them there");
        Self::new()
      },
      Err(err) => {
        tracing::warn!(%err, path = %path.display(), "annotations are not saved");
        Self::new()
      },
    }
  }

  fn with_state(saved: SavedState) -> Self {
    Self {
      state: Arc::new(StoreState {
        batches: RwLock::new(saved.batches.into()),
        next_seq: AtomicU64::new(saved.next_seq.max(1)),
        drafts: RwLock::new(if saved.drafts.is_empty() {
          Vec::new()
        } else {
          vec![OwnedDrafts {
            hub_id: 0,
            page_closed: None,
            pins: saved.drafts,
          }]
        }),
      }),
      persistence: None,
      inboxes: RwLock::new(Vec::new()),
      outbox: RwLock::new(None),
      collects: RwLock::new(Vec::new()),
      next_collect: AtomicU64::new(1),
      events: broadcast::channel(EVENT_CAPACITY).0,
    }
  }

  /// Take feedback other processes leave in `inbox`, from now on.
  pub fn read_inbox(&self, inbox: Inbox) {
    let mut inboxes = write(&self.inboxes);
    if !inboxes.contains(&inbox) {
      inboxes.push(inbox);
    }
  }

  /// Leave unsent pins in `inbox` when another process's HUD takes the page over.
  pub fn set_outbox(&self, inbox: Inbox) {
    *write(&self.outbox) = Some(inbox);
  }

  /// Give `drafts` to whoever reads the outbox. Returns whether there is one.
  pub(crate) fn hand_over(&self, drafts: Vec<DraftPin>) -> bool {
    let Some(outbox) = read(&self.outbox).clone() else {
      return false;
    };
    match outbox.leave(&InboxItem::Drafts { drafts }) {
      Ok(()) => true,
      Err(err) => {
        tracing::warn!(%err, "cannot hand unsent pins over");
        false
      },
    }
  }

  /// Bring in what other processes left. Batches get an id of this store.
  pub fn collect_inbox(&self) {
    let inboxes = read(&self.inboxes).clone();
    for item in inboxes.iter().flat_map(Inbox::take) {
      match item {
        InboxItem::Batch { mut batch } => {
          batch.id = self.next_batch_id();
          batch.state = AnnotationBatchState::Pending;
          self.push_batch(*batch);
        },
        InboxItem::Drafts { drafts } => {
          write(&self.state.drafts).push(OwnedDrafts {
            hub_id: 0,
            page_closed: None,
            pins: drafts,
          });
          self.mark_changed();
          let _ = self.events.send(AnnotationStoreEvent::DraftsArrived);
        },
      }
    }
  }

  /// Directory for files that belong to unsent pins, when the store is kept on disk.
  pub(crate) fn drafts_dir(&self) -> Option<PathBuf> {
    self
      .persistence
      .as_ref()
      .map(|persistence| persistence.dir().join("drafts"))
  }

  fn mark_changed(&self) {
    if let Some(ref persistence) = self.persistence {
      persistence.mark_changed();
    }
  }

  /// Replace what `hub_id` has unsent. Screenshots no pin refers to any more are deleted.
  pub(crate) fn set_drafts(&self, hub_id: u64, page_closed: Option<Arc<AtomicBool>>, pins: Vec<DraftPin>) {
    let dropped: Vec<PathBuf> = {
      let mut drafts = write(&self.state.drafts);
      let before: Vec<PathBuf> = drafts
        .iter()
        .filter(|owned| owned.hub_id == hub_id)
        .flat_map(|owned| owned.pins.iter().filter_map(|pin| pin.png.clone()))
        .collect();
      if before.is_empty() && pins.is_empty() && !drafts.iter().any(|owned| owned.hub_id == hub_id) {
        return;
      }
      drafts.retain(|owned| owned.hub_id != hub_id);
      if !pins.is_empty() {
        drafts.push(OwnedDrafts {
          hub_id,
          page_closed,
          pins,
        });
      }
      let kept = |path: &PathBuf| {
        drafts
          .iter()
          .any(|owned| owned.pins.iter().any(|pin| pin.png.as_ref() == Some(path)))
      };
      before.into_iter().filter(|path| !kept(path)).collect()
    };
    for path in dropped {
      let _ = std::fs::remove_file(path);
    }
    self.mark_changed();
  }

  /// Take the unsent pins whose page is gone: closed, crashed, or of an earlier process.
  pub(crate) fn take_orphaned_drafts(&self) -> Vec<DraftPin> {
    let mut drafts = write(&self.state.drafts);
    let (orphaned, owned): (Vec<_>, Vec<_>) = std::mem::take(&mut *drafts)
      .into_iter()
      .partition(OwnedDrafts::is_orphaned);
    *drafts = owned;
    orphaned.into_iter().flat_map(|owned| owned.pins).collect()
  }

  /// Leave a dropped hub's unsent pins for the next page to pick up.
  pub(crate) fn orphan_drafts(&self, hub_id: u64) {
    if let Some(owned) = write(&self.state.drafts)
      .iter_mut()
      .find(|owned| owned.hub_id == hub_id)
    {
      owned.page_closed = None;
    }
  }

  /// Post `text` about a sent pin, named by its id or number.
  ///
  /// `status` is what the pin becomes. A message from a person always opens it again.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] for an unknown batch or pin, or a message that
  /// is empty or longer than [`MAX_MESSAGE_CHARS`].
  pub fn post_message(
    &self,
    batch_id: &str,
    pin: &str,
    role: MessageRole,
    text: &str,
    author: Option<AnnotationAuthor>,
    status: Option<PinStatus>,
  ) -> Result<Annotation> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_MESSAGE_CHARS {
      return Err(FerriError::invalid_argument(
        "message",
        format!("a message takes 1 to {MAX_MESSAGE_CHARS} characters"),
      ));
    }
    let updated = {
      let mut batches = write(&self.state.batches);
      let batch = batches
        .iter_mut()
        .find(|batch| batch.id == batch_id)
        .ok_or_else(|| FerriError::invalid_argument("batch_id", format!("no annotation batch `{batch_id}`")))?;
      let known: Vec<String> = batch.pins.iter().map(|pin| format!("#{}", pin.number)).collect();
      let wanted = pin.trim().trim_start_matches('#');
      let found = batch
        .pins
        .iter_mut()
        .find(|candidate| candidate.id == wanted || candidate.number.to_string() == wanted)
        .ok_or_else(|| {
          FerriError::invalid_argument(
            "pin",
            format!("batch `{batch_id}` has no pin `{pin}`; it has {}", known.join(", ")),
          )
        })?;
      found.thread.push(PinMessage {
        role,
        text: text.to_owned(),
        author,
        created_at_ms: super::now_ms(),
        delivered: role == MessageRole::Agent,
      });
      if found.thread.len() > MAX_THREAD {
        let excess = found.thread.len() - MAX_THREAD;
        found.thread.drain(..excess);
      }
      match role {
        MessageRole::Human => found.status = PinStatus::Open,
        MessageRole::Agent => found.status = status.unwrap_or(found.status),
      }
      let updated = found.clone();
      // The agent has plainly read the batch it is talking about.
      if role == MessageRole::Agent && batch.state == AnnotationBatchState::Pending {
        batch.state = AnnotationBatchState::Acknowledged;
      }
      updated
    };
    self.mark_changed();
    let _ = self.events.send(AnnotationStoreEvent::ThreadChanged {
      batch_id: batch_id.to_owned(),
      pin_id: updated.id.clone(),
      role,
    });
    Ok(updated)
  }

  /// Number of pins with a message from a person that no agent has seen.
  #[must_use]
  pub fn unread_replies(&self) -> usize {
    read(&self.state.batches)
      .iter()
      .filter(|batch| batch.state != AnnotationBatchState::Pending)
      .flat_map(|batch| &batch.pins)
      .filter(|pin| has_unread(pin))
      .count()
  }

  /// Hand over the next pin with messages no agent has seen.
  pub fn take_reply(&self) -> Option<PinReply> {
    self.take_unread(1).pop()
  }

  /// Hand over the messages no agent has seen. Those of a batch still pending are left:
  /// they come with the batch.
  pub fn take_replies(&self) -> Vec<PinReply> {
    self.take_unread(usize::MAX)
  }

  /// Record that an agent was handed the messages about `pin_id` some other way.
  pub fn mark_replies_delivered(&self, batch_id: &str, pin_id: &str) {
    let mut batches = write(&self.state.batches);
    let pin = batches
      .iter_mut()
      .find(|batch| batch.id == batch_id)
      .and_then(|batch| batch.pins.iter_mut().find(|pin| pin.id == pin_id));
    if let Some(pin) = pin {
      pin.thread.iter_mut().for_each(|message| message.delivered = true);
      drop(batches);
      self.mark_changed();
    }
  }

  fn take_unread(&self, limit: usize) -> Vec<PinReply> {
    let mut replies = Vec::new();
    for batch in write(&self.state.batches).iter_mut() {
      if batch.state == AnnotationBatchState::Pending {
        continue;
      }
      for pin in &mut batch.pins {
        if replies.len() >= limit || !has_unread(pin) {
          continue;
        }
        replies.push(PinReply {
          batch_id: batch.id.clone(),
          pin: pin.clone(),
        });
        pin.thread.iter_mut().for_each(|message| message.delivered = true);
      }
    }
    if !replies.is_empty() {
      self.mark_changed();
    }
    replies
  }

  /// Subscribe to batches submitted from any page sharing this store.
  #[must_use]
  pub fn subscribe(&self) -> broadcast::Receiver<AnnotationStoreEvent> {
    self.events.subscribe()
  }

  /// Record that an agent is waiting for a batch. Balance with [`Self::end_collect`].
  pub(crate) fn begin_collect(&self, prompt: Option<String>) -> u64 {
    let id = self.next_collect.fetch_add(1, Ordering::Relaxed);
    self
      .collects
      .write()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .push((id, prompt));
    let _ = self.events.send(AnnotationStoreEvent::CollectChanged);
    id
  }

  /// Forget a waiting agent. Returns whether another one is still waiting.
  pub(crate) fn end_collect(&self, id: u64) -> bool {
    let mut guard = self.collects.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.retain(|(other, _)| *other != id);
    let others_wait = !guard.is_empty();
    drop(guard);
    let _ = self.events.send(AnnotationStoreEvent::CollectChanged);
    others_wait
  }

  /// Whether an agent is waiting for feedback.
  #[must_use]
  pub fn is_collecting(&self) -> bool {
    self.active_collect().0
  }

  /// Whether an agent is waiting, and the newest prompt among those waiting.
  pub(crate) fn active_collect(&self) -> (bool, Option<String>) {
    let guard = self.collects.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    let prompt = guard.iter().rev().find_map(|(_, prompt)| prompt.clone());
    (!guard.is_empty(), prompt)
  }

  /// Allocate the next monotonic batch identifier (`"ann_01"`, `"ann_02"`, ...).
  #[must_use]
  pub fn next_batch_id(&self) -> String {
    let seq = self.state.next_seq.fetch_add(1, Ordering::Relaxed);
    format!("ann_{seq:02}")
  }

  /// Push a new [`AnnotationBatch`]. Past [`MAX_BATCHES`] the oldest batch an agent
  /// already handled is evicted, or the oldest pending one when none was.
  pub fn push_batch(&self, batch: AnnotationBatch) {
    let submitted = AnnotationStoreEvent::Submitted(Arc::new(batch.clone()));
    {
      let mut guard = write(&self.state.batches);
      while guard.len() >= MAX_BATCHES {
        let handled = guard
          .iter()
          .position(|b| b.state != AnnotationBatchState::Pending)
          .unwrap_or(0);
        guard.remove(handled);
      }
      guard.push_back(batch);
    }
    self.mark_changed();
    let _ = self.events.send(submitted);
  }

  fn transition(&self, batch_id: &str, apply: impl FnOnce(&mut AnnotationBatch)) -> bool {
    let state = {
      let mut guard = write(&self.state.batches);
      let Some(batch) = guard.iter_mut().find(|b| b.id == batch_id) else {
        return false;
      };
      apply(batch);
      batch.state
    };
    self.mark_changed();
    let _ = self.events.send(AnnotationStoreEvent::StateChanged {
      batch_id: batch_id.to_owned(),
      state,
    });
    true
  }

  /// Return the most recently pushed [`AnnotationBatch`], if any.
  #[must_use]
  pub fn latest(&self) -> Option<AnnotationBatch> {
    let guard = read(&self.state.batches);
    guard.back().cloned()
  }

  /// Return the most recently pushed [`AnnotationBatch`] whose state is
  /// [`AnnotationBatchState::Pending`], without mutating store state.
  #[must_use]
  pub fn latest_pending(&self) -> Option<AnnotationBatch> {
    let guard = read(&self.state.batches);
    guard
      .iter()
      .rev()
      .find(|b| b.state == AnnotationBatchState::Pending)
      .cloned()
  }

  /// Return the longest-waiting [`AnnotationBatchState::Pending`] batch.
  #[must_use]
  pub fn oldest_pending(&self) -> Option<AnnotationBatch> {
    let guard = read(&self.state.batches);
    guard.iter().find(|b| b.state == AnnotationBatchState::Pending).cloned()
  }

  /// Look up a batch by its `id`.
  #[must_use]
  pub fn get(&self, batch_id: &str) -> Option<AnnotationBatch> {
    let guard = read(&self.state.batches);
    guard.iter().find(|b| b.id == batch_id).cloned()
  }

  /// List all retained batches in chronological order (oldest first).
  #[must_use]
  pub fn list(&self) -> Vec<AnnotationBatch> {
    let guard = read(&self.state.batches);
    guard.iter().cloned().collect()
  }

  /// Number of batches currently in [`AnnotationBatchState::Pending`].
  #[must_use]
  pub fn pending_count(&self) -> usize {
    let guard = read(&self.state.batches);
    guard
      .iter()
      .filter(|b| b.state == AnnotationBatchState::Pending)
      .count()
  }

  /// Mark a pending batch [`AnnotationBatchState::Acknowledged`]; any later state is
  /// kept. Returns `true` if the batch was found.
  pub fn mark_acknowledged(&self, batch_id: &str) -> bool {
    self.transition(batch_id, |batch| {
      if batch.state == AnnotationBatchState::Pending {
        acknowledge(batch);
      }
    })
  }

  /// Take a pending batch, the one named or else the oldest, so that no other agent
  /// waiting on this store gets it as well.
  pub fn claim(&self, batch_id: Option<&str>) -> Option<AnnotationBatch> {
    let id = {
      let mut batches = write(&self.state.batches);
      let batch = batches.iter_mut().find(|batch| {
        batch.state == AnnotationBatchState::Pending && batch_id.is_none_or(|wanted| batch.id == wanted)
      })?;
      acknowledge(batch);
      batch.id.clone()
    };
    self.transition(&id, |_| {});
    self.get(&id)
  }

  /// Store `report` on `batch_id`: [`AnnotationBatchState::Verified`] when it passed,
  /// [`AnnotationBatchState::Acknowledged`] otherwise. Returns `true` if the batch was
  /// found.
  pub fn mark_verified(&self, batch_id: &str, report: VerifyReport) -> bool {
    self.transition(batch_id, |batch| {
      batch.state = if report.passed {
        AnnotationBatchState::Verified
      } else {
        AnnotationBatchState::Acknowledged
      };
      batch.last_verification = Some(report);
    })
  }

  /// Transition `batch_id` to [`AnnotationBatchState::Dismissed`].
  /// Returns `true` if the batch was found.
  pub fn dismiss(&self, batch_id: &str) -> bool {
    self.transition(batch_id, |batch| batch.state = AnnotationBatchState::Dismissed)
  }

  /// Remove all batches from the store.
  pub fn clear(&self) {
    let mut guard = write(&self.state.batches);
    guard.clear();
    drop(guard);
    self.mark_changed();
  }
}

fn has_unread(pin: &Annotation) -> bool {
  pin
    .thread
    .iter()
    .any(|message| message.role == MessageRole::Human && !message.delivered)
}

impl Drop for AnnotationStore {
  fn drop(&mut self) {
    if let Some(ref mut persistence) = self.persistence {
      persistence.finish();
    }
  }
}

// ── Discovery Descriptor Helpers ────────────────────────────────────────────

/// Canonical path to the active annotation browser discovery descriptor:
/// `<cache_dir>/ferridriver/annotate-active.json`.
#[must_use]
pub fn discovery_descriptor_path() -> PathBuf {
  dirs::cache_dir()
    .unwrap_or_else(std::env::temp_dir)
    .join("ferridriver")
    .join("annotate-active.json")
}

/// Validate that `ws_endpoint` is strictly a loopback `ws://` WebSocket URL
/// (`ws://127.0.0.1:...`, `ws://[::1]:...`, or `ws://localhost:...`) with no
/// embedded credentials.
#[must_use]
pub fn is_loopback_ws_endpoint(ws_endpoint: &str) -> bool {
  let Ok(parsed) = url::Url::parse(ws_endpoint) else {
    return false;
  };
  if parsed.scheme() != "ws" || !parsed.username().is_empty() || parsed.password().is_some() {
    return false;
  }
  if parsed.port().is_none() {
    return false;
  }
  match parsed.host() {
    Some(Host::Ipv4(ip)) => ip.is_loopback(),
    Some(Host::Ipv6(ip)) => ip.is_loopback(),
    Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
    None => false,
  }
}

/// Atomically write the runtime discovery descriptor (`temp` + `rename`) with
/// `0600` permissions on Unix so only the current user can read the CDP endpoint.
///
/// # Errors
///
/// Returns an error if `desc.ws_endpoint` is not a loopback `ws://` endpoint,
/// serialization fails, or writing/renaming the file fails.
pub fn write_discovery_descriptor(desc: &AnnotateDiscoveryDescriptor) -> Result<PathBuf> {
  let path = discovery_descriptor_path();
  write_discovery_descriptor_at(&path, desc)
}

fn write_discovery_descriptor_at(path: &Path, desc: &AnnotateDiscoveryDescriptor) -> Result<PathBuf> {
  if !is_loopback_ws_endpoint(&desc.ws_endpoint) {
    return Err(FerriError::invalid_argument(
      "ws_endpoint",
      "discovery descriptor endpoint must be a loopback ws:// URL (127.0.0.1, [::1], or localhost)",
    ));
  }

  let payload = serde_json::to_vec_pretty(desc)
    .map_err(|err| FerriError::backend(format!("failed to serialize discovery descriptor: {err}")))?;

  atomic_write_0600(path, "annotate-active", &payload)
}

pub(super) fn atomic_write_0600(path: &Path, tmp_prefix: &str, payload: &[u8]) -> Result<PathBuf> {
  let parent = path
    .parent()
    .ok_or_else(|| FerriError::backend("descriptor path has no parent directory"))?;
  std::fs::create_dir_all(parent)?;

  let nonce = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .ok()
    .map_or(0, |d| d.as_nanos());
  let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
  let tmp_name = format!(".{tmp_prefix}.{}.{nonce}.{seq}.tmp", std::process::id());
  let tmp_path = parent.join(tmp_name);

  let write_res = (|| -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
      use std::os::unix::fs::OpenOptionsExt as _;
      opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path)?;
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(payload)?;
    file.sync_all()?;
    Ok(())
  })();

  if let Err(err) = write_res {
    let _ = std::fs::remove_file(&tmp_path);
    return Err(err.into());
  }

  if let Err(err) = std::fs::rename(&tmp_path, path) {
    let _ = std::fs::remove_file(&tmp_path);
    return Err(err.into());
  }

  Ok(path.to_path_buf())
}

/// Read the active discovery descriptor if present, strictly loopback, and owned
/// by a still-live process. Automatically deletes stale descriptors whose PID is
/// no longer alive.
#[must_use]
pub fn read_live_discovery_descriptor() -> Option<AnnotateDiscoveryDescriptor> {
  let path = discovery_descriptor_path();
  read_live_discovery_descriptor_at(&path)
}

fn read_live_discovery_descriptor_at(path: &Path) -> Option<AnnotateDiscoveryDescriptor> {
  let bytes = std::fs::read(path).ok()?;
  let desc: AnnotateDiscoveryDescriptor = serde_json::from_slice(&bytes).ok()?;
  if !is_loopback_ws_endpoint(&desc.ws_endpoint) {
    return None;
  }
  if !pid_is_alive(desc.pid) {
    let _ = std::fs::remove_file(path);
    return None;
  }
  Some(desc)
}

/// Remove the discovery descriptor only when its recorded `pid` matches ours,
/// avoiding clobbering a newer `ferridriver annotate` session.
pub fn remove_discovery_descriptor(pid: u32) {
  let path = discovery_descriptor_path();
  remove_discovery_descriptor_at(&path, pid);
}

fn remove_discovery_descriptor_at(path: &Path, pid: u32) {
  let Ok(bytes) = std::fs::read(path) else {
    return;
  };
  let Ok(desc) = serde_json::from_slice::<AnnotateDiscoveryDescriptor>(&bytes) else {
    return;
  };
  if desc.pid == pid {
    let _ = std::fs::remove_file(path);
  }
}

// ── Event-Waiter Descriptor Helpers ─────────────────────────────────────────

/// Sanitize a session identifier into a safe filename component.
///
/// Retains ASCII `[a-zA-Z0-9_-]`, maps all other characters to `_`, and caps
/// the length at 64 characters to guarantee zero path traversal. Empty inputs
/// fall back to `"default"`.
#[must_use]
pub fn sanitize_session_filename(session: &str) -> String {
  let mut out = String::with_capacity(session.len().min(64));
  for ch in session.chars().take(64) {
    if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
      out.push(ch);
    } else {
      out.push('_');
    }
  }
  if out.is_empty() { "default".to_string() } else { out }
}

/// Canonical directory containing active loopback annotation event bridge
/// descriptors: `<cache_dir>/ferridriver/events`.
#[must_use]
pub fn event_descriptor_dir() -> PathBuf {
  dirs::cache_dir()
    .unwrap_or_else(std::env::temp_dir)
    .join("ferridriver")
    .join("events")
}

/// Canonical path to an annotation event bridge descriptor for `(pid, session)`:
/// `<cache_dir>/ferridriver/events/event-<pid>-<sanitized_session>.json`.
#[must_use]
pub fn event_descriptor_path(pid: u32, session: &str) -> PathBuf {
  event_descriptor_path_in(&event_descriptor_dir(), pid, session)
}

fn event_descriptor_path_in(dir: &Path, pid: u32, session: &str) -> PathBuf {
  let safe = sanitize_session_filename(session);
  dir.join(format!("event-{pid}-{safe}.json"))
}

/// Atomically write an [`AnnotateEventDescriptor`] (`temp` + `rename`) with
/// `0600` permissions on Unix under [`event_descriptor_dir`].
///
/// # Errors
///
/// Returns an error if `desc.port == 0`, `desc.token` is empty, serialization
/// fails, or writing/renaming the file fails.
pub fn write_event_descriptor(desc: &AnnotateEventDescriptor) -> Result<PathBuf> {
  let dir = event_descriptor_dir();
  write_event_descriptor_in(&dir, desc)
}

fn write_event_descriptor_in(dir: &Path, desc: &AnnotateEventDescriptor) -> Result<PathBuf> {
  if desc.port == 0 {
    return Err(FerriError::invalid_argument(
      "port",
      "event descriptor port must be non-zero",
    ));
  }
  if desc.token.is_empty() {
    return Err(FerriError::invalid_argument(
      "token",
      "event descriptor token must be non-empty",
    ));
  }

  let path = event_descriptor_path_in(dir, desc.pid, &desc.session);
  let payload = serde_json::to_vec_pretty(desc)
    .map_err(|err| FerriError::backend(format!("failed to serialize event descriptor: {err}")))?;
  atomic_write_0600(&path, "annotate-event", &payload)
}

/// Scan [`event_descriptor_dir`] for live event bridge descriptors, pruning any
/// stale dead-PID files along the way.
///
/// Filters by `session` when provided, validates `port > 0` and non-empty
/// `token`, and returns the matching descriptor with the newest `started_at_ms`.
#[must_use]
pub fn read_live_event_descriptor(session: Option<&str>) -> Option<AnnotateEventDescriptor> {
  let dir = event_descriptor_dir();
  read_live_event_descriptor_in(&dir, session)
}

fn read_live_event_descriptor_in(dir: &Path, session: Option<&str>) -> Option<AnnotateEventDescriptor> {
  let entries = std::fs::read_dir(dir).ok()?;
  let mut best: Option<AnnotateEventDescriptor> = None;

  for entry in entries.flatten() {
    let path = entry.path();
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
      continue;
    };
    if name.starts_with('.') || path.extension().and_then(|e| e.to_str()) != Some("json") {
      continue;
    }

    let Ok(bytes) = std::fs::read(&path) else {
      continue;
    };
    let Ok(desc) = serde_json::from_slice::<AnnotateEventDescriptor>(&bytes) else {
      continue;
    };

    if !pid_is_alive(desc.pid) {
      let _ = std::fs::remove_file(&path);
      continue;
    }

    if desc.port == 0 || desc.token.is_empty() {
      continue;
    }

    if let Some(wanted) = session
      && desc.session != wanted
    {
      continue;
    }

    if best.as_ref().is_none_or(|cur| desc.started_at_ms > cur.started_at_ms) {
      best = Some(desc);
    }
  }

  best
}

/// Remove the event descriptor for `(pid, session)` only when its recorded PID
/// matches `pid`.
pub fn remove_event_descriptor(pid: u32, session: &str) {
  let path = event_descriptor_path(pid, session);
  remove_event_descriptor_at(&path, pid);
}

fn remove_event_descriptor_at(path: &Path, pid: u32) {
  let Ok(bytes) = std::fs::read(path) else {
    return;
  };
  let Ok(desc) = serde_json::from_slice::<AnnotateEventDescriptor>(&bytes) else {
    return;
  };
  if desc.pid == pid {
    let _ = std::fs::remove_file(path);
  }
}

/// Remove all event descriptors under [`event_descriptor_dir`] owned by `pid`.
pub fn remove_all_event_descriptors_for_pid(pid: u32) {
  let dir = event_descriptor_dir();
  remove_all_event_descriptors_for_pid_in(&dir, pid);
}

fn remove_all_event_descriptors_for_pid_in(dir: &Path, pid: u32) {
  let Ok(entries) = std::fs::read_dir(dir) else {
    return;
  };
  for entry in entries.flatten() {
    let path = entry.path();
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
      continue;
    };
    if name.starts_with('.') || path.extension().and_then(|e| e.to_str()) != Some("json") {
      continue;
    }
    remove_event_descriptor_at(&path, pid);
  }
}

fn pid_is_alive(pid: u32) -> bool {
  if pid == 0 {
    return false;
  }
  #[cfg(unix)]
  {
    let Ok(raw) = i32::try_from(pid) else {
      return false;
    };
    let Some(pid) = rustix::process::Pid::from_raw(raw) else {
      return false;
    };
    matches!(
      rustix::process::test_kill_process(pid),
      Ok(()) | Err(rustix::io::Errno::PERM)
    )
  }
  #[cfg(not(unix))]
  {
    ferridriver_process::process_is_live(pid)
  }
}

fn acknowledge(batch: &mut AnnotationBatch) {
  batch.state = AnnotationBatchState::Acknowledged;
  for message in batch.pins.iter_mut().flat_map(|pin| &mut pin.thread) {
    message.delivered = true;
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::types::GuardrailReport;

  fn dummy_batch(id: String) -> AnnotationBatch {
    AnnotationBatch {
      id,
      state: AnnotationBatchState::Pending,
      url: "http://localhost:3000/".to_string(),
      title: "App".to_string(),
      viewport_width: 1280.0,
      viewport_height: 720.0,
      device_pixel_ratio: 1.0,
      prompt: None,
      pins: Vec::new(),
      before_clean_path: None,
      annotated_image_path: None,
      before_clean_uri: None,
      annotated_image_uri: None,
      tampered: false,
      created_at_ms: 1_700_000_000_000,
      console_error_baseline: 0,
      page_error_baseline: 0,
      last_verification: None,
    }
  }

  #[test]
  fn ring_buffer_caps_at_twenty_and_formats_ids() {
    let store = AnnotationStore::new();
    for i in 1..=25_u32 {
      let id = store.next_batch_id();
      assert_eq!(id, format!("ann_{i:02}"));
      store.push_batch(dummy_batch(id));
    }

    let listed = store.list();
    assert_eq!(listed.len(), MAX_BATCHES);
    assert_eq!(listed.first().map(|b| b.id.as_str()), Some("ann_06"));
    assert_eq!(listed.last().map(|b| b.id.as_str()), Some("ann_25"));
    assert!(store.get("ann_05").is_none());
    assert_eq!(store.latest().map(|b| b.id), Some("ann_25".to_string()));
    assert_eq!(store.pending_count(), 20);
  }

  fn pin(id: &str, number: u32) -> Annotation {
    serde_json::from_value(serde_json::json!({
      "id": id, "number": number, "kind": "element", "intent": "fix", "note": "n",
      "target": { "tag": "a", "rect": { "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0 } },
      "createdAtMs": super::super::now_ms(),
    }))
    .unwrap()
  }

  fn batch_now(id: &str, pins: Vec<Annotation>) -> AnnotationBatch {
    AnnotationBatch {
      created_at_ms: super::super::now_ms(),
      pins,
      ..dummy_batch(id.to_string())
    }
  }

  fn draft(id: &str, png: Option<PathBuf>) -> DraftPin {
    DraftPin {
      annotation: pin(id, 1),
      viewport: (800.0, 600.0),
      dpr: 1.0,
      scroll: (0.0, 0.0),
      png,
    }
  }

  #[test]
  fn a_restart_brings_back_batches_threads_and_unsent_pins() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saved").join("default.json");
    let redact: RedactFn = Arc::new(|value| {
      *value = serde_json::from_str(&value.to_string().replace("hunter2", "<redacted>")).unwrap();
    });
    let store = AnnotationStore::open(&path, Some(Arc::clone(&redact)));
    let id = store.next_batch_id();
    store.push_batch(batch_now(&id, vec![pin("p1", 1)]));
    store
      .post_message(
        &id,
        "1",
        MessageRole::Agent,
        "hunter2?",
        None,
        Some(PinStatus::Question),
      )
      .unwrap();
    let open = Arc::new(AtomicBool::new(false));
    store.set_drafts(7, Some(Arc::clone(&open)), vec![draft("d1", None)]);
    assert!(store.take_orphaned_drafts().is_empty(), "their page is still open");
    drop(store);
    assert!(!std::fs::read_to_string(&path).unwrap().contains("hunter2"));

    let store = AnnotationStore::open(&path, Some(redact));
    let restored = store.get(&id).unwrap();
    assert_eq!(restored.pins[0].status, PinStatus::Question);
    assert_eq!(restored.pins[0].thread[0].text, "<redacted>?");
    assert_eq!(store.next_batch_id(), "ann_02", "ids go on");
    let drafts: Vec<String> = store
      .take_orphaned_drafts()
      .into_iter()
      .map(|d| d.annotation.id)
      .collect();
    assert_eq!(drafts, ["d1"]);
  }

  #[test]
  fn a_second_process_neither_reads_nor_overwrites_the_first_ones_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("default.json");
    let first = AnnotationStore::open(&path, None);
    first.push_batch(batch_now("ann_01", Vec::new()));
    let second = AnnotationStore::open(&path, None);
    second.push_batch(batch_now("ann_09", Vec::new()));
    drop(second);
    drop(first);
    let ids: Vec<String> = AnnotationStore::open(&path, None)
      .list()
      .into_iter()
      .map(|b| b.id)
      .collect();
    assert_eq!(ids, ["ann_01"]);
  }

  #[test]
  fn a_child_being_spawned_does_not_keep_the_file_locked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("default.json");
    let store = AnnotationStore::open(&path, None);
    store.push_batch(batch_now("ann_01", Vec::new()));
    let inherited = store.persistence.as_ref().unwrap().lock_copy();
    drop(store);
    assert_eq!(AnnotationStore::open(&path, None).list().len(), 1);
    drop(inherited);
  }

  #[test]
  fn an_unreadable_file_is_kept_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("default.json");
    std::fs::write(&path, b"{ half a fi").unwrap();
    assert_eq!(AnnotationStore::open(&path, None).list(), []);
    let aside = std::fs::read_dir(dir.path())
      .unwrap()
      .flatten()
      .find(|entry| entry.file_name().to_string_lossy().contains("unreadable"))
      .unwrap();
    assert_eq!(std::fs::read(aside.path()).unwrap(), b"{ half a fi");
  }

  #[test]
  fn screenshots_go_with_the_unsent_pins_that_used_them() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("shared.png");
    std::fs::write(&png, b"png").unwrap();
    let store = AnnotationStore::new();
    store.set_drafts(
      1,
      None,
      vec![draft("a", Some(png.clone())), draft("b", Some(png.clone()))],
    );
    store.set_drafts(1, None, vec![draft("b", Some(png.clone()))]);
    assert!(png.exists());
    store.set_drafts(1, None, Vec::new());
    assert!(!png.exists());
  }

  #[test]
  fn what_a_window_leaves_reaches_one_server_once() {
    let dir = tempfile::tempdir().unwrap();
    let inbox = Inbox::at(dir.path().join("inbox"));
    let window = AnnotationStore::new();
    window.set_outbox(inbox.clone());
    inbox.leave_batch(&batch_now("ann_01", vec![pin("p", 1)])).unwrap();
    assert!(window.hand_over(vec![draft("d", None)]));

    let (server, other) = (AnnotationStore::new(), AnnotationStore::new());
    server.push_batch(batch_now(&server.next_batch_id(), Vec::new()));
    server.read_inbox(inbox.clone());
    other.read_inbox(inbox);
    server.collect_inbox();
    other.collect_inbox();
    let ids: Vec<String> = server.list().into_iter().map(|b| b.id).collect();
    assert_eq!(ids, ["ann_01", "ann_02"], "it gets an id of this server");
    assert_eq!(server.take_orphaned_drafts().len(), 1);
    assert!(other.list().is_empty() && other.take_orphaned_drafts().is_empty());
  }

  #[test]
  fn a_thread_goes_back_and_forth() {
    let store = AnnotationStore::new();
    store.push_batch(batch_now("ann_01", vec![pin("p1", 1), pin("p2", 2)]));
    let say = |pin: &str, role, status| store.post_message("ann_01", pin, role, "text", None, status);

    // Writing about a batch nobody read yet comes with the batch.
    say("p1", MessageRole::Human, None).unwrap();
    assert_eq!((store.unread_replies(), store.take_replies().len()), (0, 0));

    say("#2", MessageRole::Agent, Some(PinStatus::Resolved)).unwrap();
    assert_eq!(store.get("ann_01").unwrap().state, AnnotationBatchState::Acknowledged);
    let reopened = say("p2", MessageRole::Human, None).unwrap();
    assert_eq!(reopened.status, PinStatus::Open);
    let replies = store.take_replies();
    assert!(replies.iter().any(|reply| reply.pin.id == "p2"));
    assert_eq!(store.unread_replies(), 0);

    let unknown = say("9", MessageRole::Agent, None).unwrap_err().to_string();
    assert!(unknown.contains("#1, #2"), "{unknown}");
    assert!(
      store
        .post_message("ann_01", "1", MessageRole::Human, "  ", None, None)
        .is_err()
    );
    let long = "x".repeat(MAX_MESSAGE_CHARS + 1);
    assert!(
      store
        .post_message("ann_01", "1", MessageRole::Human, &long, None, None)
        .is_err()
    );
  }

  #[test]
  fn eviction_spares_batches_nobody_handled() {
    let store = AnnotationStore::new();
    for _ in 0..MAX_BATCHES {
      store.push_batch(dummy_batch(store.next_batch_id()));
    }
    store.mark_acknowledged("ann_03");
    store.push_batch(dummy_batch(store.next_batch_id()));
    assert!(store.get("ann_01").is_some());
    assert!(store.get("ann_03").is_none());
  }

  #[test]
  fn a_failed_verification_leaves_the_batch_open() {
    let store = AnnotationStore::new();
    store.push_batch(dummy_batch("ann_01".to_string()));
    let report = VerifyReport {
      batch_id: "ann_01".to_string(),
      passed: false,
      verified_at_ms: 0,
      pins: Vec::new(),
      guardrails: GuardrailReport::default(),
      before_after_path: None,
      before_after_uri: None,
      graduated: None,
    };
    store.mark_verified("ann_01", report.clone());
    assert_eq!(
      store.get("ann_01").map(|b| b.state),
      Some(AnnotationBatchState::Acknowledged)
    );

    store.mark_verified("ann_01", VerifyReport { passed: true, ..report });
    store.mark_acknowledged("ann_01");
    assert_eq!(
      store.get("ann_01").map(|b| b.state),
      Some(AnnotationBatchState::Verified)
    );
  }

  #[test]
  fn one_agent_giving_up_does_not_withdraw_anothers_request() {
    let store = AnnotationStore::new();
    let first = store.begin_collect(Some("Header?".to_string()));
    let second = store.begin_collect(None);
    assert_eq!(store.active_collect(), (true, Some("Header?".to_string())));
    assert!(store.end_collect(first));
    assert_eq!(store.active_collect(), (true, None));
    assert!(!store.end_collect(second));
    assert_eq!(store.active_collect(), (false, None));
  }

  #[test]
  fn batch_state_transitions_and_clear() {
    let store = AnnotationStore::new();
    let id1 = store.next_batch_id();
    let id2 = store.next_batch_id();
    store.push_batch(dummy_batch(id1.clone()));
    store.push_batch(dummy_batch(id2.clone()));

    assert_eq!(store.pending_count(), 2);
    assert!(store.mark_acknowledged(&id1));
    assert_eq!(
      store.get(&id1).map(|b| b.state),
      Some(AnnotationBatchState::Acknowledged)
    );
    assert_eq!(store.pending_count(), 1);

    let report = VerifyReport {
      batch_id: id1.clone(),
      passed: true,
      verified_at_ms: 1_700_000_001_000,
      pins: Vec::new(),
      guardrails: GuardrailReport::default(),
      before_after_path: None,
      before_after_uri: None,
      graduated: None,
    };
    assert!(store.mark_verified(&id1, report.clone()));
    let verified = store.get(&id1);
    assert_eq!(verified.as_ref().map(|b| b.state), Some(AnnotationBatchState::Verified));
    assert_eq!(verified.and_then(|b| b.last_verification), Some(report));

    assert!(store.dismiss(&id2));
    assert_eq!(store.get(&id2).map(|b| b.state), Some(AnnotationBatchState::Dismissed));
    assert_eq!(store.pending_count(), 0);
    assert!(!store.dismiss("ann_99"));

    store.clear();
    assert_eq!(store.list().len(), 0);
    assert!(store.latest().is_none());
  }

  #[test]
  fn loopback_endpoint_validation_rejects_remote_and_spoofed_hosts() {
    assert!(is_loopback_ws_endpoint("ws://127.0.0.1:9222/devtools/browser/abc"));
    assert!(is_loopback_ws_endpoint("ws://[::1]:9222/devtools/browser/abc"));
    assert!(is_loopback_ws_endpoint("ws://localhost:9222/devtools/browser/abc"));

    assert!(!is_loopback_ws_endpoint("wss://127.0.0.1:9222/devtools/browser/abc"));
    assert!(!is_loopback_ws_endpoint("http://127.0.0.1:9222/json/version"));
    assert!(!is_loopback_ws_endpoint("ws://0.0.0.0:9222/devtools/browser/abc"));
    assert!(!is_loopback_ws_endpoint("ws://192.168.1.5:9222/devtools/browser/abc"));
    assert!(!is_loopback_ws_endpoint(
      "ws://localhost.evil.com:9222/devtools/browser/abc"
    ));
    assert!(!is_loopback_ws_endpoint(
      "ws://127.0.0.1@evil.com:9222/devtools/browser/abc"
    ));
    assert!(!is_loopback_ws_endpoint("ws://localhost/devtools/browser/abc"));
  }

  #[test]
  fn discovery_descriptor_atomic_write_read_and_pid_guarded_remove() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("annotate-active.json");
    let our_pid = std::process::id();

    let desc = AnnotateDiscoveryDescriptor {
      ws_endpoint: "ws://127.0.0.1:9222/devtools/browser/test".to_string(),
      pid: our_pid,
      url: "http://localhost:3000".to_string(),
      started_at_ms: 1_700_000_000_000,
      inbox: None,
    };

    write_discovery_descriptor_at(&path, &desc)?;

    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      let mode = std::fs::metadata(&path)?.permissions().mode() & 0o777;
      assert_eq!(mode, 0o600);
    }

    assert_eq!(read_live_discovery_descriptor_at(&path), Some(desc.clone()));

    // Mismatched PID must not remove the descriptor.
    remove_discovery_descriptor_at(&path, our_pid.wrapping_add(1));
    assert!(path.exists());

    // Matching PID removes it cleanly.
    remove_discovery_descriptor_at(&path, our_pid);
    assert!(!path.exists());

    // Non-loopback descriptor is rejected on write.
    let bad = AnnotateDiscoveryDescriptor {
      ws_endpoint: "ws://10.0.0.5:9222/devtools/browser/test".to_string(),
      ..desc
    };
    assert!(write_discovery_descriptor_at(&path, &bad).is_err());

    // Non-loopback descriptor already on disk is ignored on read.
    let bad_json = serde_json::to_vec(&bad).map_err(|e| FerriError::backend(e.to_string()))?;
    std::fs::write(&path, bad_json)?;
    assert!(read_live_discovery_descriptor_at(&path).is_none());

    // Dead PID (0) is treated as stale and cleaned up on read.
    let stale = AnnotateDiscoveryDescriptor {
      ws_endpoint: "ws://127.0.0.1:9222/devtools/browser/stale".to_string(),
      pid: 0,
      url: "http://localhost:3000".to_string(),
      started_at_ms: 1_700_000_000_000,
      inbox: None,
    };
    write_discovery_descriptor_at(&path, &stale)?;
    assert!(read_live_discovery_descriptor_at(&path).is_none());
    assert!(!path.exists());
    Ok(())
  }

  #[test]
  fn latest_pending_returns_newest_pending_without_mutating_state() {
    let store = AnnotationStore::new();
    assert!(store.latest_pending().is_none());

    let id1 = store.next_batch_id();
    let id2 = store.next_batch_id();
    let id3 = store.next_batch_id();
    store.push_batch(dummy_batch(id1.clone()));
    store.push_batch(dummy_batch(id2.clone()));
    store.push_batch(dummy_batch(id3.clone()));

    assert_eq!(store.latest_pending().map(|b| b.id), Some(id3.clone()));
    // Pure read-only: calling again still sees id3 as Pending.
    assert_eq!(store.latest_pending().map(|b| b.id), Some(id3.clone()));
    assert_eq!(store.get(&id3).map(|b| b.state), Some(AnnotationBatchState::Pending));

    assert!(store.mark_acknowledged(&id3));
    assert_eq!(store.latest_pending().map(|b| b.id), Some(id2.clone()));

    assert!(store.dismiss(&id2));
    assert_eq!(store.latest_pending().map(|b| b.id), Some(id1.clone()));

    let report = VerifyReport {
      batch_id: id1.clone(),
      passed: true,
      verified_at_ms: 1_700_000_002_000,
      pins: Vec::new(),
      guardrails: GuardrailReport::default(),
      before_after_path: None,
      before_after_uri: None,
      graduated: None,
    };
    assert!(store.mark_verified(&id1, report));
    assert!(store.latest_pending().is_none());
  }

  #[test]
  fn sanitize_session_filename_prevents_traversal_and_caps_length() {
    assert_eq!(sanitize_session_filename("live:default"), "live_default");
    assert_eq!(sanitize_session_filename("my-session_01"), "my-session_01");
    assert_eq!(sanitize_session_filename(""), "default");

    let traversal = sanitize_session_filename("../../etc/passwd");
    assert_eq!(traversal, "______etc_passwd");
    assert!(!traversal.contains('/'));
    assert!(!traversal.contains('\\'));
    assert!(!traversal.contains(".."));

    let win_traversal = sanitize_session_filename("..\\..\\windows\\system32");
    assert!(!win_traversal.contains('\\'));
    assert!(!win_traversal.contains('.'));

    let long_input = "a".repeat(128);
    let sanitized_long = sanitize_session_filename(&long_input);
    assert_eq!(sanitized_long.len(), 64);
    assert_eq!(sanitized_long, "a".repeat(64));
  }

  #[test]
  fn event_descriptor_atomic_write_read_prune_and_remove() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let our_pid = std::process::id();

    let first = AnnotateEventDescriptor {
      pid: our_pid,
      session: "live:default".to_string(),
      port: 41_001,
      token: "tok_first".to_string(),
      started_at_ms: 1_700_000_000_000,
    };
    let first_path = write_event_descriptor_in(dir.path(), &first)?;
    assert_eq!(
      first_path.file_name().and_then(|n| n.to_str()),
      Some(format!("event-{our_pid}-live_default.json").as_str())
    );

    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt as _;
      let mode = std::fs::metadata(&first_path)?.permissions().mode() & 0o777;
      assert_eq!(mode, 0o600);
    }

    assert_eq!(
      read_live_event_descriptor_in(dir.path(), Some("live:default")),
      Some(first.clone())
    );
    assert!(read_live_event_descriptor_in(dir.path(), Some("other")).is_none());
    assert_eq!(read_live_event_descriptor_in(dir.path(), None), Some(first.clone()));

    // Write a newer descriptor for another session: unfiltered read picks the newest started_at_ms.
    let newer = AnnotateEventDescriptor {
      pid: our_pid,
      session: "work:checkout".to_string(),
      port: 41_002,
      token: "tok_newer".to_string(),
      started_at_ms: 1_700_000_010_000,
    };
    let newer_path = write_event_descriptor_in(dir.path(), &newer)?;
    assert_eq!(read_live_event_descriptor_in(dir.path(), None), Some(newer.clone()));
    assert_eq!(
      read_live_event_descriptor_in(dir.path(), Some("live:default")),
      Some(first.clone())
    );

    // Invalid port or empty token rejected on write.
    let zero_port = AnnotateEventDescriptor {
      port: 0,
      ..first.clone()
    };
    assert!(write_event_descriptor_in(dir.path(), &zero_port).is_err());
    let empty_token = AnnotateEventDescriptor {
      token: String::new(),
      ..first
    };
    assert!(write_event_descriptor_in(dir.path(), &empty_token).is_err());

    // Invalid descriptor already on disk is ignored on read.
    let invalid_disk_path = dir.path().join("event-invalid.json");
    let invalid_json = serde_json::to_vec(&zero_port).map_err(|e| FerriError::backend(e.to_string()))?;
    std::fs::write(&invalid_disk_path, invalid_json)?;
    assert_eq!(read_live_event_descriptor_in(dir.path(), None), Some(newer.clone()));

    // Dead PID (0) descriptor is automatically pruned during scan.
    let stale = AnnotateEventDescriptor {
      pid: 0,
      session: "stale:session".to_string(),
      port: 41_003,
      token: "tok_stale".to_string(),
      started_at_ms: 1_700_000_099_000,
    };
    let stale_path = write_event_descriptor_in(dir.path(), &stale)?;
    assert!(stale_path.exists());
    assert_eq!(read_live_event_descriptor_in(dir.path(), None), Some(newer));
    assert!(!stale_path.exists());

    // Mismatched PID does not remove the descriptor; matching PID removes it.
    remove_event_descriptor_at(&first_path, our_pid.wrapping_add(1));
    assert!(first_path.exists());
    remove_event_descriptor_at(&first_path, our_pid);
    assert!(!first_path.exists());
    assert!(newer_path.exists());

    // remove_all_event_descriptors_for_pid clears remaining descriptors for our PID only.
    let other_pid_desc = AnnotateEventDescriptor {
      pid: our_pid.wrapping_add(1),
      session: "other-proc".to_string(),
      port: 41_004,
      token: "tok_other".to_string(),
      started_at_ms: 1_700_000_020_000,
    };
    let other_path = write_event_descriptor_in(dir.path(), &other_pid_desc)?;
    remove_all_event_descriptors_for_pid_in(dir.path(), our_pid);
    assert!(!newer_path.exists());
    assert!(other_path.exists());

    Ok(())
  }
}
