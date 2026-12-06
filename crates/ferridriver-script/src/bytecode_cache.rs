//! Content-addressed, bounded LRU in-memory cache for compiled `QuickJS`
//! bytecode and prepared script payloads.
//!
//! Long-lived hosts (such as `ferridriver worker`) repeatedly run the same
//! TypeScript/JavaScript sources across scheduled jobs. Keying compiled bundles
//! by `SHA-256(runtime_tag || salt || source)` lets repeated runs skip rolldown
//! bundling and `QuickJS` parsing/compilation while bounding memory usage via
//! both an entry cap and a byte cap.

use std::fmt::Write as _;
use std::future::Future;
use std::sync::{Arc, Mutex};

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::bundle::CompiledBundle;
use crate::error::ScriptError;

/// Default maximum number of cached script entries.
pub const DEFAULT_MAX_ENTRIES: usize = 128;

/// Default maximum total payload size retained in memory (64 MiB).
pub const DEFAULT_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Default runtime/version tag folded into cache keys so bytecode compiled for
/// one crate version, target architecture, or endianness is never reused by an
/// incompatible build.
#[must_use]
pub fn default_runtime_tag() -> String {
  let endian = if cfg!(target_endian = "little") { "le" } else { "be" };
  format!(
    "ferridriver-script/{}/{}/{endian}",
    env!("CARGO_PKG_VERSION"),
    std::env::consts::ARCH
  )
}

/// Content-addressed SHA-256 cache key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScriptCacheKey([u8; 32]);

impl ScriptCacheKey {
  /// Compute a cache key from raw `source` bytes and a `runtime_tag`.
  #[must_use]
  pub fn compute(source: &[u8], runtime_tag: &str) -> Self {
    Self::compute_with_salt(source, runtime_tag, b"")
  }

  /// Compute a cache key from `source`, `runtime_tag`, and an additional
  /// caller-chosen `salt` (for example, module kind or bundler environment
  /// fingerprint).
  #[must_use]
  pub fn compute_with_salt(source: &[u8], runtime_tag: &str, salt: &[u8]) -> Self {
    let mut hasher = Sha256::new();
    let tag_bytes = runtime_tag.as_bytes();
    hasher.update((tag_bytes.len() as u64).to_le_bytes());
    hasher.update(tag_bytes);
    hasher.update((salt.len() as u64).to_le_bytes());
    hasher.update(salt);
    hasher.update((source.len() as u64).to_le_bytes());
    hasher.update(source);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Self(out)
  }

  /// Construct from an existing 32-byte digest.
  #[must_use]
  pub const fn from_bytes(bytes: [u8; 32]) -> Self {
    Self(bytes)
  }

  /// Raw 32-byte digest.
  #[must_use]
  pub const fn as_bytes(&self) -> &[u8; 32] {
    &self.0
  }

  /// Lowercase hex encoding of the 32-byte digest.
  #[must_use]
  pub fn to_hex(self) -> String {
    let mut out = String::with_capacity(64);
    for byte in self.0 {
      let _ = write!(out, "{byte:02x}");
    }
    out
  }
}

impl std::fmt::Debug for ScriptCacheKey {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_tuple("ScriptCacheKey").field(&self.to_hex()).finish()
  }
}

impl std::fmt::Display for ScriptCacheKey {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.to_hex())
  }
}

/// Compiled or prepared script payload retained in [`ScriptBytecodeCache`].
#[derive(Clone)]
pub enum CachedPayload {
  /// Bundled + compiled `QuickJS` ES module bytecode (and optional source map).
  Module(Arc<CompiledBundle>),
  /// Prepared plain-script JavaScript body.
  Script(Arc<str>),
  /// Raw precompiled bytecode bytes.
  Bytes(Arc<[u8]>),
}

impl CachedPayload {
  /// Approximate memory footprint of this payload in bytes.
  #[must_use]
  pub fn byte_len(&self) -> usize {
    match self {
      Self::Module(bundle) => bundle.bytecode.len() + bundle.module_name.len(),
      Self::Script(source) => source.len(),
      Self::Bytes(bytes) => bytes.len(),
    }
  }

