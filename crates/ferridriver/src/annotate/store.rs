//! Bounded per-session annotation batch store and loopback-only runtime
//! discovery descriptor helpers for the `ferridriver annotate` <-> MCP bridge.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use url::Host;

use crate::error::{FerriError, Result};

use super::types::{AnnotateDiscoveryDescriptor, AnnotationBatch, AnnotationBatchState, VerifyReport};

/// Maximum number of [`AnnotationBatch`] entries retained per session.
pub const MAX_BATCHES: usize = 20;

/// Thread-safe bounded ring buffer storing up to [`MAX_BATCHES`] (20)
/// [`AnnotationBatch`]es per session.
#[derive(Debug)]
pub struct AnnotationStore {
  batches: RwLock<VecDeque<AnnotationBatch>>,
  next_seq: AtomicU64,
}

impl Default for AnnotationStore {
  fn default() -> Self {
    Self::new()
  }
}

impl AnnotationStore {
  /// Create an empty [`AnnotationStore`].
  #[must_use]
  pub fn new() -> Self {
    Self {
      batches: RwLock::new(VecDeque::with_capacity(MAX_BATCHES)),
      next_seq: AtomicU64::new(1),
    }
  }

  /// Allocate the next monotonic batch identifier (`"ann_01"`, `"ann_02"`, ...).
  #[must_use]
  pub fn next_batch_id(&self) -> String {
    let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
    format!("ann_{seq:02}")
  }

  /// Push a new [`AnnotationBatch`], evicting the oldest entry if the ring
  /// buffer exceeds [`MAX_BATCHES`].
  pub fn push_batch(&self, batch: AnnotationBatch) {
    let mut guard = self.batches.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.len() >= MAX_BATCHES {
      let overflow = guard.len() - MAX_BATCHES + 1;
      for _ in 0..overflow {
        guard.pop_front();
      }
    }
    guard.push_back(batch);
  }

  /// Return the most recently pushed [`AnnotationBatch`], if any.
  #[must_use]
  pub fn latest(&self) -> Option<AnnotationBatch> {
    let guard = self.batches.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.back().cloned()
  }

  /// Look up a batch by its `id`.
  #[must_use]
  pub fn get(&self, batch_id: &str) -> Option<AnnotationBatch> {
    let guard = self.batches.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.iter().find(|b| b.id == batch_id).cloned()
  }

  /// List all retained batches in chronological order (oldest first).
  #[must_use]
  pub fn list(&self) -> Vec<AnnotationBatch> {
    let guard = self.batches.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.iter().cloned().collect()
  }

  /// Number of batches currently in [`AnnotationBatchState::Pending`].
  #[must_use]
  pub fn pending_count(&self) -> usize {
    let guard = self.batches.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
      .iter()
      .filter(|b| b.state == AnnotationBatchState::Pending)
      .count()
  }

  /// Transition `batch_id` to [`AnnotationBatchState::Acknowledged`].
  /// Returns `true` if the batch was found.
  pub fn mark_acknowledged(&self, batch_id: &str) -> bool {
    let mut guard = self.batches.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(batch) = guard.iter_mut().find(|b| b.id == batch_id) {
      batch.state = AnnotationBatchState::Acknowledged;
      true
    } else {
      false
    }
  }

  /// Transition `batch_id` to [`AnnotationBatchState::Verified`] and store its
  /// [`VerifyReport`]. Returns `true` if the batch was found.
  pub fn mark_verified(&self, batch_id: &str, report: VerifyReport) -> bool {
    let mut guard = self.batches.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(batch) = guard.iter_mut().find(|b| b.id == batch_id) {
      batch.state = AnnotationBatchState::Verified;
      batch.last_verification = Some(report);
      true
    } else {
      false
    }
  }

  /// Transition `batch_id` to [`AnnotationBatchState::Dismissed`].
  /// Returns `true` if the batch was found.
  pub fn dismiss(&self, batch_id: &str) -> bool {
    let mut guard = self.batches.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(batch) = guard.iter_mut().find(|b| b.id == batch_id) {
      batch.state = AnnotationBatchState::Dismissed;
      true
    } else {
      false
    }
  }

  /// Remove all batches from the store.
  pub fn clear(&self) {
    let mut guard = self.batches.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.clear();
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

  let parent = path
    .parent()
    .ok_or_else(|| FerriError::backend("discovery descriptor path has no parent directory"))?;
  std::fs::create_dir_all(parent)?;

  let payload = serde_json::to_vec_pretty(desc)
    .map_err(|err| FerriError::backend(format!("failed to serialize discovery descriptor: {err}")))?;

  let nonce = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .ok()
    .map_or(0, |d| d.as_nanos());
  let tmp_name = format!(".annotate-active.{}.{nonce}.tmp", std::process::id());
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
    file.write_all(&payload)?;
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

#[cfg(test)]
mod tests {
  use super::*;
  use crate::annotate::types::GuardrailReport;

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
    };
    write_discovery_descriptor_at(&path, &stale)?;
    assert!(read_live_discovery_descriptor_at(&path).is_none());
    assert!(!path.exists());
    Ok(())
  }
}
