//! SSRF-safe source-map engine and workspace path canonicalizer.
//!
//! Provides [`SourceMapCache`] backed by [`sourcemap::DecodedMap`] (`sourcemap` v9),
//! keyed by both CDP `scriptId` (for `webpack-internal:///`, Vite `?t=` HMR churn,
//! and Turbopack `[project]/`) and normalized asset URL, with strict SSRF/DoS
//! hardening and symlink-safe workspace path canonicalization.

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rustc_hash::FxHashMap;
use sourcemap::{DecodedMap, SourceMap};
use url::Url;

use ferridriver::navigation_policy::NavigationPolicy;

/// Maximum raw length of an inline `data:` source-map URL checked BEFORE decoding (14 MiB).
pub const MAX_INLINE_DATA_URL_BYTES: usize = 14 * 1024 * 1024;

/// Maximum decoded / post-decompression source-map payload size (10 MiB).
pub const MAX_DECODED_SOURCEMAP_BYTES: usize = 10 * 1024 * 1024;

/// Default maximum number of cached parsed source maps in [`SourceMapCache`].
pub const DEFAULT_MAX_CACHE_ENTRIES: usize = 64;

/// Default maximum estimated parsed memory budget in [`SourceMapCache`] (64 MiB).
pub const DEFAULT_MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;

/// HTTP fetch timeout for same-origin external `.map` fetches.
const HTTP_FETCH_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a failed source-map load is remembered, so one missing map costs one request per
/// element rather than one per CSS rule, while a restarted dev server is picked up again.
const FAILED_LOAD_TTL: Duration = Duration::from_secs(30);

/// Maximum remembered failed loads.
const MAX_FAILED_LOADS: usize = 1_024;

/// Largest workspace file read to follow a line through edits.
const MAX_COMPARED_SOURCE_BYTES: u64 = 2 * 1024 * 1024;

/// Directories dev servers build into. A file in one is output, never the source to edit.
const BUILD_DIRECTORIES: &[&str] = &[".next", ".nuxt", ".svelte-kit", ".angular", ".turbo"];

/// Sensitive file or directory names that must never be exposed as verified workspace files.
const SENSITIVE_COMPONENTS: &[&str] = &[".git", ".ssh", ".npmrc", ".aws", ".gnupg", ".netrc", ".pypirc"];

/// Volatile HMR / cache-busting query parameter names stripped when normalizing asset URLs.
const VOLATILE_QUERY_PARAMS: &[&str] = &["t", "v", "ts", "import", "direct", "html-proxy"];

/// Errors returned by [`SourceMapCache`] and source-map loading helpers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceMapError {
  /// The source-map URL violated scheme, origin, or syntax rules.
  #[error("source-map URL rejected: {0}")]
  RejectedUrl(String),
  /// The source-map URL was blocked by the active [`NavigationPolicy`].
  #[error("source-map URL blocked by navigation policy: {0}")]
  PolicyBlocked(String),
  /// The inline `data:` URL or fetched response exceeded size budgets.
  #[error("source-map payload exceeded size limit: {0}")]
  TooLarge(String),
  /// Failed to decode an inline `data:` URL payload.
  #[error("invalid inline source-map data URL: {0}")]
  InvalidDataUrl(String),
  /// Failed to fetch an external same-origin source map over HTTP(S).
  #[error("source-map HTTP fetch failed: {0}")]
  HttpFetch(String),
  /// Failed to parse the JSON source map payload.
  #[error("invalid source-map JSON: {0}")]
  InvalidSourceMap(String),
  /// The source URL is already symbolicated (e.g., RSC / Turbopack) and should not be fetched.
  #[error("source URL is already symbolicated: {0}")]
  AlreadySymbolicated(String),
  /// The same load failed moments ago.
  #[error("source map failed to load moments ago: {0}")]
  RecentlyFailed(String),
}

/// Cache key identifying a loaded source map by CDP script/stylesheet ID or normalized URL.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SourceMapKey {
  /// Identity of one exact script or stylesheet version (resilient against virtual URLs).
  ScriptId(String),
  /// Normalized script/stylesheet asset URL.
  AssetUrl(String),
}

/// A resolved original source location mapped from a generated script or stylesheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLocation {
  /// Verified workspace-relative path (canonicalized strictly inside workspace root).
  pub workspace_file: Option<String>,
  /// Raw source URL / path (untrusted page metadata; never read blindly).
  pub untrusted_source_url: String,
  /// 1-based original line number.
  pub line: u32,
  /// 1-based original column number.
  pub column: u32,
  /// Original identifier / function name from the source-map token, if present.
  pub name: Option<String>,
}

struct CacheSlot {
  map: DecodedMap,
  /// URL the map's relative `sources` resolve against.
  base_url: Option<String>,
  estimated_bytes: usize,
  last_used: u64,
  keys: Vec<SourceMapKey>,
}

/// SSRF-hardened, memory-bounded LRU cache of parsed source maps.
pub struct SourceMapCache {
  slots: FxHashMap<u64, CacheSlot>,
  failed: FxHashMap<String, Instant>,
  index: FxHashMap<SourceMapKey, u64>,
  next_slot_id: u64,
  clock: u64,
  total_bytes: usize,
  max_entries: usize,
  max_bytes: usize,
  navigation_policy: Option<NavigationPolicy>,
}

fn shared_http_client() -> Option<&'static reqwest::Client> {
  static CLIENT: std::sync::OnceLock<Option<reqwest::Client>> = std::sync::OnceLock::new();
  CLIENT
    .get_or_init(|| {
      reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_FETCH_TIMEOUT)
        .build()
        .ok()
    })
    .as_ref()
}

impl Default for SourceMapCache {
  fn default() -> Self {
    Self::new()
  }
}

impl std::fmt::Debug for SourceMapCache {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("SourceMapCache")
      .field("entries", &self.slots.len())
      .field("total_bytes", &self.total_bytes)
      .field("max_entries", &self.max_entries)
      .field("max_bytes", &self.max_bytes)
      .finish_non_exhaustive()
  }
}

impl SourceMapCache {
  /// Create a new [`SourceMapCache`] with the default limits (64 entries, 64 MiB).
  #[must_use]
  pub fn new() -> Self {
    Self::with_limits(DEFAULT_MAX_CACHE_ENTRIES, DEFAULT_MAX_CACHE_BYTES)
  }

