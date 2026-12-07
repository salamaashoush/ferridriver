//! Playwright 1.62–1.63 Stories & Galleries component testing support.
//!
//! Instead of bundling test files with framework-specific import rewriters, a
//! gallery page hosts stories by ID (`gallery_url` / `ct_gallery_url`) and
//! exposes either Playwright's `window.__playwrightMountStory` hook,
//! ferridriver's `window.__ferriMountStory` hook, or hash-based routing
//! (`#storyId`). [`mount_story`] navigates to the gallery when needed, mounts
//! the requested story with JSON-serializable props, and returns a
//! [`MountedStory`] handle wrapping a scoped [`ferridriver::Locator`] with
//! [`MountedStory::update`] and [`MountedStory::unmount`].

use std::sync::Arc;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::model::TestFailure;

/// Default CSS selector used to locate the story mount root in a gallery page.
pub const DEFAULT_STORY_ROOT_SELECTOR: &str = "#root, #app, [data-pw-story-root], [data-ferri-story-root]";

/// Configuration for a Stories & Galleries server (`gallery_url` / `ct_gallery_url`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GalleryConfig {
  /// Base URL of the story gallery page (e.g. `http://127.0.0.1:3100/gallery.html`).
  pub gallery_url: String,
  /// Root element selector where stories are mounted.
  #[serde(default = "default_story_root_selector")]
  pub root_selector: String,
  /// Optional navigation timeout in milliseconds when loading the gallery page.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_timeout_ms: Option<u64>,
}

fn default_story_root_selector() -> String {
  DEFAULT_STORY_ROOT_SELECTOR.to_string()
}

impl GalleryConfig {
  /// Create a gallery configuration targeting `gallery_url`.
  #[must_use]
  pub fn new(gallery_url: impl Into<String>) -> Self {
    Self {
      gallery_url: gallery_url.into(),
      root_selector: default_story_root_selector(),
      navigation_timeout_ms: None,
    }
  }

  /// Override the CSS selector used to locate the story mount container.
  #[must_use]
  pub fn with_root_selector(mut self, selector: impl Into<String>) -> Self {
    self.root_selector = selector.into();
    self
  }

  /// Override the navigation timeout when loading the gallery page.
  #[must_use]
  pub const fn with_navigation_timeout_ms(mut self, timeout_ms: u64) -> Self {
    self.navigation_timeout_ms = Some(timeout_ms);
    self
  }

  /// Build the full gallery URL addressing `story_id` via `#<storyId>`.
  #[must_use]
  pub fn story_url(&self, story_id: &str) -> String {
    build_story_url(&self.gallery_url, story_id)
  }
}

/// Options passed to [`mount_story_with_options`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryMountOptions {
  /// Props passed to the mounted story (JSON-serializable).
  #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
  pub props: serde_json::Value,
  /// Optional hook configuration forwarded to gallery before/after mount hooks.
  #[serde(default, skip_serializing_if = "FxHashMap::is_empty")]
  pub hooks_config: FxHashMap<String, serde_json::Value>,
  /// Optional override for the story root selector.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub root_selector: Option<String>,
  /// Force a fresh navigation to the gallery URL even if the page is already on it.
  #[serde(default)]
  pub force_navigate: bool,
  /// Optional navigation timeout in milliseconds.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub navigation_timeout_ms: Option<u64>,
}

impl StoryMountOptions {
  /// Create default story mount options with no props.
  #[must_use]
  pub fn new() -> Self {
    Self::default()
  }

  /// Set the props object passed to the story.
  #[must_use]
  pub fn with_props(mut self, props: serde_json::Value) -> Self {
    self.props = props;
    self
  }

  /// Add one key/value entry to `hooks_config`.
  #[must_use]
  pub fn with_hook_config(mut self, key: impl Into<String>, value: serde_json::Value) -> Self {
    self.hooks_config.insert(key.into(), value);
    self
  }

  /// Override the root CSS selector returned by [`MountedStory::locator`].
  #[must_use]
  pub fn with_root_selector(mut self, selector: impl Into<String>) -> Self {
    self.root_selector = Some(selector.into());
    self
  }

