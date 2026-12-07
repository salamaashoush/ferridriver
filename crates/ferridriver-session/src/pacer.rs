//! Adaptive screencast pacing, quality hysteresis, and live view coordination.
//!
//! Coordinates backpressure between a streaming [`crate::protocol::SCREENCAST_VERB`]
//! task and client-side [`crate::protocol::SCREENCAST_ACK_VERB`] /
//! [`crate::protocol::SCREENCAST_RESIZE_VERB`] control commands arriving on
//! sibling connections.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustc_hash::FxHashMap;
use tokio::sync::{Notify, watch};

use crate::protocol::{QualityTier, ScreencastRequest, ScreencastResizeRequest};

/// Default JPEG quality in the uncongested (`Normal`) adaptive tier.
pub const SCREENCAST_QUALITY_NORMAL: u8 = 72;
/// Default JPEG quality in the congested (`Low`) adaptive tier.
pub const SCREENCAST_QUALITY_LOW: u8 = 52;
/// Default JPEG quality for legacy non-adaptive screencast requests.
pub const SCREENCAST_QUALITY_LEGACY_DEFAULT: u8 = 80;
/// Consecutive congested frames (`in_flight >= 2`) before stepping quality down.
pub const CONGESTION_DROP_STREAK: u32 = 4;
/// Consecutive smooth frames (`in_flight < 2`) before stepping quality back up.
pub const CONGESTION_RECOVER_STREAK: u32 = 12;
/// Minimum cooldown between adaptive quality tier switches to prevent flapping.
pub const QUALITY_SWITCH_COOLDOWN: Duration = Duration::from_secs(2);
/// Debounce window for active-to-active resize restarts.
pub const RESIZE_DEBOUNCE: Duration = Duration::from_millis(120);
/// Idle delay after the last live frame before capturing a lossless PNG settle frame.
pub const SETTLE_DELAY: Duration = Duration::from_millis(220);
/// Maximum encoded PNG payload size for a progressive settle frame (2 MiB).
pub const MAX_SETTLE_PNG_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound waiting for a client `screencast.ack` under backpressure so
/// streaming can never deadlock.
pub const ACK_PACING_TIMEOUT: Duration = Duration::from_millis(50);

/// Result of recording a newly produced screencast frame on [`FramePacer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProducedFrame {
  /// Monotonic 1-based sequence number assigned to this frame.
  pub seq: u64,
  /// Frames currently in flight (`produced - acked`).
  pub in_flight: u64,
  /// Active quality tier after evaluating hysteresis.
  pub tier: QualityTier,
  /// `true` when this frame triggered a transition between quality tiers.
  pub tier_changed: bool,
}

#[derive(Debug)]
struct Hysteresis {
  congested_streak: u32,
  smooth_streak: u32,
  tier: QualityTier,
  last_switch: Option<Instant>,
}

impl Default for Hysteresis {
  fn default() -> Self {
    Self {
      congested_streak: 0,
      smooth_streak: 0,
      tier: QualityTier::Normal,
      last_switch: None,
    }
  }
}

/// Congestion-aware screencast pacer with quality-tier hysteresis and cooldown.
#[derive(Default)]
pub struct FramePacer {
  produced: AtomicU64,
  acked: AtomicU64,
  hysteresis: Mutex<Hysteresis>,
  notify: Notify,
}

impl std::fmt::Debug for FramePacer {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("FramePacer")
      .field("produced", &self.produced())
      .field("acked", &self.acked())
      .field("tier", &self.quality_tier())
      .finish()
  }
}

impl FramePacer {
  /// Create a new pacer in [`QualityTier::Normal`] with zero in-flight frames.
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  /// Highest frame sequence number produced so far.
  #[must_use]
  pub fn produced(&self) -> u64 {
    self.produced.load(Ordering::Acquire)
  }

  /// Highest frame sequence number acknowledged by the client so far.
  #[must_use]
  pub fn acked(&self) -> u64 {
    self.acked.load(Ordering::Acquire)
  }

  /// Number of frames produced but not yet acknowledged (`produced - acked`).
  #[must_use]
  pub fn in_flight(&self) -> u64 {
    self.produced().saturating_sub(self.acked())
  }

  /// Record a newly produced frame at the current wall-clock time.
  #[must_use]
  pub fn on_produced(&self) -> ProducedFrame {
    self.on_produced_at(Instant::now())
  }