  /// Create a new [`SourceMapCache`] with custom LRU entry and byte-budget limits.
  #[must_use]
  pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
    Self {
      slots: FxHashMap::default(),
      failed: FxHashMap::default(),
      index: FxHashMap::default(),
      next_slot_id: 1,
      clock: 0,
      total_bytes: 0,
      max_entries,
      max_bytes,
      navigation_policy: None,
    }
  }

  /// Attach an optional [`NavigationPolicy`] enforced on every external HTTP(S) fetch.
  #[must_use]
  pub fn with_navigation_policy(mut self, policy: NavigationPolicy) -> Self {
    self.navigation_policy = Some(policy);
    self
  }

  /// Replace or clear the active [`NavigationPolicy`].
  pub fn set_navigation_policy(&mut self, policy: Option<NavigationPolicy>) {
    self.navigation_policy = policy;
  }

  /// Number of unique parsed source maps currently retained in cache.
  #[must_use]
  pub fn len(&self) -> usize {
    self.slots.len()
  }

  /// Returns `true` when no source maps are cached.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.slots.is_empty()
  }

  /// Estimated parsed memory usage across cached source maps in bytes.
  #[must_use]
  pub fn estimated_bytes(&self) -> usize {
    self.total_bytes
  }

  /// Clear all cached source maps and reset the byte counter.
  pub fn clear(&mut self) {
    self.slots.clear();
    self.index.clear();
    self.failed.clear();
    self.total_bytes = 0;
  }

  /// Returns `true` if a source map is already cached. A `script_id` names one exact version of
  /// the asset, so when it is given the URL, which outlives HMR updates and is shared by every
  /// inline `<style>` of a document, is not consulted.
  #[must_use]
  pub fn has_key(&self, script_id: Option<&str>, asset_url: Option<&str>) -> bool {
    self.find_slot_id(script_id, asset_url).is_some()
  }

  /// Decode and insert an inline `data:` source-map URL into the cache.
  ///
  /// # Errors
  ///
  /// Returns [`SourceMapError`] if the `data:` URL exceeds size limits, fails decoding,
  /// or does not contain a valid source map.
  pub fn insert_inline_data_url(
    &mut self,
    script_id: Option<&str>,
    asset_url: Option<&str>,
    data_url: &str,
  ) -> Result<(), SourceMapError> {
    let bytes = decode_inline_data_url(data_url)?;
    self.insert_bytes(script_id, asset_url, &bytes)
  }

  /// Parse and insert raw source-map JSON bytes into the cache under `script_id` and/or `asset_url`.
  ///
  /// # Errors
  ///
  /// Returns [`SourceMapError`] if `raw_bytes` exceeds [`MAX_DECODED_SOURCEMAP_BYTES`]
  /// or fails `sourcemap` parsing.
  pub fn insert_bytes(
    &mut self,
    script_id: Option<&str>,
    asset_url: Option<&str>,
    raw_bytes: &[u8],
  ) -> Result<(), SourceMapError> {
    self.insert_bytes_with_base(script_id, asset_url, asset_url, raw_bytes)
  }

  fn insert_bytes_with_base(
    &mut self,
    script_id: Option<&str>,
    asset_url: Option<&str>,
    base_url: Option<&str>,
    raw_bytes: &[u8],
  ) -> Result<(), SourceMapError> {
    if raw_bytes.len() > MAX_DECODED_SOURCEMAP_BYTES {
      return Err(SourceMapError::TooLarge(format!(
        "decoded source map ({} bytes) exceeds limit ({MAX_DECODED_SOURCEMAP_BYTES} bytes)",
        raw_bytes.len()
      )));
    }

    let decoded = sourcemap::decode_slice(raw_bytes).map_err(|e| SourceMapError::InvalidSourceMap(e.to_string()))?;

    let estimated_bytes = estimate_parsed_bytes(raw_bytes.len(), &decoded);
    if estimated_bytes > self.max_bytes {
      return Err(SourceMapError::TooLarge(format!(
        "parsed source map (~{estimated_bytes} bytes) exceeds cache budget ({} bytes)",
        self.max_bytes
      )));
    }
    self.insert_decoded(script_id, asset_url, base_url, decoded, estimated_bytes);
    Ok(())
  }

  /// Load a source map for an asset, supporting both inline `data:` URLs and strictly
  /// same-origin HTTP(S) fetches (zero redirects, 2s timeout, 10 MiB streaming cap).
  ///
  /// Synthetic already-symbolicated parent URLs (such as `rsc://React/Server/` or
  /// `turbopack:///[project]/`) are never fetched over HTTP.
  ///
  /// # Errors
  ///
  /// Returns [`SourceMapError`] if the URL is rejected, blocked by policy, too large,
  /// fails to fetch, or fails to parse.
  pub async fn load_for_asset(
    &mut self,
    script_id: Option<&str>,
    parent_url: &str,
    source_map_url: &str,
  ) -> Result<(), SourceMapError> {
    let trimmed_map = source_map_url.trim();
    if trimmed_map.is_empty() {
      return Err(SourceMapError::RejectedUrl("empty sourceMappingURL".to_owned()));
    }

    if self.has_key(script_id, Some(parent_url)) {
      return Ok(());
    }

    let failure_key = script_id
      .map(str::trim)
      .filter(|id| !id.is_empty())
      .unwrap_or(parent_url)
      .to_owned();
    if self
      .failed
      .get(&failure_key)
      .is_some_and(|at| at.elapsed() < FAILED_LOAD_TTL)
    {
      return Err(SourceMapError::RecentlyFailed(failure_key));
    }

    let result = self.load_uncached(script_id, parent_url, trimmed_map).await;
    if result.is_err() {
      if self.failed.len() >= MAX_FAILED_LOADS {
        self.failed.clear();
      }
      self.failed.insert(failure_key, Instant::now());
    }
    result
  }

  async fn load_uncached(
    &mut self,
    script_id: Option<&str>,
    parent_url: &str,
    trimmed_map: &str,
  ) -> Result<(), SourceMapError> {
    // Inline data: URLs are allowed regardless of parent scheme (e.g., webpack-internal:///).
    if is_data_url(trimmed_map) {
      return self.insert_inline_data_url(script_id, Some(parent_url), trimmed_map);
    }

    // Already-symbolicated synthetic paths never trigger HTTP fetches.
    if is_already_symbolicated_source(parent_url) || is_already_symbolicated_source(trimmed_map) {
      return Err(SourceMapError::AlreadySymbolicated(parent_url.trim().to_owned()));
    }

    let resolved_url = validate_same_origin_sourcemap_url(parent_url, trimmed_map)?;

    if let Some(ref policy) = self.navigation_policy {
      policy
        .check_url_async(resolved_url.as_str())
        .await
        .map_err(|blocked| SourceMapError::PolicyBlocked(blocked.reason))?;
    }

    let bytes = Self::fetch_http_bounded(resolved_url.as_str()).await?;
    self.insert_bytes_with_base(script_id, Some(parent_url), Some(resolved_url.as_str()), &bytes)
  }

  /// Look up a 0-based `(line0, col0)` generated position (as reported by CDP `Debugger` / `CSS`)
  /// and return a 1-based [`ResolvedLocation`].
  #[must_use]
  pub fn lookup_0based(
    &mut self,
    script_id: Option<&str>,
    asset_url: Option<&str>,
    line0: u32,
    col0: u32,
    workspace_root: Option<&Path>,
  ) -> Option<ResolvedLocation> {
    let slot_id = self.find_slot_id(script_id, asset_url)?;
    self.clock = self.clock.saturating_add(1);
    let now = self.clock;
    let slot = self.slots.get_mut(&slot_id)?;
    slot.last_used = now;

    let token = find_token(&slot.map, line0, col0)?;
    resolved_location(&token, slot.base_url.as_deref(), workspace_root)
  }

  /// Like [`Self::lookup_0based`] for where a function starts. Compilers often map its body but
  /// not the line declaring it, so the first mapping just below will do.
  #[must_use]
  pub(crate) fn lookup_function_0based(
    &mut self,
    script_id: &str,
    line0: u32,
    col0: u32,
    workspace_root: Option<&Path>,
  ) -> Option<ResolvedLocation> {
    let hit = self.lookup_0based(Some(script_id), None, line0, col0, workspace_root);
    hit.or_else(|| {
      (1..=2)
        .find_map(|below| self.lookup_0based(Some(script_id), None, line0.saturating_add(below), 0, workspace_root))
    })
  }

  /// Look up a 1-based `(line1, col1)` generated position (as reported by JS Error stack frames)
  /// and return a 1-based [`ResolvedLocation`].
  #[must_use]
  pub fn lookup_1based(
    &mut self,
    script_id: Option<&str>,
    asset_url: Option<&str>,
    line1: u32,
    col1: u32,
    workspace_root: Option<&Path>,
  ) -> Option<ResolvedLocation> {
    self.lookup_0based(
      script_id,
      asset_url,
      line1.saturating_sub(1),
      col1.saturating_sub(1),
      workspace_root,
    )
  }

  fn insert_decoded(
    &mut self,
    script_id: Option<&str>,
    asset_url: Option<&str>,
    base_url: Option<&str>,
    decoded: DecodedMap,
    estimated_bytes: usize,
  ) {
    let mut keys = Vec::new();
    if let Some(id) = script_id.map(str::trim).filter(|s| !s.is_empty()) {
      keys.push(SourceMapKey::ScriptId(id.to_owned()));
    }
    if let Some(url) = asset_url.map(normalize_asset_url).filter(|s| !s.is_empty()) {
      keys.push(SourceMapKey::AssetUrl(url));
    }
    if keys.is_empty() || self.max_entries == 0 {
      return;
    }

    // Detach any existing mappings for these keys so stale slots can be reclaimed.
    for key in &keys {
      if let Some(old_slot_id) = self.index.remove(key) {
        self.detach_key_from_slot(old_slot_id, key);
      }
    }

    // Make room under BOTH entry count and byte budget limits.
    self.evict_to_fit(1, estimated_bytes);

    let slot_id = self.next_slot_id;
    self.next_slot_id = self.next_slot_id.saturating_add(1);
    self.clock = self.clock.saturating_add(1);

    for key in &keys {
      self.index.insert(key.clone(), slot_id);
    }
    self.total_bytes = self.total_bytes.saturating_add(estimated_bytes);
    self.slots.insert(
      slot_id,
      CacheSlot {
        map: decoded,
        base_url: base_url.map(str::to_owned),
        estimated_bytes,
        last_used: self.clock,
        keys,
      },
    );
  }

  fn detach_key_from_slot(&mut self, slot_id: u64, key: &SourceMapKey) {
    let remove_slot = if let Some(slot) = self.slots.get_mut(&slot_id) {
      slot.keys.retain(|k| k != key);
      slot.keys.is_empty()
    } else {
      false
    };
    if remove_slot && let Some(removed) = self.slots.remove(&slot_id) {
      self.total_bytes = self.total_bytes.saturating_sub(removed.estimated_bytes);
    }
  }

  fn evict_to_fit(&mut self, needed_entries: usize, needed_bytes: usize) {
    while !self.slots.is_empty()
      && (self.slots.len().saturating_add(needed_entries) > self.max_entries
        || self.total_bytes.saturating_add(needed_bytes) > self.max_bytes)
    {
      let Some((&lru_id, _)) = self.slots.iter().min_by_key(|(_, slot)| slot.last_used) else {
        break;
      };
      if let Some(evicted) = self.slots.remove(&lru_id) {
        self.total_bytes = self.total_bytes.saturating_sub(evicted.estimated_bytes);
        for key in evicted.keys {
          if self.index.get(&key) == Some(&lru_id) {
            self.index.remove(&key);
          }
        }
      }
    }
  }

  fn find_slot_id(&self, script_id: Option<&str>, asset_url: Option<&str>) -> Option<u64> {
    if let Some(id) = script_id.map(str::trim).filter(|s| !s.is_empty()) {
      return self.index.get(&SourceMapKey::ScriptId(id.to_owned())).copied();
    }
    if let Some(url) = asset_url.map(normalize_asset_url).filter(|s| !s.is_empty())
      && let Some(&slot_id) = self.index.get(&SourceMapKey::AssetUrl(url))
    {
      return Some(slot_id);
    }
    None
  }

  /// Boxed, so that a caller's future is not made of the HTTP client's,
  /// which alone takes most of what rustc follows to tell that it is `Send`.
  fn fetch_http_bounded(url: &str) -> futures::future::BoxFuture<'_, Result<Vec<u8>, SourceMapError>> {
    Box::pin(async move {
      let client =
        shared_http_client().ok_or_else(|| SourceMapError::HttpFetch("failed to initialize HTTP client".to_owned()))?;

      let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| SourceMapError::HttpFetch(e.to_string()))?;

      let status = resp.status();
      if !status.is_success() {
        return Err(SourceMapError::HttpFetch(format!(
          "non-success HTTP status {status} (redirects are disabled)"
        )));
      }

      if let Some(content_len) = resp.content_length()
        && content_len > u64::try_from(MAX_DECODED_SOURCEMAP_BYTES).unwrap_or(u64::MAX)
      {
        return Err(SourceMapError::TooLarge(format!(
          "Content-Length ({content_len} bytes) exceeds limit ({MAX_DECODED_SOURCEMAP_BYTES} bytes)"
        )));
      }

      let mut body = Vec::new();
      while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| SourceMapError::HttpFetch(e.to_string()))?
      {
        if body.len().saturating_add(chunk.len()) > MAX_DECODED_SOURCEMAP_BYTES {
          return Err(SourceMapError::TooLarge(format!(
            "streamed source-map body exceeded post-decompression limit ({MAX_DECODED_SOURCEMAP_BYTES} bytes)"
          )));
        }
        body.extend_from_slice(&chunk);
      }
      Ok(body)
    })
  }
}