  /// Unwrap the [`CompiledBundle`] if this entry is [`Self::Module`].
  #[must_use]
  pub fn as_module(&self) -> Option<&Arc<CompiledBundle>> {
    match self {
      Self::Module(bundle) => Some(bundle),
      _ => None,
    }
  }

  /// Unwrap the prepared script source if this entry is [`Self::Script`].
  #[must_use]
  pub fn as_script(&self) -> Option<&Arc<str>> {
    match self {
      Self::Script(source) => Some(source),
      _ => None,
    }
  }

  /// Unwrap raw bytes if this entry is [`Self::Bytes`].
  #[must_use]
  pub fn as_bytes(&self) -> Option<&Arc<[u8]>> {
    match self {
      Self::Bytes(bytes) => Some(bytes),
      _ => None,
    }
  }
}

impl std::fmt::Debug for CachedPayload {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Module(bundle) => f
        .debug_struct("Module")
        .field("module_name", &bundle.module_name)
        .field("bytecode_len", &bundle.bytecode.len())
        .finish(),
      Self::Script(source) => f.debug_struct("Script").field("len", &source.len()).finish(),
      Self::Bytes(bytes) => f.debug_struct("Bytes").field("len", &bytes.len()).finish(),
    }
  }
}

/// Capacity bounds for [`ScriptBytecodeCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BytecodeCacheConfig {
  /// Maximum number of entries retained before evicting least-recently-used entries.
  pub max_entries: usize,
  /// Maximum total payload bytes retained before evicting least-recently-used entries.
  pub max_bytes: usize,
}

impl Default for BytecodeCacheConfig {
  fn default() -> Self {
    Self {
      max_entries: DEFAULT_MAX_ENTRIES,
      max_bytes: DEFAULT_MAX_BYTES,
    }
  }
}

/// Point-in-time counters and occupancy of [`ScriptBytecodeCache`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BytecodeCacheStats {
  pub entries: usize,
  pub bytes: usize,
  pub hits: u64,
  pub misses: u64,
  pub evictions: u64,
}

struct LruNode {
  key: ScriptCacheKey,
  payload: CachedPayload,
  bytes: usize,
  prev: Option<usize>,
  next: Option<usize>,
}

struct LruState {
  config: BytecodeCacheConfig,
  index: FxHashMap<ScriptCacheKey, usize>,
  nodes: Vec<Option<LruNode>>,
  free_slots: Vec<usize>,
  head: Option<usize>,
  tail: Option<usize>,
  current_bytes: usize,
  hits: u64,
  misses: u64,
  evictions: u64,
}

impl LruState {
  fn new(config: BytecodeCacheConfig) -> Self {
    Self {
      config,
      index: FxHashMap::default(),
      nodes: Vec::new(),
      free_slots: Vec::new(),
      head: None,
      tail: None,
      current_bytes: 0,
      hits: 0,
      misses: 0,
      evictions: 0,
    }
  }

  fn detach(&mut self, slot: usize) {
    let (prev, next) = match self.nodes.get(slot).and_then(Option::as_ref) {
      Some(node) => (node.prev, node.next),
      None => return,
    };
    if let Some(p) = prev {
      if let Some(Some(p_node)) = self.nodes.get_mut(p) {
        p_node.next = next;
      }
    } else {
      self.head = next;
    }
    if let Some(n) = next {
      if let Some(Some(n_node)) = self.nodes.get_mut(n) {
        n_node.prev = prev;
      }
    } else {
      self.tail = prev;
    }
    if let Some(Some(node)) = self.nodes.get_mut(slot) {
      node.prev = None;
      node.next = None;
    }
  }

  fn push_front(&mut self, slot: usize) {
    let old_head = self.head;
    if let Some(Some(node)) = self.nodes.get_mut(slot) {
      node.prev = None;
      node.next = old_head;
    }
    if let Some(h) = old_head {
      if let Some(Some(h_node)) = self.nodes.get_mut(h) {
        h_node.prev = Some(slot);
      }
    } else {
      self.tail = Some(slot);
    }
    self.head = Some(slot);
  }

  fn move_to_front(&mut self, slot: usize) {
    if self.head == Some(slot) {
      return;
    }
    self.detach(slot);
    self.push_front(slot);
  }