  /// Control whether mounting always triggers a fresh `page.goto`.
  #[must_use]
  pub const fn with_force_navigate(mut self, force: bool) -> Self {
    self.force_navigate = force;
    self
  }

  /// Set navigation timeout in milliseconds.
  #[must_use]
  pub const fn with_navigation_timeout_ms(mut self, timeout_ms: u64) -> Self {
    self.navigation_timeout_ms = Some(timeout_ms);
    self
  }

  /// Effective root selector for this mount call.
  #[must_use]
  pub fn effective_root_selector(&self) -> &str {
    self.root_selector.as_deref().unwrap_or(DEFAULT_STORY_ROOT_SELECTOR)
  }
}

/// Wire payload serialized to the browser gallery when mounting a story.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryMountRequest {
  pub story_id: String,
  #[serde(default)]
  pub props: serde_json::Value,
  #[serde(default, skip_serializing_if = "FxHashMap::is_empty")]
  pub hooks_config: FxHashMap<String, serde_json::Value>,
  pub gallery_url: String,
  pub target_url: String,
  pub root_selector: String,
}

impl StoryMountRequest {
  /// Construct a [`StoryMountRequest`] for `story_id` on `gallery_url`.
  #[must_use]
  pub fn new(gallery_url: &str, story_id: &str, options: &StoryMountOptions) -> Self {
    let props = if options.props.is_null() {
      serde_json::json!({})
    } else {
      options.props.clone()
    };
    Self {
      story_id: story_id.to_string(),
      props,
      hooks_config: options.hooks_config.clone(),
      gallery_url: gallery_url.to_string(),
      target_url: build_story_url(gallery_url, story_id),
      root_selector: options.effective_root_selector().to_string(),
    }
  }
}

/// Wire payload serialized to the browser gallery when updating story props.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryUpdateRequest {
  pub story_id: String,
  #[serde(default)]
  pub props: serde_json::Value,
  pub root_selector: String,
}

/// Wire payload serialized to the browser gallery when unmounting a story.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryUnmountRequest {
  pub story_id: String,
  pub root_selector: String,
}