  /// Record a newly produced frame at an explicit `now` timestamp, updating
  /// congestion hysteresis while enforcing [`QUALITY_SWITCH_COOLDOWN`].
  #[must_use]
  pub fn on_produced_at(&self, now: Instant) -> ProducedFrame {
    let seq = self.produced.fetch_add(1, Ordering::AcqRel) + 1;
    let acked = self.acked.load(Ordering::Acquire);
    let in_flight = seq.saturating_sub(acked);

    let mut state = self.hysteresis.lock().unwrap_or_else(PoisonError::into_inner);
    let cooldown_ok = state
      .last_switch
      .is_none_or(|prev| now.saturating_duration_since(prev) >= QUALITY_SWITCH_COOLDOWN);

    let mut tier_changed = false;
    if in_flight >= 2 {
      state.smooth_streak = 0;
      state.congested_streak = state.congested_streak.saturating_add(1);
      if state.tier == QualityTier::Normal && state.congested_streak >= CONGESTION_DROP_STREAK && cooldown_ok {
        state.tier = QualityTier::Low;
        state.last_switch = Some(now);
        state.congested_streak = 0;
        tier_changed = true;
      }
    } else {
      state.congested_streak = 0;
      state.smooth_streak = state.smooth_streak.saturating_add(1);
      if state.tier == QualityTier::Low && state.smooth_streak >= CONGESTION_RECOVER_STREAK && cooldown_ok {
        state.tier = QualityTier::Normal;
        state.last_switch = Some(now);
        state.smooth_streak = 0;
        tier_changed = true;
      }
    }

    ProducedFrame {
      seq,
      in_flight,
      tier: state.tier,
      tier_changed,
    }
  }

  /// Mark all frames up to `seq` as flushed by the client and wake any task
  /// waiting in [`Self::wait_for_pacing`].
  pub fn mark_acked(&self, seq: u64) {
    self.acked.fetch_max(seq, Ordering::Release);
    self.notify.notify_waiters();
  }

  /// Whether the client link is currently backpressured (`in_flight >= 2`) or
  /// operating in sustained congestion ([`QualityTier::Low`]).
  #[must_use]
  pub fn is_congested(&self) -> bool {
    self.in_flight() >= 2 || self.quality_tier() == QualityTier::Low
  }

  /// Current adaptive quality tier.
  #[must_use]
  pub fn quality_tier(&self) -> QualityTier {
    self.hysteresis.lock().unwrap_or_else(PoisonError::into_inner).tier
  }

  /// Resolve the JPEG quality for the current tier given configured normal and
  /// congested tier qualities.
  #[must_use]
  pub fn quality(&self, normal: u8, low: u8) -> u8 {
    match self.quality_tier() {
      QualityTier::Normal => normal,
      QualityTier::Low => low,
    }
  }

  /// Recover back to [`QualityTier::Normal`] during idle periods once
  /// in-flight frames have drained (`in_flight < 2`) and
  /// [`QUALITY_SWITCH_COOLDOWN`] has elapsed. Returns `true` if the tier
  /// changed.
  #[must_use]
  pub fn recover_if_uncongested(&self) -> bool {
    self.recover_if_uncongested_at(Instant::now())
  }

  /// Deterministic variant of [`Self::recover_if_uncongested`] using an
  /// explicit `now` timestamp.
  #[must_use]
  pub fn recover_if_uncongested_at(&self, now: Instant) -> bool {
    if self.in_flight() >= 2 {
      return false;
    }
    let mut state = self.hysteresis.lock().unwrap_or_else(PoisonError::into_inner);
    if state.tier != QualityTier::Low {
      return false;
    }
    let cooldown_ok = state
      .last_switch
      .is_none_or(|prev| now.saturating_duration_since(prev) >= QUALITY_SWITCH_COOLDOWN);
    if !cooldown_ok {
      return false;
    }
    state.tier = QualityTier::Normal;
    state.last_switch = Some(now);
    state.congested_streak = 0;
    state.smooth_streak = 0;
    true
  }

  /// Wait up to `max_wait` for in-flight frames to drop below 2. Returns
  /// immediately when not backpressured or when `max_wait` is zero.
  pub async fn wait_for_pacing(&self, max_wait: Duration) {
    if self.in_flight() < 2 || max_wait.is_zero() {
      return;
    }
    let deadline = tokio::time::Instant::now() + max_wait;
    while self.in_flight() >= 2 {
      let notified = self.notify.notified();
      if self.in_flight() < 2 {
        return;
      }
      if tokio::time::timeout_at(deadline, notified).await.is_err() {
        return;
      }
    }
  }