  fn evict_tail(&mut self) -> bool {
    let Some(slot) = self.tail else {
      return false;
    };
    self.detach(slot);
    if let Some(node) = self.nodes.get_mut(slot).and_then(Option::take) {
      self.index.remove(&node.key);
      self.current_bytes = self.current_bytes.saturating_sub(node.bytes);
      self.free_slots.push(slot);
      self.evictions = self.evictions.saturating_add(1);
      true
    } else {
      false
    }
  }

  fn get(&mut self, key: &ScriptCacheKey) -> Option<CachedPayload> {
    if let Some(&slot) = self.index.get(key) {
      self.move_to_front(slot);
      self.hits = self.hits.saturating_add(1);
      self.nodes.get(slot).and_then(Option::as_ref).map(|n| n.payload.clone())
    } else {
      self.misses = self.misses.saturating_add(1);
      None
    }
  }

  fn insert(&mut self, key: ScriptCacheKey, payload: CachedPayload) {
    if self.config.max_entries == 0 || self.config.max_bytes == 0 {
      return;
    }
    let bytes = payload.byte_len();
    if bytes > self.config.max_bytes {
      return;
    }

    if let Some(&slot) = self.index.get(&key) {
      if let Some(Some(node)) = self.nodes.get_mut(slot) {
        self.current_bytes = self.current_bytes.saturating_sub(node.bytes);
        node.payload = payload;
        node.bytes = bytes;
        self.current_bytes = self.current_bytes.saturating_add(bytes);
      }
      self.move_to_front(slot);
      while self.current_bytes > self.config.max_bytes && self.index.len() > 1 {
        if !self.evict_tail() {
          break;
        }
      }
      return;
    }

    while self.index.len() >= self.config.max_entries
      || self.current_bytes.saturating_add(bytes) > self.config.max_bytes
    {
      if !self.evict_tail() {
        break;
      }
    }

    let node = LruNode {
      key,
      payload,
      bytes,
      prev: None,
      next: None,
    };
    let slot = if let Some(free) = self.free_slots.pop() {
      if let Some(entry) = self.nodes.get_mut(free) {
        *entry = Some(node);
      }
      free
    } else {
      let idx = self.nodes.len();
      self.nodes.push(Some(node));
      idx
    };
    self.index.insert(key, slot);
    self.current_bytes = self.current_bytes.saturating_add(bytes);
    self.push_front(slot);
  }

  fn remove(&mut self, key: &ScriptCacheKey) -> Option<CachedPayload> {
    let slot = self.index.remove(key)?;
    self.detach(slot);
    let node = self.nodes.get_mut(slot).and_then(Option::take)?;
    self.current_bytes = self.current_bytes.saturating_sub(node.bytes);
    self.free_slots.push(slot);
    Some(node.payload)
  }

  fn clear(&mut self) {
    self.index.clear();
    self.nodes.clear();
    self.free_slots.clear();
    self.head = None;
    self.tail = None;
    self.current_bytes = 0;
  }

  fn stats(&self) -> BytecodeCacheStats {
    BytecodeCacheStats {
      entries: self.index.len(),
      bytes: self.current_bytes,
      hits: self.hits,
      misses: self.misses,
      evictions: self.evictions,
    }
  }
}

/// Thread-safe, bounded LRU in-memory cache for compiled `QuickJS` bytecode
/// and prepared script payloads.
///
/// Cloning is cheap and shares the same cache state via `Arc`.
#[derive(Clone)]
pub struct ScriptBytecodeCache {
  inner: Arc<Mutex<LruState>>,
}

impl Default for ScriptBytecodeCache {
  fn default() -> Self {
    Self::new(BytecodeCacheConfig::default())
  }
}