/// Resolve the active CT gallery URL from an explicit config value or
/// environment (`FERRIDRIVER_CT_GALLERY_URL`, then `PLAYWRIGHT_CT_GALLERY_URL`).
#[must_use]
pub fn ct_gallery_url(configured: Option<&str>) -> Option<String> {
  configured
    .map(str::trim)
    .filter(|url| !url.is_empty())
    .map(ToString::to_string)
    .or_else(|| {
      std::env::var("FERRIDRIVER_CT_GALLERY_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    })
    .or_else(|| {
      std::env::var("PLAYWRIGHT_CT_GALLERY_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    })
}

/// Strip any `#fragment` from a gallery URL, leaving origin + path + query.
#[must_use]
pub fn gallery_document_url(gallery_url: &str) -> &str {
  gallery_url.split_once('#').map_or(gallery_url, |(base, _)| base)
}

/// Build the story gallery URL for `story_id` (`<gallery_url>#<encodedStoryId>`).
///
/// Existing `#fragment` suffixes on `gallery_url` are replaced, query
/// parameters are preserved, and special characters in `story_id` are
/// percent-encoded while keeping common story-ID characters (`-`, `_`, `.`,
/// `/`, `:`) readable.
#[must_use]
pub fn build_story_url(gallery_url: &str, story_id: &str) -> String {
  let base = gallery_document_url(gallery_url);
  let encoded = encode_story_fragment(story_id);
  format!("{base}#{encoded}")
}

fn encode_story_fragment(story_id: &str) -> String {
  let mut out = String::with_capacity(story_id.len());
  for byte in story_id.bytes() {
    let safe = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/' | b':');
    if safe {
      out.push(char::from(byte));
    } else {
      use std::fmt::Write as _;
      let _ = write!(out, "%{byte:02X}");
    }
  }
  out
}

/// Safely embed a JSON string literal inside an evaluated JavaScript snippet.
fn js_json_literal(value: &impl Serialize) -> Result<String, TestFailure> {
  let raw =
    serde_json::to_string(value).map_err(|e| TestFailure::msg(format!("story payload serialize failed: {e}")))?;
  // Escape U+2028 / U+2029 so the literal is valid in every JS parser version.
  let literal = serde_json::to_string(&raw)
    .map_err(|e| TestFailure::msg(format!("story literal encode failed: {e}")))?
    .replace('\u{2028}', "\\u2028")
    .replace('\u{2029}', "\\u2029");
  Ok(literal)
}

/// Build the browser-side script that mounts `request` via
/// `window.__playwrightMountStory`, `window.__ferriMountStory`, or hash
/// fallback (`window.location.hash = '#' + storyId`).
///
/// # Errors
///
/// Returns a [`TestFailure`] if `request` cannot be serialized to JSON.
pub fn build_story_mount_script(request: &StoryMountRequest) -> Result<String, TestFailure> {
  let json_lit = js_json_literal(request)?;
  let encoded_fragment = serde_json::to_string(&encode_story_fragment(&request.story_id))
    .map_err(|e| TestFailure::msg(format!("story fragment encode failed: {e}")))?;
  Ok(format!(
    r"(async () => {{
      const req = JSON.parse({json_lit});
      const root = document.querySelector(req.rootSelector) || document.getElementById('root') || document.getElementById('app');
      if (!root) throw new Error(`No story root element found for selector: ${{req.rootSelector}}`);
      window.__playwrightStoryProps = req.props;
      window.__ferriStoryProps = req.props;
      if (typeof window.__playwrightMountStory === 'function') {{
        await window.__playwrightMountStory(req.storyId, req.props, root, req.hooksConfig);
        return true;
      }}
      if (typeof window.__ferriMountStory === 'function') {{
        await window.__ferriMountStory(req.storyId, req.props, root, req.hooksConfig);
        return true;
      }}
      const nextHash = '#' + {encoded_fragment};
      if (window.location.hash !== nextHash) {{
        window.location.hash = nextHash;
      }} else {{
        window.dispatchEvent(new HashChangeEvent('hashchange'));
      }}
      return true;
    }})()"
  ))
}

/// Build the browser-side script that updates a mounted story's props.
///
/// # Errors
///
/// Returns a [`TestFailure`] if `request` cannot be serialized to JSON.
pub fn build_story_update_script(request: &StoryUpdateRequest) -> Result<String, TestFailure> {
  let json_lit = js_json_literal(request)?;
  Ok(format!(
    r"(async () => {{
      const req = JSON.parse({json_lit});
      const root = document.querySelector(req.rootSelector) || document.getElementById('root') || document.getElementById('app');
      if (!root) throw new Error(`No story root element found for selector: ${{req.rootSelector}}`);
      window.__playwrightStoryProps = req.props;
      window.__ferriStoryProps = req.props;
      if (typeof window.__playwrightUpdateStory === 'function') {{
        await window.__playwrightUpdateStory(req.storyId, req.props, root);
        return true;
      }}
      if (typeof window.__ferriUpdateStory === 'function') {{
        await window.__ferriUpdateStory(req.storyId, req.props, root);
        return true;
      }}
      if (typeof window.__playwrightMountStory === 'function') {{
        await window.__playwrightMountStory(req.storyId, req.props, root);
        return true;
      }}
      if (typeof window.__ferriMountStory === 'function') {{
        await window.__ferriMountStory(req.storyId, req.props, root);
        return true;
      }}
      window.dispatchEvent(new CustomEvent('ferri:story-update', {{ detail: req }}));
      return true;
    }})()"
  ))
}

/// Build the browser-side script that unmounts a mounted story.
///
/// # Errors
///
/// Returns a [`TestFailure`] if `request` cannot be serialized to JSON.
pub fn build_story_unmount_script(request: &StoryUnmountRequest) -> Result<String, TestFailure> {
  let json_lit = js_json_literal(request)?;
  Ok(format!(
    r"(async () => {{
      const req = JSON.parse({json_lit});
      const root = document.querySelector(req.rootSelector) || document.getElementById('root') || document.getElementById('app');
      if (typeof window.__playwrightUnmountStory === 'function') {{
        await window.__playwrightUnmountStory(req.storyId, root);
        return true;
      }}
      if (typeof window.__ferriUnmountStory === 'function') {{
        await window.__ferriUnmountStory(req.storyId, root);
        return true;
      }}
      if (typeof window.__ferriUnmount === 'function') {{
        await window.__ferriUnmount();
        return true;
      }}
      if (root) {{
        root.innerHTML = '';
      }}
      return true;
    }})()"
  ))
}