  /// Clear in-flight backpressure and reset hysteresis state to
  /// [`QualityTier::Normal`].
  pub fn reset(&self) {
    let produced = self.produced.load(Ordering::Acquire);
    self.acked.fetch_max(produced, Ordering::Release);
    let mut state = self.hysteresis.lock().unwrap_or_else(PoisonError::into_inner);
    *state = Hysteresis::default();
    drop(state);
    self.notify.notify_waiters();
  }
}

/// Desired screencast viewport target and pause state for a running stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreencastView {
  pub max_width: Option<u32>,
  pub max_height: Option<u32>,
  pub quality: Option<u8>,
  pub paused: bool,
}

impl ScreencastView {
  /// Build initial view state from a [`ScreencastRequest`].
  #[must_use]
  pub const fn from_request(req: &ScreencastRequest) -> Self {
    let paused = matches!(req.max_width, Some(0)) || matches!(req.max_height, Some(0));
    Self {
      max_width: match req.max_width {
        Some(0) => None,
        other => other,
      },
      max_height: match req.max_height {
        Some(0) => None,
        other => other,
      },
      quality: req.quality,
      paused,
    }
  }

  /// Apply a [`ScreencastResizeRequest`] update. `0x0` (or `paused: true`)
  /// pauses emission while keeping the stream subscribed.
  pub fn apply_resize(&mut self, resize: ScreencastResizeRequest) {
    if resize.is_paused() {
      self.paused = true;
      if let Some(q) = resize.quality {
        self.quality = Some(q);
      }
      return;
    }
    self.paused = false;
    self.max_width = Some(resize.max_width);
    self.max_height = Some(resize.max_height);
    if let Some(q) = resize.quality {
      self.quality = Some(q);
    }
  }
}

/// Control handle shared between a running `screencast` task and sibling
/// `screencast.ack` / `screencast.resize` commands.
pub(crate) struct ScreencastControl {
  pub pacer: Arc<FramePacer>,
  view: watch::Sender<ScreencastView>,
}

impl ScreencastControl {
  fn new(initial: ScreencastView) -> (Arc<Self>, watch::Receiver<ScreencastView>) {
    let (view, rx) = watch::channel(initial);
    (
      Arc::new(Self {
        pacer: Arc::new(FramePacer::new()),
        view,
      }),
      rx,
    )
  }

  fn apply_resize(&self, resize: ScreencastResizeRequest) {
    self.view.send_modify(|v| v.apply_resize(resize));
    if resize.is_paused() {
      self.pacer.reset();
    }
  }
}

#[derive(Default)]
struct ContextScreencasts {
  active: FxHashMap<u64, Arc<ScreencastControl>>,
  latest_resize: Option<ScreencastResizeRequest>,
}

/// Per-context registry of active screencast streams on a dispatcher.
#[derive(Default)]
pub(crate) struct Screencasts {
  next_id: AtomicU64,
  by_context: Mutex<FxHashMap<String, ContextScreencasts>>,
}

/// RAII guard removing a screencast stream from [`Screencasts`] on drop.
pub(crate) struct ScreencastGuard<'a> {
  registry: &'a Screencasts,
  key: String,
  id: u64,
  pub pacer: Arc<FramePacer>,
}

impl Drop for ScreencastGuard<'_> {
  fn drop(&mut self) {
    let mut table = self.registry.by_context.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(ctx) = table.get_mut(&self.key) {
      ctx.active.remove(&self.id);
      if ctx.active.is_empty() && ctx.latest_resize.is_none() {
        table.remove(&self.key);
      }
    }
  }
}

impl Screencasts {
  /// Register a new screencast stream for `key`, seeding it with any pending
  /// resize already sent for that context.
  pub(crate) fn register(
    &self,
    key: &str,
    request: &ScreencastRequest,
  ) -> (ScreencastGuard<'_>, watch::Receiver<ScreencastView>) {
    let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let mut initial = ScreencastView::from_request(request);

    let mut table = self.by_context.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = table.entry(key.to_string()).or_default();
    if let Some(pending) = entry.latest_resize {
      initial.apply_resize(pending);
    }
    let (control, view_rx) = ScreencastControl::new(initial);
    let pacer = Arc::clone(&control.pacer);
    entry.active.insert(id, control);
    drop(table);

    let guard = ScreencastGuard {
      registry: self,
      key: key.to_string(),
      id,
      pacer,
    };
    (guard, view_rx)
  }