fn resolved_location(
  token: &sourcemap::Token<'_>,
  base_url: Option<&str>,
  workspace_root: Option<&Path>,
) -> Option<ResolvedLocation> {
  let (workspace_file, untrusted_source_url) = resolve_map_source(token.get_source()?, base_url, workspace_root);
  let mapped_line = token.get_src_line().saturating_add(1);
  let line = workspace_root
    .zip(workspace_file.as_deref())
    .zip(token.get_source_view())
    .and_then(|((root, file), compiled)| current_line(&root.join(file), compiled.source(), mapped_line))
    .unwrap_or(mapped_line);
  Some(ResolvedLocation {
    workspace_file,
    untrusted_source_url,
    line,
    column: token.get_src_col().saturating_add(1),
    name: token.get_name().map(str::to_owned),
  })
}

/// Where line `line1` of `compiled`, the source as it was when the page's code was built, is in the
/// file now. A page keeps running code older than the file: after a hot update React elements still
/// carry the stack of their first render, and an agent edits before the page follows.
fn current_line(path: &Path, compiled: &str, line1: u32) -> Option<u32> {
  if std::fs::metadata(path).ok()?.len() > MAX_COMPARED_SOURCE_BYTES {
    return None;
  }
  realign_line(compiled, &std::fs::read_to_string(path).ok()?, line1)
}

fn realign_line(old: &str, new: &str, line1: u32) -> Option<u32> {
  let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
  let index = usize::try_from(line1).ok()?.checked_sub(1)?;
  let wanted = old.get(index)?.trim();
  let same_start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
  if index < same_start {
    return Some(line1);
  }
  let same_end = old
    .iter()
    .skip(same_start)
    .rev()
    .zip(new.iter().skip(same_start).rev())
    .take_while(|(a, b)| a == b)
    .count();
  let moved = if index >= old.len() - same_end {
    index + new.len() - old.len()
  } else {
    // Inside the edited part, the line that reads most like it.
    let shared = |line: &str| {
      let line = line.trim();
      let ends = |a: &mut dyn Iterator<Item = char>, b: &mut dyn Iterator<Item = char>| {
        a.zip(b).take_while(|(x, y)| x == y).count()
      };
      ends(&mut wanted.chars(), &mut line.chars()) + ends(&mut wanted.chars().rev(), &mut line.chars().rev())
    };
    let (best, _) = new
      .iter()
      .enumerate()
      .take(new.len() - same_end)
      .skip(same_start)
      .map(|(at, line)| (at, shared(line)))
      .filter(|(_, score)| *score > 0)
      .max_by_key(|(at, score)| (*score, std::cmp::Reverse(at.abs_diff(index))))?;
    best
  };
  u32::try_from(moved + 1).ok()
}

/// The mapping covering generated position `(line, col)`: the last one at or before `col` on that
/// line, else the first one on it. A line with no mapping has no original position.
///
/// Used instead of [`DecodedMap::lookup_token`], which answers from an earlier line when the
/// requested one has no mapping, and underflows doing so for a range mapping.
fn find_token(map: &DecodedMap, line: u32, col: u32) -> Option<sourcemap::Token<'_>> {
  match map {
    DecodedMap::Regular(regular) => find_token_in(regular, line, col),
    DecodedMap::Hermes(hermes) => find_token_in(hermes, line, col),
    DecodedMap::Index(index) => {
      let section = index
        .sections()
        .take_while(|section| section.get_offset() <= (line, col))
        .last()?;
      let (off_line, off_col) = section.get_offset();
      let local_col = if line == off_line {
        col.saturating_sub(off_col)
      } else {
        col
      };
      find_token(section.get_sourcemap()?, line.saturating_sub(off_line), local_col)
    },
  }
}

fn find_token_in(map: &SourceMap, line: u32, col: u32) -> Option<sourcemap::Token<'_>> {
  let (mut low, mut high) = (0, usize::try_from(map.get_token_count()).ok()?);
  while low < high {
    let mid = low + (high - low) / 2;
    if map.get_token(mid)?.get_dst() <= (line, col) {
      low = mid + 1;
    } else {
      high = mid;
    }
  }
  let on_line = |index: Option<usize>| {
    index
      .and_then(|index| map.get_token(index))
      .filter(|token| token.get_dst_line() == line)
  };
  on_line(low.checked_sub(1)).or_else(|| on_line(Some(low)))
}