/// Handle to a mounted story wrapping its scoped [`ferridriver::Locator`],
/// supporting live prop updates ([`Self::update`]) and cleanup
/// ([`Self::unmount`]).
pub struct MountedStory {
  page: Arc<ferridriver::Page>,
  gallery_url: String,
  story_id: String,
  root_selector: String,
  locator: ferridriver::Locator,
}

impl MountedStory {
  /// Scoped locator pointing at the mounted story's root container.
  #[must_use]
  pub const fn locator(&self) -> &ferridriver::Locator {
    &self.locator
  }

  /// Consume the handle and return its underlying [`ferridriver::Locator`].
  #[must_use]
  pub fn into_locator(self) -> ferridriver::Locator {
    self.locator
  }

  /// Story ID that was mounted.
  #[must_use]
  pub fn story_id(&self) -> &str {
    &self.story_id
  }

  /// Gallery base URL this story is mounted in.
  #[must_use]
  pub fn gallery_url(&self) -> &str {
    &self.gallery_url
  }

  /// Root CSS selector wrapping this story.
  #[must_use]
  pub fn root_selector(&self) -> &str {
    &self.root_selector
  }

  /// Update the mounted story's props in place.
  ///
  /// # Errors
  ///
  /// Returns a [`TestFailure`] when serialization fails or the gallery update
  /// hook throws in the page.
  pub async fn update(&self, props: serde_json::Value) -> Result<(), TestFailure> {
    let request = StoryUpdateRequest {
      story_id: self.story_id.clone(),
      props,
      root_selector: self.root_selector.clone(),
    };
    let js = build_story_update_script(&request)?;
    self
      .page
      .evaluate(&js, ferridriver::protocol::SerializedArgument::default(), None)
      .await
      .map_err(|e| TestFailure::msg(format!("story `{}` update failed: {e}", self.story_id)))?;
    Ok(())
  }

  /// Unmount the mounted story and clean up its DOM container.
  ///
  /// # Errors
  ///
  /// Returns a [`TestFailure`] when serialization fails or the gallery unmount
  /// hook throws in the page.
  pub async fn unmount(&self) -> Result<(), TestFailure> {
    let request = StoryUnmountRequest {
      story_id: self.story_id.clone(),
      root_selector: self.root_selector.clone(),
    };
    let js = build_story_unmount_script(&request)?;
    self
      .page
      .evaluate(&js, ferridriver::protocol::SerializedArgument::default(), None)
      .await
      .map_err(|e| TestFailure::msg(format!("story `{}` unmount failed: {e}", self.story_id)))?;
    Ok(())
  }
}

/// Mount a story by ID from a gallery URL with optional JSON props.
///
/// Navigates to `<gallery_url>#<storyId>` when the page is not already on the
/// gallery document, invokes `window.__playwrightMountStory` /
/// `window.__ferriMountStory` (falling back to hash navigation), and returns a
/// [`MountedStory`] handle wrapping a scoped [`ferridriver::Locator`].
///
/// # Errors
///
/// Returns a [`TestFailure`] when navigation fails or mounting throws in the
/// gallery page.
pub async fn mount_story(
  page: &Arc<ferridriver::Page>,
  gallery_url: &str,
  story_id: &str,
  props: serde_json::Value,
) -> Result<MountedStory, TestFailure> {
  let options = StoryMountOptions::new().with_props(props);
  mount_story_with_options(page, gallery_url, story_id, &options).await
}