impl ScriptBytecodeCache {
  /// Create a new bounded LRU cache with `config`.
  #[must_use]
  pub fn new(config: BytecodeCacheConfig) -> Self {
    Self {
      inner: Arc::new(Mutex::new(LruState::new(config))),
    }
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, LruState> {
    self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  /// Look up `key`, promoting it to most-recently-used on hit.
  #[must_use]
  pub fn get(&self, key: &ScriptCacheKey) -> Option<CachedPayload> {
    self.lock().get(key)
  }

  /// Insert or update `payload` under `key`, evicting least-recently-used
  /// entries if either the entry cap or byte budget would be exceeded.
  pub fn insert(&self, key: ScriptCacheKey, payload: CachedPayload) {
    self.lock().insert(key, payload);
  }

  /// Look up a cached [`CompiledBundle`] for `key`, or run `compile` on miss
  /// and store the compiled bundle in the cache.
  ///
  /// # Errors
  ///
  /// Forwards any [`ScriptError`] returned by `compile`.
  pub async fn get_or_compile_module<F, Fut>(
    &self,
    key: ScriptCacheKey,
    compile: F,
  ) -> Result<Arc<CompiledBundle>, ScriptError>
  where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<CompiledBundle, ScriptError>>,
  {
    if let Some(CachedPayload::Module(bundle)) = self.get(&key) {
      return Ok(bundle);
    }
    let compiled = Arc::new(compile().await?);
    self.insert(key, CachedPayload::Module(Arc::clone(&compiled)));
    Ok(compiled)
  }

  /// Look up a cached prepared plain script, or prepare it on miss and cache
  /// the result.
  pub fn get_or_insert_script<F>(&self, key: ScriptCacheKey, prepare: F) -> Arc<str>
  where
    F: FnOnce() -> String,
  {
    if let Some(CachedPayload::Script(script)) = self.get(&key) {
      return script;
    }
    let prepared: Arc<str> = Arc::from(prepare());
    self.insert(key, CachedPayload::Script(Arc::clone(&prepared)));
    prepared
  }

  /// Remove `key` if present, returning its cached payload.
  #[must_use]
  pub fn remove(&self, key: &ScriptCacheKey) -> Option<CachedPayload> {
    self.lock().remove(key)
  }

  /// Drop all cached entries while preserving cumulative hit/miss/eviction counters.
  pub fn clear(&self) {
    self.lock().clear();
  }

  /// Number of entries currently stored.
  #[must_use]
  pub fn len(&self) -> usize {
    self.lock().index.len()
  }

  /// Whether the cache has no stored entries.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.len() == 0
  }

  /// Total payload bytes currently stored.
  #[must_use]
  pub fn bytes(&self) -> usize {
    self.lock().current_bytes
  }

  /// Snapshot of occupancy and cumulative hit/miss/eviction counters.
  #[must_use]
  pub fn stats(&self) -> BytecodeCacheStats {
    self.lock().stats()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::atomic::{AtomicUsize, Ordering};

  #[test]
  fn cache_key_is_deterministic_and_sensitive_to_source_tag_and_salt() {
    let k1 = ScriptCacheKey::compute(b"export default 1;", "v1");
    let k2 = ScriptCacheKey::compute(b"export default 1;", "v1");
    let k_diff_src = ScriptCacheKey::compute(b"export default 2;", "v1");
    let k_diff_tag = ScriptCacheKey::compute(b"export default 1;", "v2");
    let k_diff_salt = ScriptCacheKey::compute_with_salt(b"export default 1;", "v1", b"ts");

    assert_eq!(k1, k2);
    assert_eq!(k1.to_hex().len(), 64);
    assert_ne!(k1, k_diff_src);
    assert_ne!(k1, k_diff_tag);
    assert_ne!(k1, k_diff_salt);
    assert_ne!(default_runtime_tag(), "");
  }

  #[test]
  fn hit_miss_and_lru_eviction_by_entry_cap() {
    let cache = ScriptBytecodeCache::new(BytecodeCacheConfig {
      max_entries: 2,
      max_bytes: 1024,
    });
    let k1 = ScriptCacheKey::compute(b"a", "v1");
    let k2 = ScriptCacheKey::compute(b"b", "v1");
    let k3 = ScriptCacheKey::compute(b"c", "v1");

    assert!(cache.get(&k1).is_none());
    cache.insert(k1, CachedPayload::Bytes(Arc::from(&b"1111"[..])));
    cache.insert(k2, CachedPayload::Bytes(Arc::from(&b"2222"[..])));

    // Access k1 so k2 becomes least-recently-used.
    assert_eq!(
      cache.get(&k1).and_then(|p| p.as_bytes().cloned()).as_deref(),
      Some(&b"1111"[..])
    );

    // Inserting k3 must evict k2, keeping k1 and k3.
    cache.insert(k3, CachedPayload::Bytes(Arc::from(&b"3333"[..])));
    assert_eq!(cache.len(), 2);
    assert!(cache.get(&k2).is_none());
    assert!(cache.get(&k1).is_some());
    assert!(cache.get(&k3).is_some());

    let stats = cache.stats();
    assert_eq!(stats.entries, 2);
    assert_eq!(stats.bytes, 8);
    assert_eq!(stats.hits, 3);
    assert_eq!(stats.misses, 2);
    assert_eq!(stats.evictions, 1);
  }

  #[test]
  fn evicts_by_byte_budget_and_skips_oversized_entries() {
    let cache = ScriptBytecodeCache::new(BytecodeCacheConfig {
      max_entries: 10,
      max_bytes: 10,
    });
    let k1 = ScriptCacheKey::compute(b"one", "v1");
    let k2 = ScriptCacheKey::compute(b"two", "v1");
    let k3 = ScriptCacheKey::compute(b"three", "v1");
    let k_big = ScriptCacheKey::compute(b"big", "v1");

    cache.insert(k1, CachedPayload::Bytes(Arc::from(&b"12345"[..])));
    cache.insert(k2, CachedPayload::Bytes(Arc::from(&b"67890"[..])));
    assert_eq!(cache.bytes(), 10);

    // Inserting 6 bytes must evict k1 (5 bytes) and k2 (5 bytes) so total <= 10.
    cache.insert(k3, CachedPayload::Bytes(Arc::from(&b"abcdef"[..])));
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.bytes(), 6);
    assert_eq!(cache.stats().evictions, 2);

    // Oversized entry (> max_bytes) is ignored without evicting existing entries.
    cache.insert(k_big, CachedPayload::Bytes(Arc::from(&b"0123456789a"[..])));
    assert_eq!(cache.len(), 1);
    assert!(cache.get(&k3).is_some());
    assert!(cache.get(&k_big).is_none());
  }

  #[test]
  fn updating_existing_key_and_remove_and_clear_update_accounting() {
    let cache = ScriptBytecodeCache::default();
    let k1 = ScriptCacheKey::compute(b"script", "v1");

    cache.insert(k1, CachedPayload::Script(Arc::from("abcd")));
    assert_eq!(cache.bytes(), 4);
    cache.insert(k1, CachedPayload::Script(Arc::from("abcdefgh")));
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.bytes(), 8);
    assert_eq!(
      cache.get(&k1).and_then(|p| p.as_script().cloned()).as_deref(),
      Some("abcdefgh")
    );

    let removed = cache.remove(&k1);
    assert!(removed.is_some());
    assert!(cache.is_empty());
    assert_eq!(cache.bytes(), 0);

    cache.insert(k1, CachedPayload::Script(Arc::from("xyz")));
    cache.clear();
    assert!(cache.is_empty());
    assert_eq!(cache.bytes(), 0);
  }