/// Resolve one `sources` entry to `(workspace_file, url)`.
///
/// A relative entry is relative to the map, which dev servers rely on: Vite names `src/ui/Button.tsx`
/// just `Button.tsx`. Bundlers that emit paths relative to the project instead are recognised by
/// the file existing, and only for entries that carry a directory.
fn resolve_map_source(raw: &str, base_url: Option<&str>, workspace_root: Option<&Path>) -> (Option<String>, String) {
  let relative = !raw.starts_with('/') && !has_url_scheme(raw) && !raw.starts_with('\\');
  if relative
    && let Some(joined) = base_url
      .and_then(|base| Url::parse(base).ok())
      .filter(|base| matches!(base.scheme(), "http" | "https" | "file"))
      .and_then(|base| base.join(raw).ok())
  {
    let file = served_path(&joined)
      .and_then(|path| canonicalize_workspace_source(&path, workspace_root).0)
      .or_else(|| {
        raw
          .contains('/')
          .then(|| canonicalize_workspace_source(raw, workspace_root).0)
          .flatten()
      });
    return (file, joined.into());
  }
  canonicalize_workspace_source(raw, workspace_root)
}

/// Line of the workspace `file` that line `line0` of its `index`th `<style>` block is on.
pub(crate) fn style_block_line(root: &Path, file: &str, index: usize, line0: u32) -> Option<u32> {
  let path = root.join(file);
  if std::fs::metadata(&path).ok()?.len() > MAX_COMPARED_SOURCE_BYTES {
    return None;
  }
  let source = std::fs::read_to_string(path).ok()?;
  let (at, _) = source
    .lines()
    .enumerate()
    .filter(|(_, line)| line.trim_start().starts_with("<style"))
    .nth(index)?;
  u32::try_from(at + 1).ok()?.checked_add(line0)
}

/// The workspace file a local dev server serves `asset_url` from, when there is one.
///
/// Limited to loopback hosts: a remote site that happens to serve `/src/App.tsx` is not this
/// workspace.
#[must_use]
pub fn workspace_file_for_asset(asset_url: &str, workspace_root: Option<&Path>) -> Option<String> {
  let url = Url::parse(asset_url.trim()).ok()?;
  let loopback = match url.host()? {
    url::Host::Domain(domain) => domain == "localhost" || domain.ends_with(".localhost"),
    url::Host::Ipv4(ip) => ip.is_loopback(),
    url::Host::Ipv6(ip) => ip.is_loopback(),
  };
  if !loopback || !matches!(url.scheme(), "http" | "https") {
    return None;
  }
  canonicalize_workspace_source(&served_path(&url)?, workspace_root).0
}

fn served_path(url: &Url) -> Option<String> {
  let path = percent_decode_bounded(url.path().as_bytes(), MAX_INLINE_DATA_URL_BYTES).ok()?;
  String::from_utf8(path).ok()
}

/// Estimate the in-memory footprint of a parsed [`DecodedMap`].
fn estimate_parsed_bytes(raw_len: usize, decoded: &DecodedMap) -> usize {
  let token_estimate = match decoded {
    DecodedMap::Regular(sm) => usize::try_from(sm.get_token_count()).unwrap_or(0).saturating_mul(24),
    DecodedMap::Index(smi) => smi
      .sections()
      .filter_map(sourcemap::SourceMapSection::get_sourcemap)
      .map(|section| estimate_parsed_bytes(256, section))
      .fold(0, usize::saturating_add),
    DecodedMap::Hermes(smh) => usize::try_from(smh.get_token_count()).unwrap_or(0).saturating_mul(24),
  };
  raw_len.saturating_add(token_estimate).max(256)
}

/// Returns `true` when `raw` starts with the `data:` scheme (ASCII case-insensitive).
#[must_use]
pub fn is_data_url(raw: &str) -> bool {
  raw
    .trim_start()
    .get(..5)
    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
}

/// Decode an inline `data:` source-map URL (base64 or percent-encoded) with strict pre-decode
/// and post-decode size caps.
///
/// # Errors
///
/// Returns [`SourceMapError::TooLarge`] when the raw URL exceeds [`MAX_INLINE_DATA_URL_BYTES`]
/// or the decoded bytes exceed [`MAX_DECODED_SOURCEMAP_BYTES`], or [`SourceMapError::InvalidDataUrl`]
/// if the `data:` URL is malformed.
pub fn decode_inline_data_url(data_url: &str) -> Result<Vec<u8>, SourceMapError> {
  let trimmed = data_url.trim();
  if trimmed.len() > MAX_INLINE_DATA_URL_BYTES {
    return Err(SourceMapError::TooLarge(format!(
      "inline data URL ({} bytes) exceeds raw limit ({MAX_INLINE_DATA_URL_BYTES} bytes)",
      trimmed.len()
    )));
  }

  let Some(after_scheme) = strip_ascii_prefix(trimmed, "data:") else {
    return Err(SourceMapError::InvalidDataUrl("missing data: scheme".to_owned()));
  };
  let Some((meta, payload)) = after_scheme.split_once(',') else {
    return Err(SourceMapError::InvalidDataUrl(
      "missing comma delimiter in data URL".to_owned(),
    ));
  };

  let is_base64 = meta.split(';').any(|part| part.trim().eq_ignore_ascii_case("base64"));

  let decoded = if is_base64 {
    let compact: String = payload.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    // Quick upper-bound check before allocating decode buffer.
    if (compact.len() / 4).saturating_mul(3) > MAX_DECODED_SOURCEMAP_BYTES.saturating_add(3) {
      return Err(SourceMapError::TooLarge(format!(
        "base64 payload would exceed decoded limit ({MAX_DECODED_SOURCEMAP_BYTES} bytes)"
      )));
    }
    base64::engine::general_purpose::STANDARD
      .decode(compact.as_bytes())
      .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(compact.as_bytes()))
      .map_err(|e| SourceMapError::InvalidDataUrl(format!("base64 decode error: {e}")))?
  } else {
    percent_decode_bounded(payload.as_bytes(), MAX_DECODED_SOURCEMAP_BYTES)?
  };

  if decoded.len() > MAX_DECODED_SOURCEMAP_BYTES {
    return Err(SourceMapError::TooLarge(format!(
      "decoded inline source map ({} bytes) exceeds limit ({MAX_DECODED_SOURCEMAP_BYTES} bytes)",
      decoded.len()
    )));
  }

  Ok(decoded)
}

/// Validate that `source_map_url` resolves to an `http:` or `https:` URL with the EXACT same
/// origin as `parent_url`. Never allows cross-origin or remote-to-loopback fetches, and rejects
/// `file://`, `chrome-extension://`, `devtools://`, `blob:`, `ftp:`, and all other schemes.
///
/// # Errors
///
/// Returns [`SourceMapError::RejectedUrl`] if either URL is invalid, uses a disallowed scheme,
/// or does not share an exact `(scheme, host, port)` origin tuple.
pub fn validate_same_origin_sourcemap_url(parent_url: &str, source_map_url: &str) -> Result<Url, SourceMapError> {
  let parent_trimmed = parent_url.trim();
  let map_trimmed = source_map_url.trim();

  if parent_trimmed.is_empty() || map_trimmed.is_empty() {
    return Err(SourceMapError::RejectedUrl(
      "parent or source map URL is empty".to_owned(),
    ));
  }

  let parent =
    Url::parse(parent_trimmed).map_err(|e| SourceMapError::RejectedUrl(format!("invalid parent URL: {e}")))?;

  if !matches!(parent.scheme(), "http" | "https") {
    return Err(SourceMapError::RejectedUrl(format!(
      "disallowed parent scheme \"{}\"",
      parent.scheme()
    )));
  }

  let resolved = parent
    .join(map_trimmed)
    .map_err(|e| SourceMapError::RejectedUrl(format!("invalid sourceMappingURL: {e}")))?;

  if !matches!(resolved.scheme(), "http" | "https") {
    return Err(SourceMapError::RejectedUrl(format!(
      "disallowed source map scheme \"{}\"",
      resolved.scheme()
    )));
  }

  if !resolved.username().is_empty() || resolved.password().is_some() {
    return Err(SourceMapError::RejectedUrl(
      "credentials in source map URL are not allowed".to_owned(),
    ));
  }

  if !parent.origin().is_tuple() || parent.origin() != resolved.origin() {
    return Err(SourceMapError::RejectedUrl(format!(
      "cross-origin source map fetch blocked (parent={}, map={})",
      parent.origin().ascii_serialization(),
      resolved.origin().ascii_serialization()
    )));
  }

  Ok(resolved)
}