/// [`mount_story`] with full [`StoryMountOptions`] control (`hooks_config`,
/// `root_selector`, `force_navigate`, `navigation_timeout_ms`).
///
/// # Errors
///
/// Returns a [`TestFailure`] when navigation fails or mounting throws in the
/// gallery page.
pub async fn mount_story_with_options(
  page: &Arc<ferridriver::Page>,
  gallery_url: &str,
  story_id: &str,
  options: &StoryMountOptions,
) -> Result<MountedStory, TestFailure> {
  let request = StoryMountRequest::new(gallery_url, story_id, options);
  let current_url = page.url();
  let already_on_gallery =
    !options.force_navigate && gallery_document_url(&current_url) == gallery_document_url(&request.gallery_url);

  if !already_on_gallery {
    let mut goto_opts = ferridriver::options::GotoOptions::default();
    if let Some(timeout_ms) = options.navigation_timeout_ms {
      goto_opts.timeout = Some(timeout_ms);
    }
    page.goto(&request.target_url).options(goto_opts).await.map_err(|e| {
      TestFailure::msg(format!(
        "failed to navigate to story gallery `{}`: {e}",
        request.target_url
      ))
    })?;
  }

  let js = build_story_mount_script(&request)?;
  page
    .evaluate(&js, ferridriver::protocol::SerializedArgument::default(), None)
    .await
    .map_err(|e| TestFailure::msg(format!("mount_story `{story_id}` failed: {e}")))?;

  let locator = page.locator(&request.root_selector);
  Ok(MountedStory {
    page: Arc::clone(page),
    gallery_url: request.gallery_url,
    story_id: request.story_id,
    root_selector: request.root_selector,
    locator,
  })
}