  #[tokio::test]
  async fn get_or_compile_module_caches_compiled_quickjs_bytecode() {
    let cache = ScriptBytecodeCache::default();
    let source = "export default 40 + 2;";
    let key = ScriptCacheKey::compute(source.as_bytes(), &default_runtime_tag());
    let compiles = Arc::new(AtomicUsize::new(0));

    let compiles_first = Arc::clone(&compiles);
    let first = cache
      .get_or_compile_module(key, || async move {
        compiles_first.fetch_add(1, Ordering::SeqCst);
        crate::bundle::compile_bundled_source(source, "cached.js", None).await
      })
      .await
      .unwrap();

    let compiles_second = Arc::clone(&compiles);
    let second = cache
      .get_or_compile_module(key, || async move {
        compiles_second.fetch_add(1, Ordering::SeqCst);
        crate::bundle::compile_bundled_source(source, "cached.js", None).await
      })
      .await
      .unwrap();

    assert_eq!(
      compiles.load(Ordering::SeqCst),
      1,
      "second run must reuse cached bytecode"
    );
    assert_eq!(first.bytecode.as_ref(), second.bytecode.as_ref());
    let stats = cache.stats();
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.misses, 1);
    assert_eq!(stats.entries, 1);
    assert!(stats.bytes > 0);
  }
}