/// Normalize an asset URL for cache keying (strips `#fragment` and volatile Vite/HMR query params).
#[must_use]
pub fn normalize_asset_url(raw: &str) -> String {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return String::new();
  }
  let without_frag = trimmed.split_once('#').map_or(trimmed, |(before, _)| before);

  let Ok(mut parsed) = Url::parse(without_frag) else {
    return without_frag.to_owned();
  };
  if !matches!(parsed.scheme(), "http" | "https") {
    return without_frag.to_owned();
  }

  parsed.set_fragment(None);
  let retained: Vec<(String, String)> = parsed
    .query_pairs()
    .filter(|(k, _)| !VOLATILE_QUERY_PARAMS.iter().any(|v| k.eq_ignore_ascii_case(v)))
    .map(|(k, v)| (k.into_owned(), v.into_owned()))
    .collect();

  if retained.is_empty() {
    parsed.set_query(None);
  } else {
    let mut pairs = parsed.query_pairs_mut();
    pairs.clear();
    for (k, v) in retained {
      pairs.append_pair(&k, &v);
    }
  }
  parsed.into()
}

/// Returns `true` when `raw` uses a synthetic framework/bundler scheme or already-symbolicated
/// path that must NEVER be fetched over HTTP(S).
#[must_use]
pub fn is_already_symbolicated_source(raw: &str) -> bool {
  const PREFIXES: &[&str] = &[
    "rsc://",
    "about://React/",
    "turbopack://",
    "webpack-internal://",
    "webpack://",
    "vite://",
    "/@fs/",
    "file://",
    "chrome-extension://",
    "devtools://",
    "blob:",
  ];
  let trimmed = raw.trim();
  PREFIXES.iter().any(|p| strip_ascii_prefix(trimmed, p).is_some())
}

/// Canonicalize an untrusted source URL/path against an optional `workspace_root`.
///
/// Always returns `(workspace_file, untrusted_source_url)`. `workspace_file` is `Some` ONLY
/// when `workspace_root` is provided and the normalized path passes strict traversal, NUL,
/// UNC, sensitive-dotfile, and symlink canonicalization containment checks, and names an
/// existing file.
#[must_use]
pub fn canonicalize_workspace_source(raw_source: &str, workspace_root: Option<&Path>) -> (Option<String>, String) {
  let untrusted = raw_source.trim().to_owned();
  if untrusted.is_empty() {
    return (None, untrusted);
  }

  let Some(root) = workspace_root else {
    return (None, untrusted);
  };

  let Ok(canon_root) = std::fs::canonicalize(root) else {
    return (None, untrusted);
  };

  let Some(extracted) = extract_candidate_path(&untrusted) else {
    return (None, untrusted);
  };

  let validated = validate_and_relativize(&extracted, root, &canon_root);
  (validated, untrusted)
}

/// Strip known synthetic bundler/framework prefixes and query/fragment suffixes to recover
/// a candidate filesystem path. External `http://`/`https://` URLs return `None` so untrusted
/// remote origins are never mistaken for workspace files.
fn extract_candidate_path(raw: &str) -> Option<String> {
  let mut cur = raw.trim();

  // Strip layered prefixes in a bounded loop (e.g. `rsc://React/Server/webpack-internal:///(rsc)/./src/page.tsx`).
  for _ in 0..4 {
    // `rsc://React/Server/`, `about://React/Prerender/`: React names the environment.
    if let Some((environment, rest)) = strip_ascii_prefix(cur, "rsc://React/")
      .or_else(|| strip_ascii_prefix(cur, "about://React/"))
      .and_then(|rest| rest.split_once('/'))
      && !environment.contains(':')
    {
      cur = rest;
      continue;
    }
    if let Some(rest) = strip_ascii_prefix(cur, "turbopack:///[project]/")
      .or_else(|| strip_ascii_prefix(cur, "turbopack://[project]/"))
      .or_else(|| strip_ascii_prefix(cur, "turbopack:///"))
    {
      cur = rest;
      continue;
    }
    if let Some(rest) = strip_ascii_prefix(cur, "webpack-internal:///") {
      // Handle optional `(<layer>)/` group such as `(app-pages-browser)/./` or `(rsc)/./`.
      let after_group = if rest.starts_with('(') {
        rest.split_once(")/").map_or(rest, |(_, tail)| tail)
      } else {
        rest
      };
      cur = after_group;
      continue;
    }
    if let Some(rest) = strip_ascii_prefix(cur, "webpack:///") {
      cur = rest;
      continue;
    }
    if let Some(rest) = strip_ascii_prefix(cur, "webpack://") {
      // `webpack://<namespace>/./src/App.tsx` -> strip `<namespace>/`.
      cur = rest.split_once('/').map_or(rest, |(_, tail)| tail);
      continue;
    }
    if let Some(rest) = strip_ascii_prefix(cur, "vite://") {
      cur = rest;
      continue;
    }
    if let Some(rest) = cur.strip_prefix("/@fs/") {
      let clean = strip_query_and_fragment(rest);
      // Restore leading `/` for POSIX paths, preserve Windows drive paths like `C:/...`.
      if is_windows_drive_path(clean) {
        return Some(clean.to_owned());
      }
      return Some(format!("/{clean}"));
    }
    if strip_ascii_prefix(cur, "file://").is_some() {
      let clean = strip_query_and_fragment(cur);
      let parsed = Url::parse(clean).ok()?;
      let file_path = parsed.to_file_path().ok()?;
      return Some(file_path.to_string_lossy().into_owned());
    }
    break;
  }

  // Reject any remaining URL scheme (http:, https:, chrome-extension:, devtools:, blob:, data:, ftp:, etc.).
  if has_url_scheme(cur) {
    return None;
  }

  let clean = strip_query_and_fragment(cur);
  // Also strip Vite/Webpack loader chains if prefixed with `!` (e.g. `foo-loader!./src/App.tsx`).
  let after_loader = clean.rsplit_once('!').map_or(clean, |(_, tail)| tail);

  if after_loader.is_empty() {
    return None;
  }
  Some(after_loader.to_owned())
}

fn validate_and_relativize(candidate: &str, raw_root: &Path, canon_root: &Path) -> Option<String> {
  // Reject NUL bytes, control chars, UNC paths, and raw/encoded traversal segments.
  if candidate.is_empty()
    || candidate.bytes().any(|b| b == 0 || b < 0x20)
    || candidate.starts_with("\\\\")
    || candidate.starts_with("//")
  {
    return None;
  }

  // Reject percent-encoded traversal (`%2e%2e`) or NUL (`%00`) before touching the filesystem.
  let lower = candidate.to_ascii_lowercase();
  if lower.contains("%2e%2e") || lower.contains("%00") || lower.contains("%5c") {
    return None;
  }

  // Normalize Windows separators for component inspection.
  let slash_normalized = candidate.replace('\\', "/");
  for seg in slash_normalized.split('/') {
    if seg == ".." {
      return None;
    }
  }

  let trimmed_rel = strip_leading_dot_slash(&slash_normalized);
  if trimmed_rel.is_empty() {
    return None;
  }

  let cand_path = Path::new(trimmed_rel);
  if has_parent_dir_component(cand_path) {
    return None;
  }

  // Build absolute target path and handle POSIX root-relative Vite paths (`/src/App.tsx`).
  let full_path: PathBuf = if cand_path.is_absolute() {
    if cand_path.starts_with(canon_root) || cand_path.starts_with(raw_root) {
      cand_path.to_path_buf()
    } else {
      let rel_after_slash = trimmed_rel.strip_prefix('/')?;
      // Only treat a leading `/` outside workspace as workspace-relative if that file
      // actually exists inside `canon_root` (prevents `/etc/passwd` from ever passing!).
      let joined = canon_root.join(rel_after_slash);
      if std::fs::symlink_metadata(&joined).is_ok() {
        joined
      } else {
        return None;
      }
    }
  } else {
    canon_root.join(cand_path)
  };

  // A source that is not on disk is a bundler's virtual module or another project's file.
  let canon_file = std::fs::canonicalize(&full_path).ok()?;
  if !canon_file.is_file() {
    return None;
  }
  let verified_relative = canon_file.strip_prefix(canon_root).ok()?.to_path_buf();

  // Enforce sensitive dotfile/directory blocklist on the final verified relative path.
  if contains_sensitive_component(&verified_relative) || is_build_output(&verified_relative) {
    return None;
  }

  let mut parts = Vec::new();
  for comp in verified_relative.components() {
    match comp {
      Component::Normal(seg) => {
        let s = seg.to_str()?;
        if s.is_empty() {
          return None;
        }
        parts.push(s);
      },
      Component::CurDir => {},
      Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
    }
  }

  if parts.is_empty() {
    return None;
  }
  Some(parts.join("/"))
}