/// Browser-side helper script implementing a lightweight Stories & Galleries
/// registry compatible with both `window.__playwrightMountStory` and
/// `window.__ferriMountStory`.
pub const INJECTED_STORY_GALLERY_JS: &str = r"
window.__ferriStories = window.__ferriStories || {};
window.__ferriRegisterStory = function(id, story) {
  window.__ferriStories[id] = story;
};
window.__ferriMountStory = async function(id, props, root, hooksConfig) {
  const story = window.__ferriStories[id];
  if (!story) throw new Error(`Story not registered: ${id}`);
  if (typeof story.mount === 'function') {
    return await story.mount(root, props || {}, hooksConfig || {});
  }
  return await story(root, props || {}, hooksConfig || {});
};
window.__ferriUpdateStory = async function(id, props, root) {
  const story = window.__ferriStories[id];
  if (!story) throw new Error(`Story not registered: ${id}`);
  if (typeof story.update === 'function') {
    return await story.update(root, props || {});
  }
  return await window.__ferriMountStory(id, props, root);
};
window.__ferriUnmountStory = async function(id, root) {
  const story = window.__ferriStories[id];
  if (story && typeof story.unmount === 'function') {
    await story.unmount(root);
  } else if (root) {
    root.innerHTML = '';
  }
};
window.__playwrightMountStory = window.__playwrightMountStory || window.__ferriMountStory;
window.__playwrightUpdateStory = window.__playwrightUpdateStory || window.__ferriUpdateStory;
window.__playwrightUnmountStory = window.__playwrightUnmountStory || window.__ferriUnmountStory;
";

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn builds_gallery_story_urls_preserving_query_and_replacing_fragment() {
    assert_eq!(
      build_story_url("http://127.0.0.1:3100/gallery.html", "button--primary"),
      "http://127.0.0.1:3100/gallery.html#button--primary"
    );
    assert_eq!(
      build_story_url("http://127.0.0.1:3100/gallery.html#old-story", "card/header:compact"),
      "http://127.0.0.1:3100/gallery.html#card/header:compact"
    );
    assert_eq!(
      build_story_url(
        "http://127.0.0.1:3100/gallery.html?theme=dark#stale",
        "dialog with spaces & #1"
      ),
      "http://127.0.0.1:3100/gallery.html?theme=dark#dialog%20with%20spaces%20%26%20%231"
    );
    assert_eq!(
      gallery_document_url("http://127.0.0.1:3100/gallery.html?theme=dark#story-1"),
      "http://127.0.0.1:3100/gallery.html?theme=dark"
    );

    let cfg = GalleryConfig::new("http://127.0.0.1:4000/stories")
      .with_root_selector("[data-story-root]")
      .with_navigation_timeout_ms(15_000);
    assert_eq!(
      cfg.story_url("counter--default"),
      "http://127.0.0.1:4000/stories#counter--default"
    );
    assert_eq!(cfg.root_selector, "[data-story-root]");
    assert_eq!(cfg.navigation_timeout_ms, Some(15_000));
  }

  #[test]
  fn ct_gallery_url_prefers_explicit_config_over_empty_values() {
    assert_eq!(
      ct_gallery_url(Some("  http://localhost:5173/gallery.html  ")),
      Some("http://localhost:5173/gallery.html".to_string())
    );
  }

  #[test]
  fn story_mount_options_and_request_serialize_protocol_cleanly() {
    let opts = StoryMountOptions::new()
      .with_props(serde_json::json!({ "label": "Save", "disabled": false }))
      .with_hook_config("locale", serde_json::json!("en-US"))
      .with_root_selector("#story-root")
      .with_force_navigate(true)
      .with_navigation_timeout_ms(5_000);

    assert_eq!(opts.effective_root_selector(), "#story-root");
    assert!(opts.force_navigate);
    assert_eq!(opts.navigation_timeout_ms, Some(5_000));

    let req = StoryMountRequest::new("http://127.0.0.1:3100/gallery", "button--save", &opts);
    let json = serde_json::to_value(&req).expect("serialize request");
    assert_eq!(json["storyId"], "button--save");
    assert_eq!(json["props"]["label"], "Save");
    assert_eq!(json["props"]["disabled"], false);
    assert_eq!(json["hooksConfig"]["locale"], "en-US");
    assert_eq!(json["galleryUrl"], "http://127.0.0.1:3100/gallery");
    assert_eq!(json["targetUrl"], "http://127.0.0.1:3100/gallery#button--save");
    assert_eq!(json["rootSelector"], "#story-root");

    let roundtrip: StoryMountRequest = serde_json::from_value(json).expect("deserialize request");
    assert_eq!(roundtrip, req);

    // Default null props normalize to `{}` on the wire.
    let default_opts = StoryMountOptions::default();
    assert_eq!(default_opts.effective_root_selector(), DEFAULT_STORY_ROOT_SELECTOR);
    let default_req = StoryMountRequest::new("http://127.0.0.1:3100/gallery", "empty", &default_opts);
    assert_eq!(default_req.props, serde_json::json!({}));
  }

  #[test]
  fn mount_update_and_unmount_scripts_escape_special_props_and_wire_both_hooks() {
    let opts = StoryMountOptions::new().with_props(serde_json::json!({
      "text": "hello `backtick` ${1+1} \"quotes\" \\slash\nline2",
    }));
    let mount_req = StoryMountRequest::new("http://127.0.0.1:3100/gallery.html", "modal--alert", &opts);
    let mount_js = build_story_mount_script(&mount_req).expect("mount script");
    assert!(mount_js.contains("__playwrightMountStory"), "{mount_js}");
    assert!(mount_js.contains("__ferriMountStory"), "{mount_js}");
    assert!(mount_js.contains("window.location.hash"), "{mount_js}");
    assert!(mount_js.contains("modal--alert"), "{mount_js}");

    let update_req = StoryUpdateRequest {
      story_id: "modal--alert".into(),
      props: serde_json::json!({ "open": true }),
      root_selector: DEFAULT_STORY_ROOT_SELECTOR.into(),
    };
    let update_js = build_story_update_script(&update_req).expect("update script");
    assert!(update_js.contains("__playwrightUpdateStory"), "{update_js}");
    assert!(update_js.contains("__ferriUpdateStory"), "{update_js}");

    let unmount_req = StoryUnmountRequest {
      story_id: "modal--alert".into(),
      root_selector: DEFAULT_STORY_ROOT_SELECTOR.into(),
    };
    let unmount_js = build_story_unmount_script(&unmount_req).expect("unmount script");
    assert!(unmount_js.contains("__playwrightUnmountStory"), "{unmount_js}");
    assert!(unmount_js.contains("__ferriUnmountStory"), "{unmount_js}");
    assert!(unmount_js.contains("__ferriUnmount"), "{unmount_js}");
  }
}