  /// Acknowledge frames up to `seq` on every active screencast for `key`.
  pub(crate) fn ack(&self, key: &str, seq: u64) {
    let controls: Vec<Arc<ScreencastControl>> = {
      let table = self.by_context.lock().unwrap_or_else(PoisonError::into_inner);
      table
        .get(key)
        .map_or_default(|ctx| ctx.active.values().cloned().collect())
    };
    for control in controls {
      control.pacer.mark_acked(seq);
    }
  }

  /// Apply a resize/pause update to every active screencast for `key` and
  /// remember it for a stream that starts shortly after.
  pub(crate) fn resize(&self, key: &str, resize: ScreencastResizeRequest) {
    let controls: Vec<Arc<ScreencastControl>> = {
      let mut table = self.by_context.lock().unwrap_or_else(PoisonError::into_inner);
      let entry = table.entry(key.to_string()).or_default();
      entry.latest_resize = Some(resize);
      entry.active.values().cloned().collect()
    };
    for control in controls {
      control.apply_resize(resize);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn drops_to_low_quality_after_four_consecutive_congested_frames() {
    let pacer = FramePacer::new();
    let t0 = Instant::now();

    // Frame 1: in_flight = 1 (smooth).
    let f1 = pacer.on_produced_at(t0);
    assert_eq!(f1.seq, 1);
    assert_eq!(f1.in_flight, 1);
    assert_eq!(f1.tier, QualityTier::Normal);
    assert!(!f1.tier_changed);

    // Frames 2..=4: in_flight = 2, 3, 4 (3 congested frames — not yet at streak 4).
    for expected_seq in 2..=4 {
      let f = pacer.on_produced_at(t0);
      assert_eq!(f.seq, expected_seq);
      assert_eq!(f.tier, QualityTier::Normal);
      assert!(!f.tier_changed);
    }

    // Frame 5: 4th consecutive congested frame -> transitions to Low.
    let f5 = pacer.on_produced_at(t0);
    assert_eq!(f5.seq, 5);
    assert_eq!(f5.tier, QualityTier::Low);
    assert!(f5.tier_changed);
    assert_eq!(
      pacer.quality(SCREENCAST_QUALITY_NORMAL, SCREENCAST_QUALITY_LOW),
      SCREENCAST_QUALITY_LOW
    );
    assert!(pacer.is_congested());
  }

  #[test]
  fn recovery_requires_twelve_smooth_frames_and_two_second_cooldown() {
    let pacer = FramePacer::new();
    let t0 = Instant::now();

    // Drive into Low tier at t0.
    for _ in 0..5 {
      let _ = pacer.on_produced_at(t0);
    }
    assert_eq!(pacer.quality_tier(), QualityTier::Low);

    // Ack everything so subsequent frames are smooth (in_flight == 1).
    let mut seq = pacer.produced();
    pacer.mark_acked(seq);

    // Produce 12 smooth frames within cooldown (< 2s) -> must stay Low!
    let t_early = t0 + Duration::from_millis(1500);
    for _ in 0..CONGESTION_RECOVER_STREAK {
      let f = pacer.on_produced_at(t_early);
      seq = f.seq;
      pacer.mark_acked(seq);
      assert_eq!(f.tier, QualityTier::Low);
      assert!(!f.tier_changed);
    }

    // Once cooldown (>= 2s) elapses, next smooth frame recovers to Normal.
    let t_after = t0 + QUALITY_SWITCH_COOLDOWN;
    let recovered = pacer.on_produced_at(t_after);
    assert_eq!(recovered.tier, QualityTier::Normal);
    assert!(recovered.tier_changed);
    assert_eq!(
      pacer.quality(SCREENCAST_QUALITY_NORMAL, SCREENCAST_QUALITY_LOW),
      SCREENCAST_QUALITY_NORMAL
    );
    pacer.mark_acked(recovered.seq);

    // Immediate congestion right after recovery is held off by cooldown!
    let t_flap = t_after + Duration::from_millis(500);
    for _ in 0..6 {
      let f = pacer.on_produced_at(t_flap);
      assert_eq!(f.tier, QualityTier::Normal);
      assert!(!f.tier_changed);
    }

    // After another 2s cooldown, sustained congestion drops again.
    let dropped_again = pacer.on_produced_at(t_after + QUALITY_SWITCH_COOLDOWN);
    assert_eq!(dropped_again.tier, QualityTier::Low);
    assert!(dropped_again.tier_changed);
  }

  #[test]
  fn single_smooth_frame_resets_congested_streak() {
    let pacer = FramePacer::new();
    let t0 = Instant::now();

    // 1 smooth + 3 congested frames.
    for _ in 0..4 {
      let _ = pacer.on_produced_at(t0);
    }
    assert_eq!(pacer.quality_tier(), QualityTier::Normal);

    // Ack all frames -> next frame is smooth and clears congested streak.
    pacer.mark_acked(pacer.produced());
    let smooth = pacer.on_produced_at(t0);
    assert_eq!(smooth.in_flight, 1);
    assert_eq!(smooth.tier, QualityTier::Normal);

    // Need a full 4 new congested frames (frames 6, 7, 8, 9 -> in_flight 2, 3, 4, 5).
    for _ in 0..3 {
      let f = pacer.on_produced_at(t0);
      assert_eq!(f.tier, QualityTier::Normal);
    }
    let fourth = pacer.on_produced_at(t0);
    assert_eq!(fourth.tier, QualityTier::Low);
    assert!(fourth.tier_changed);
  }

  #[test]
  fn idle_recovery_respects_in_flight_and_cooldown() {
    let pacer = FramePacer::new();
    let t0 = Instant::now();
    for _ in 0..5 {
      let _ = pacer.on_produced_at(t0);
    }
    assert_eq!(pacer.quality_tier(), QualityTier::Low);

    // Still congested (in_flight >= 2) even after cooldown -> no recovery.
    assert!(!pacer.recover_if_uncongested_at(t0 + QUALITY_SWITCH_COOLDOWN));

    // Drained, but before cooldown -> no recovery.
    pacer.mark_acked(pacer.produced());
    assert!(!pacer.recover_if_uncongested_at(t0 + Duration::from_secs(1)));

    // Drained and past cooldown -> recovers to Normal.
    assert!(pacer.recover_if_uncongested_at(t0 + QUALITY_SWITCH_COOLDOWN));
    assert_eq!(pacer.quality_tier(), QualityTier::Normal);
  }

  #[tokio::test]
  async fn wait_for_pacing_wakes_immediately_on_ack_and_bounds_wait() {
    let pacer = Arc::new(FramePacer::new());
    let _ = pacer.on_produced();
    let _ = pacer.on_produced();
    assert_eq!(pacer.in_flight(), 2);

    // Times out cleanly when no ack arrives.
    let start = Instant::now();
    pacer.wait_for_pacing(Duration::from_millis(15)).await;
    assert!(start.elapsed() >= Duration::from_millis(10));

    // Wakes promptly when an ack arrives from another task.
    let pacer_ack = Arc::clone(&pacer);
    tokio::spawn(async move {
      tokio::time::sleep(Duration::from_millis(5)).await;
      pacer_ack.mark_acked(2);
    });
    let start = Instant::now();
    pacer.wait_for_pacing(Duration::from_secs(2)).await;
    assert!(start.elapsed() < Duration::from_millis(250));
    assert_eq!(pacer.in_flight(), 0);
  }

  #[test]
  fn zero_by_zero_resize_pauses_and_resumes_keeping_stream_subscribed() {
    let registry = Screencasts::default();
    let req = ScreencastRequest {
      max_width: Some(1280),
      max_height: Some(720),
      quality: Some(72),
      adaptive: true,
      ..ScreencastRequest::default()
    };
    let (guard, view_rx) = registry.register("inst:default", &req);
    assert!(!view_rx.borrow().paused);
    assert_eq!(view_rx.borrow().max_width, Some(1280));

    // Simulate congestion, then pause via 0x0 resize.
    for _ in 0..5 {
      let _ = guard.pacer.on_produced();
    }
    assert_eq!(guard.pacer.quality_tier(), QualityTier::Low);

    registry.resize(
      "inst:default",
      ScreencastResizeRequest {
        max_width: 0,
        max_height: 0,
        quality: None,
        paused: false,
      },
    );
    assert!(view_rx.borrow().paused);
    // Pausing clears stale congestion so resume starts fresh.
    assert_eq!(guard.pacer.quality_tier(), QualityTier::Normal);
    assert_eq!(guard.pacer.in_flight(), 0);

    // Resume with new dimensions.
    registry.resize(
      "inst:default",
      ScreencastResizeRequest {
        max_width: 1920,
        max_height: 1080,
        quality: Some(68),
        paused: false,
      },
    );
    let view = *view_rx.borrow();
    assert!(!view.paused);
    assert_eq!(view.max_width, Some(1920));
    assert_eq!(view.max_height, Some(1080));
    assert_eq!(view.quality, Some(68));

    // Ack propagates through registry.
    let f = guard.pacer.on_produced();
    registry.ack("inst:default", f.seq);
    assert_eq!(guard.pacer.in_flight(), 0);
  }
}