fn has_parent_dir_component(path: &Path) -> bool {
  path.components().any(|c| matches!(c, Component::ParentDir))
}

fn is_build_output(path: &Path) -> bool {
  path
    .components()
    .any(|c| matches!(c, Component::Normal(seg) if BUILD_DIRECTORIES.iter().any(|dir| seg == *dir)))
}

fn contains_sensitive_component(path: &Path) -> bool {
  for comp in path.components() {
    if let Component::Normal(seg) = comp {
      let lower = seg.to_string_lossy().to_ascii_lowercase();
      if lower == ".env" || lower.starts_with(".env.") {
        return true;
      }
      if SENSITIVE_COMPONENTS.iter().any(|s| lower == *s) {
        return true;
      }
    }
  }
  false
}

fn strip_leading_dot_slash(mut s: &str) -> &str {
  while let Some(rest) = s.strip_prefix("./") {
    s = rest;
  }
  s
}

fn strip_query_and_fragment(s: &str) -> &str {
  let without_frag = s.split_once('#').map_or(s, |(before, _)| before);
  without_frag.split_once('?').map_or(without_frag, |(before, _)| before)
}

fn strip_ascii_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
  let head = s.get(..prefix.len())?;
  if head.eq_ignore_ascii_case(prefix) {
    s.get(prefix.len()..)
  } else {
    None
  }
}

fn has_url_scheme(s: &str) -> bool {
  let Some((scheme, _)) = s.split_once(':') else {
    return false;
  };
  // Single ASCII letter followed by `:\` or `:/` is a Windows drive path, not a URL scheme.
  if scheme.len() == 1 && is_windows_drive_path(s) {
    return false;
  }
  !scheme.is_empty()
    && scheme.bytes().enumerate().all(|(idx, b)| {
      if idx == 0 {
        b.is_ascii_alphabetic()
      } else {
        b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
      }
    })
}

fn is_windows_drive_path(s: &str) -> bool {
  let mut bytes = s.bytes();
  let Some(first) = bytes.next() else {
    return false;
  };
  let Some(second) = bytes.next() else {
    return false;
  };
  let Some(third) = bytes.next() else {
    return false;
  };
  first.is_ascii_alphabetic() && second == b':' && (third == b'/' || third == b'\\')
}

fn percent_decode_bounded(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, SourceMapError> {
  let mut out = Vec::with_capacity(input.len().min(max_bytes));
  let mut i = 0usize;
  while let Some(&b) = input.get(i) {
    let decoded_byte = if b == b'%' {
      let (Some(&hi), Some(&lo)) = (input.get(i + 1), input.get(i + 2)) else {
        return Err(SourceMapError::InvalidDataUrl("truncated percent escape".to_owned()));
      };
      let (Some(h), Some(l)) = (hex_nibble(hi), hex_nibble(lo)) else {
        return Err(SourceMapError::InvalidDataUrl(
          "invalid hex digit in percent escape".to_owned(),
        ));
      };
      i += 3;
      (h << 4) | l
    } else {
      i += 1;
      b
    };
    if out.len() >= max_bytes {
      return Err(SourceMapError::TooLarge(format!(
        "URL-decoded inline source map exceeded limit ({max_bytes} bytes)"
      )));
    }
    out.push(decoded_byte);
  }
  Ok(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
  match b {
    b'0'..=b'9' => Some(b - b'0'),
    b'a'..=b'f' => Some(b - b'a' + 10),
    b'A'..=b'F' => Some(b - b'A' + 10),
    _ => None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const SAMPLE_MAP_JSON: &str = r#"{
    "version": 3,
    "sources": ["webpack-internal:///(app-pages-browser)/./src/components/Button.tsx"],
    "names": ["handleCheckout"],
    "mappings": "AAAAA"
  }"#;

  fn make_inline_base64_url(json: &str) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(json.as_bytes());
    format!("data:application/json;charset=utf-8;base64,{b64}")
  }

  #[test]
  fn inline_base64_map_lookup_and_script_id_key_resolution() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let src_dir = tmp.path().join("src/components");
    std::fs::create_dir_all(&src_dir)?;
    let file_path = src_dir.join("Button.tsx");
    std::fs::write(&file_path, "export function Button() {}")?;

    let data_url = make_inline_base64_url(SAMPLE_MAP_JSON);
    let mut cache = SourceMapCache::new();
    let res = cache.insert_inline_data_url(
      Some("script-42"),
      Some("http://localhost:3000/assets/app.js?t=17000001"),
      &data_url,
    );
    assert!(res.is_ok(), "inline map insert failed: {res:?}");
    assert_eq!(cache.len(), 1);

    // Lookup by CDP scriptId succeeds even without asset URL.
    let loc_by_id = cache.lookup_0based(Some("script-42"), None, 0, 0, Some(tmp.path()));
    assert_eq!(
      loc_by_id,
      Some(ResolvedLocation {
        workspace_file: Some("src/components/Button.tsx".to_owned()),
        untrusted_source_url: "webpack-internal:///(app-pages-browser)/./src/components/Button.tsx".to_owned(),
        line: 1,
        column: 1,
        name: Some("handleCheckout".to_owned()),
      })
    );

    // Lookup by Vite HMR URL with different `?t=` query param hits normalized asset URL key!
    let loc_by_url = cache.lookup_1based(
      None,
      Some("http://localhost:3000/assets/app.js?t=99999999#frag"),
      1,
      1,
      Some(tmp.path()),
    );
    assert_eq!(loc_by_url, loc_by_id);
    Ok(())
  }

  #[test]
  fn inline_url_encoded_and_size_caps_enforced() {
    let encoded = "data:application/json,%7B%22version%22%3A3%2C%22sources%22%3A%5B%22src%2Fapp.ts%22%5D%2C%22names%22%3A%5B%5D%2C%22mappings%22%3A%22AAAA%22%7D";
    let decoded = decode_inline_data_url(encoded);
    assert!(decoded.is_ok());

    // Raw inline URL > 14 MiB rejected BEFORE decoding.
    let oversized = format!(
      "data:application/json;base64,{}",
      "A".repeat(MAX_INLINE_DATA_URL_BYTES + 1)
    );
    let err = decode_inline_data_url(&oversized);
    assert!(matches!(err, Err(SourceMapError::TooLarge(_))));
  }

  #[test]
  fn strict_same_origin_enforcement_blocks_remote_to_localhost_and_disallowed_schemes() {
    // Same origin allowed (relative & absolute).
    assert!(validate_same_origin_sourcemap_url("https://app.example.com/assets/main.js", "main.js.map").is_ok());
    assert!(
      validate_same_origin_sourcemap_url(
        "http://localhost:3000/static/app.js",
        "http://localhost:3000/static/app.js.map"
      )
      .is_ok()
    );

    // Remote -> localhost / loopback MUST BE BLOCKED (never allow "or loopback"!).
    assert!(matches!(
      validate_same_origin_sourcemap_url("https://evil.example.com/app.js", "http://127.0.0.1:9222/json"),
      Err(SourceMapError::RejectedUrl(_))
    ));
    assert!(matches!(
      validate_same_origin_sourcemap_url("https://evil.example.com/app.js", "http://localhost:3000/secret.map"),
      Err(SourceMapError::RejectedUrl(_))
    ));
    assert!(matches!(
      validate_same_origin_sourcemap_url(
        "https://evil.example.com/app.js",
        "http://169.254.169.254/latest/meta-data/"
      ),
      Err(SourceMapError::RejectedUrl(_))
    ));

    // Scheme downgrade or port mismatch blocked.
    assert!(matches!(
      validate_same_origin_sourcemap_url("https://app.example.com/app.js", "http://app.example.com/app.js.map"),
      Err(SourceMapError::RejectedUrl(_))
    ));
    assert!(matches!(
      validate_same_origin_sourcemap_url("http://localhost:3000/app.js", "http://localhost:3001/app.js.map"),
      Err(SourceMapError::RejectedUrl(_))
    ));

    // Dangerous schemes rejected.
    for bad in [
      "file:///etc/passwd",
      "chrome-extension://abcdef/app.js.map",
      "devtools://devtools/bundled/app.js.map",
      "blob:https://app.example.com/1234",
      "ftp://app.example.com/app.js.map",
    ] {
      assert!(
        matches!(
          validate_same_origin_sourcemap_url("https://app.example.com/app.js", bad),
          Err(SourceMapError::RejectedUrl(_))
        ),
        "expected {bad} to be rejected"
      );
    }
  }

  #[test]
  fn canonicalize_workspace_source_blocks_traversal_dotfiles_unc_and_symlinks() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    std::fs::create_dir_all(root.join("src"))?;
    std::fs::write(root.join("src/App.tsx"), "export {}")?;
    std::fs::write(root.join(".env"), "SECRET=1")?;
    std::fs::write(root.join(".env.local"), "SECRET=2")?;
    std::fs::create_dir_all(root.join(".git"))?;
    std::fs::write(root.join(".git/config"), "")?;

    // Traversal blocked.
    assert_eq!(canonicalize_workspace_source("../etc/passwd", Some(root)).0, None);
    assert_eq!(
      canonicalize_workspace_source("src/../../etc/passwd", Some(root)).0,
      None
    );
    assert_eq!(canonicalize_workspace_source("src/%2e%2e/.env", Some(root)).0, None);

    // NUL & UNC blocked.
    assert_eq!(canonicalize_workspace_source("src/App.tsx\0.txt", Some(root)).0, None);
    assert_eq!(
      canonicalize_workspace_source("\\\\server\\share\\App.tsx", Some(root)).0,
      None
    );

    // Sensitive dotfiles/dirs blocked.
    for sensitive in [
      ".env",
      ".env.local",
      ".env.production",
      "packages/web/.env.development",
      ".git/config",
      ".ssh/id_rsa",
      ".npmrc",
      ".aws/credentials",
    ] {
      assert_eq!(
        canonicalize_workspace_source(sensitive, Some(root)).0,
        None,
        "expected sensitive path {sensitive} to be blocked"
      );
    }

    // Remote HTTP URLs never mistaken for workspace files.
    assert_eq!(
      canonicalize_workspace_source("https://evil.com/src/App.tsx", Some(root)).0,
      None
    );

    // Without workspace_root, workspace_file is always None while preserving untrusted_source_url.
    let (ws, raw) = canonicalize_workspace_source("src/App.tsx", None);
    assert_eq!(ws, None);
    assert_eq!(raw, "src/App.tsx");

    // Symlink escape outside workspace blocked on Unix.
    #[cfg(unix)]
    {
      let outside = tempfile::tempdir()?;
      let secret_file = outside.path().join("outside.ts");
      std::fs::write(&secret_file, "secret")?;
      let escape_link = root.join("src/escape.ts");
      std::os::unix::fs::symlink(&secret_file, &escape_link)?;
      assert_eq!(canonicalize_workspace_source("src/escape.ts", Some(root)).0, None);

      // Symlink inside workspace pointing to `.env` also blocked.
      let env_link = root.join("src/innocent.ts");
      std::os::unix::fs::symlink(root.join(".env"), &env_link)?;
      assert_eq!(canonicalize_workspace_source("src/innocent.ts", Some(root)).0, None);
    }
    Ok(())
  }

  #[test]
  fn framework_bundler_prefix_normalization() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    std::fs::create_dir_all(root.join("src/app"))?;
    let page = root.join("src/app/page.tsx");
    std::fs::write(&page, "export default function Page() {}")?;

    let cases = [
      "rsc://React/Server/webpack-internal:///(rsc)/./src/app/page.tsx",
      "about://React/Server/turbopack:///[project]/src/app/page.tsx",
      "turbopack:///[project]/src/app/page.tsx?v=123",
      "webpack-internal:///(app-pages-browser)/./src/app/page.tsx",
      "webpack://_N_E/./src/app/page.tsx",
      "vite://src/app/page.tsx?t=999",
    ];
    for raw in cases {
      assert!(is_already_symbolicated_source(raw), "expected synthetic source: {raw}");
      let (ws, untrusted) = canonicalize_workspace_source(raw, Some(root));
      assert_eq!(ws.as_deref(), Some("src/app/page.tsx"), "failed to normalize {raw}");
      assert_eq!(untrusted, raw);
    }

    // `/@fs/` and `file://` pointing inside workspace canonicalize cleanly.
    let abs_str = page.to_string_lossy();
    let vite_fs = format!("/@fs{abs_str}");
    assert_eq!(
      canonicalize_workspace_source(&vite_fs, Some(root)).0.as_deref(),
      Some("src/app/page.tsx")
    );
    if let Ok(file_url) = Url::from_file_path(&page) {
      assert_eq!(
        canonicalize_workspace_source(file_url.as_str(), Some(root))
          .0
          .as_deref(),
        Some("src/app/page.tsx")
      );
    }
    Ok(())
  }

  #[tokio::test]
  async fn load_for_asset_skips_already_symbolicated_and_blocks_ssrf() {
    let mut cache = SourceMapCache::new();
    let res = cache
      .load_for_asset(
        Some("rsc-1"),
        "rsc://React/Server/webpack-internal:///(rsc)/./src/app/page.tsx",
        "page.tsx.map",
      )
      .await;
    assert!(matches!(res, Err(SourceMapError::AlreadySymbolicated(_))));

    let ssrf = cache
      .load_for_asset(
        Some("remote-1"),
        "https://untrusted.example.com/bundle.js",
        "http://127.0.0.1:8080/internal.map",
      )
      .await;
    assert!(matches!(ssrf, Err(SourceMapError::RejectedUrl(_))));

    // Inline data: URL works even on webpack-internal:/// scripts.
    let inline = cache
      .load_for_asset(
        Some("wp-1"),
        "webpack-internal:///(app-pages-browser)/./src/components/Button.tsx",
        &make_inline_base64_url(SAMPLE_MAP_JSON),
      )
      .await;
    assert!(inline.is_ok());
    assert!(cache.has_key(Some("wp-1"), None));
  }

  #[test]
  fn lru_eviction_enforces_both_entry_and_byte_budgets() {
    let make_map = |src: &str| format!(r#"{{"version":3,"sources":["{src}"],"names":[],"mappings":"AAAA"}}"#);

    // Entry-count eviction (max 2 entries).
    let mut cache = SourceMapCache::with_limits(2, 1024 * 1024);
    assert!(
      cache
        .insert_bytes(Some("s1"), None, make_map("src/a.ts").as_bytes())
        .is_ok()
    );
    assert!(
      cache
        .insert_bytes(Some("s2"), None, make_map("src/b.ts").as_bytes())
        .is_ok()
    );
    // Touch s1 so s2 becomes least recently used.
    let _ = cache.lookup_0based(Some("s1"), None, 0, 0, None);
    assert!(
      cache
        .insert_bytes(Some("s3"), None, make_map("src/c.ts").as_bytes())
        .is_ok()
    );

    assert_eq!(cache.len(), 2);
    assert!(cache.has_key(Some("s1"), None));
    assert!(!cache.has_key(Some("s2"), None), "s2 should have been evicted as LRU");
    assert!(cache.has_key(Some("s3"), None));

    // Byte-budget eviction (max 600 bytes; each tiny map estimates at 256 bytes -> max 2 fit).
    let mut byte_cache = SourceMapCache::with_limits(64, 600);
    assert!(
      byte_cache
        .insert_bytes(Some("b1"), None, make_map("src/1.ts").as_bytes())
        .is_ok()
    );
    assert!(
      byte_cache
        .insert_bytes(Some("b2"), None, make_map("src/2.ts").as_bytes())
        .is_ok()
    );
    assert_eq!(byte_cache.len(), 2);
    assert!(
      byte_cache
        .insert_bytes(Some("b3"), None, make_map("src/3.ts").as_bytes())
        .is_ok()
    );
    assert!(byte_cache.estimated_bytes() <= 600);
    assert!(!byte_cache.has_key(Some("b1"), None));
    assert!(byte_cache.has_key(Some("b3"), None));
  }

  #[test]
  fn hmr_update_does_not_reuse_the_previous_version_of_a_script() {
    let map = br#"{"version":3,"sources":["old.ts"],"names":[],"mappings":"AAAA"}"#;
    let mut cache = SourceMapCache::new();
    assert!(
      cache
        .insert_bytes(Some("v1"), Some("http://localhost:5173/src/a.ts?t=1"), map)
        .is_ok()
    );
    assert!(!cache.has_key(Some("v2"), Some("http://localhost:5173/src/a.ts?t=2")));
    assert_eq!(
      cache.lookup_0based(Some("v2"), Some("http://localhost:5173/src/a.ts?t=2"), 0, 0, None),
      None
    );
  }

  #[test]
  fn relative_sources_resolve_against_the_served_script() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    std::fs::create_dir_all(tmp.path().join("src/ui kit"))?;
    std::fs::write(tmp.path().join("src/ui kit/Button.tsx"), "")?;
    std::fs::write(tmp.path().join("src/util.ts"), "")?;

    let mut cache = SourceMapCache::new();
    let mut resolve = |id: &str, base: &str, source: &str| {
      let map = format!(r#"{{"version":3,"sources":["{source}"],"names":[],"mappings":"AAAA"}}"#);
      assert!(cache.insert_bytes(Some(id), Some(base), map.as_bytes()).is_ok());
      cache
        .lookup_0based(Some(id), None, 0, 0, Some(tmp.path()))
        .map(|hit| (hit.workspace_file, hit.untrusted_source_url))
    };

    // Vite names the source by its basename.
    assert_eq!(
      resolve("a", "http://localhost:5173/src/ui%20kit/Button.tsx", "Button.tsx"),
      Some((
        Some("src/ui kit/Button.tsx".to_owned()),
        "http://localhost:5173/src/ui%20kit/Button.tsx".to_owned()
      ))
    );
    // A bundle one level below the root climbs out of its own directory.
    assert_eq!(
      resolve("b", "http://localhost:5173/assets/app.js", "../src/util.ts").and_then(|hit| hit.0),
      Some("src/util.ts".to_owned())
    );
    // Project-relative sources carry a directory.
    assert_eq!(
      resolve("c", "http://localhost:5173/assets/app.js", "src/util.ts").and_then(|hit| hit.0),
      Some("src/util.ts".to_owned())
    );
    assert_eq!(
      resolve("d", "http://localhost:5173/assets/app.js", "Ghost.tsx").and_then(|hit| hit.0),
      None
    );
    Ok(())
  }

  #[test]
  fn a_missing_file_is_never_a_workspace_file() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    std::fs::create_dir_all(tmp.path().join("src"))?;
    for missing in ["src/Ghost.tsx", "webpack:///./src/Ghost.tsx", "src"] {
      assert_eq!(
        canonicalize_workspace_source(missing, Some(tmp.path())).0,
        None,
        "{missing}"
      );
    }
    Ok(())
  }

  #[test]
  fn only_a_local_dev_server_url_names_a_workspace_file() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    std::fs::write(tmp.path().join("App.tsx"), "")?;
    let file = |url: &str| workspace_file_for_asset(url, Some(tmp.path()));
    assert_eq!(file("http://localhost:5173/App.tsx?t=1").as_deref(), Some("App.tsx"));
    assert_eq!(file("http://127.0.0.1:5173/App.tsx").as_deref(), Some("App.tsx"));
    assert_eq!(file("https://app.example.com/App.tsx"), None);
    assert_eq!(file("http://localhost:5173/..%2f..%2fetc/hosts"), None);
    Ok(())
  }

  #[test]
  fn an_unmapped_line_has_no_original_position() {
    let mut cache = SourceMapCache::new();
    let map = br#"{"version":3,"sources":["a.ts"],"names":[],"mappings":"IAAA;;IACA"}"#;
    assert!(cache.insert_bytes(Some("s"), None, map).is_ok());
    let mut line = |line0, col0| {
      cache
        .lookup_0based(Some("s"), None, line0, col0, None)
        .map(|hit| hit.line)
    };
    assert_eq!(line(0, 9), Some(1));
    assert_eq!(line(1, 0), None);
    // Before the first mapping of its own line, not the last of the previous one.
    assert_eq!(line(2, 0), Some(2));
    assert_eq!(line(500, 3), None);
  }

  #[test]
  fn range_mappings_from_a_page_cannot_underflow_the_lookup() {
    let mut cache = SourceMapCache::new();
    let map = br#"{"version":3,"sources":["a.ts"],"names":[],"mappings":"UAAA;","rangeMappings":"B;"}"#;
    assert!(cache.insert_bytes(Some("s"), None, map).is_ok());
    assert_eq!(cache.lookup_0based(Some("s"), None, 1, 0, None), None);
  }

  #[test]
  fn indexed_maps_look_up_within_the_owning_section() {
    let mut cache = SourceMapCache::new();
    let map = br#"{"version":3,"sections":[
      {"offset":{"line":0,"column":0},"map":{"version":3,"sources":["a.ts"],"names":[],"mappings":"AAAA"}},
      {"offset":{"line":2,"column":4},"map":{"version":3,"sources":["b.ts"],"names":[],"mappings":"AAEA"}}
    ]}"#;
    assert!(cache.insert_bytes(Some("s"), None, map).is_ok());
    let mut hit = |line0, col0| {
      cache
        .lookup_0based(Some("s"), None, line0, col0, None)
        .map(|hit| (hit.untrusted_source_url, hit.line))
    };
    assert_eq!(hit(0, 3), Some(("a.ts".to_owned(), 1)));
    assert_eq!(hit(1, 0), None);
    assert_eq!(hit(2, 6), Some(("b.ts".to_owned(), 3)));
  }

  #[tokio::test]
  async fn a_failed_load_is_requested_once() -> std::io::Result<()> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    let server = tokio::spawn(async move {
      while let Ok((mut socket, _)) = listener.accept().await {
        seen.fetch_add(1, Ordering::SeqCst);
        let mut buf = [0_u8; 1024];
        let _ = socket.read(&mut buf).await;
        let _ = socket
          .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
          .await;
      }
    });

    let mut cache = SourceMapCache::new();
    let asset = format!("{base}/app.css");
    let first = cache.load_for_asset(Some("sheet"), &asset, "app.css.map").await;
    assert!(matches!(first, Err(SourceMapError::HttpFetch(_))), "{first:?}");
    for _ in 0..5 {
      let again = cache.load_for_asset(Some("sheet"), &asset, "app.css.map").await;
      assert!(matches!(again, Err(SourceMapError::RecentlyFailed(_))), "{again:?}");
    }
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    server.abort();
    Ok(())
  }

  #[test]
  fn lines_follow_edits_made_since_the_page_was_built() {
    let old = "a\nb\n<button padding={8}>\nend\n";
    let at = |new: &str, line| realign_line(old, new, line);
    assert_eq!(at(old, 3), Some(3));
    assert_eq!(at("new\na\nb\n<button padding={8}>\nend\n", 3), Some(4));
    assert_eq!(at("a\nb\n// note\n// note\n<button padding={20}>\nend\n", 3), Some(5));
    assert_eq!(at("a\nb\n<button padding={20}>\nend\nmore\n", 3), Some(3));
    assert_eq!(at("a\nend\n", 4), Some(2));
    assert_eq!(at("a\nb\nend\n", 3), None);
    assert_eq!(at("", 3), None);
    assert_eq!(at(old, 99), None);
    assert_eq!(realign_line("", "", 0), None);
  }

  #[test]
  fn react_environments_and_build_output() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    std::fs::create_dir_all(tmp.path().join("src"))?;
    std::fs::create_dir_all(tmp.path().join(".next/server"))?;
    std::fs::write(tmp.path().join("src/Footer.tsx"), "")?;
    std::fs::write(tmp.path().join(".next/server/chunk.js"), "")?;
    let file = |raw: &str| canonicalize_workspace_source(raw, Some(tmp.path())).0;
    assert_eq!(
      file("about://React/Prerender/webpack-internal:///(rsc)/./src/Footer.tsx?7").as_deref(),
      Some("src/Footer.tsx")
    );
    assert_eq!(
      file("rsc://React/Cache/src/Footer.tsx").as_deref(),
      Some("src/Footer.tsx")
    );
    assert_eq!(file(".next/server/chunk.js"), None);
    Ok(())
  }
}
