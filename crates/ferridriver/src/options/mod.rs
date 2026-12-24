//! Option structs for the Page and Locator API.

pub use ferrijs_expect::pattern::{StringOrRegex, normalize_white_space};

macro_rules! aria_roles {
  ($( $variant:ident => $s:literal ),* $(,)?) => {
    /// ARIA role for `getByRole` — Playwright's `AriaRole` union. String
    /// literals convert via `From<&str>`; unknown strings become
    /// [`Role::Custom`] and flow to the selector engine unchanged (which
    /// reports them like any other unmatched role).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Role {
      $( #[doc = concat!("`", $s, "`")] $variant, )*
      /// A role string outside the WAI-ARIA set.
      Custom(String),
    }

    impl Role {
      #[must_use]
      pub fn as_str(&self) -> &str {
        match self {
          $( Self::$variant => $s, )*
          Self::Custom(s) => s,
        }
      }
    }

    impl From<&str> for Role {
      fn from(s: &str) -> Self {
        match s {
          $( $s => Self::$variant, )*
          other => Self::Custom(other.to_string()),
        }
      }
    }
  };
}

aria_roles! {
  Alert => "alert", AlertDialog => "alertdialog", Application => "application", Article => "article",
  Banner => "banner", Blockquote => "blockquote", Button => "button", Caption => "caption", Cell => "cell",
  Checkbox => "checkbox", Code => "code", ColumnHeader => "columnheader", Combobox => "combobox",
  Complementary => "complementary", ContentInfo => "contentinfo", Definition => "definition",
  Deletion => "deletion", Dialog => "dialog", Directory => "directory", Document => "document",
  Emphasis => "emphasis", Feed => "feed", Figure => "figure", Form => "form", Generic => "generic",
  Grid => "grid", GridCell => "gridcell", Group => "group", Heading => "heading", Img => "img",
  Insertion => "insertion", Link => "link", List => "list", Listbox => "listbox", ListItem => "listitem",
  Log => "log", Main => "main", Marquee => "marquee", Math => "math", Meter => "meter", Menu => "menu",
  Menubar => "menubar", MenuItem => "menuitem", MenuItemCheckbox => "menuitemcheckbox",
  MenuItemRadio => "menuitemradio", Navigation => "navigation", None => "none", Note => "note",
  Option => "option", Paragraph => "paragraph", Presentation => "presentation", ProgressBar => "progressbar",
  Radio => "radio", RadioGroup => "radiogroup", Region => "region", Row => "row", RowGroup => "rowgroup",
  RowHeader => "rowheader", Scrollbar => "scrollbar", Search => "search", SearchBox => "searchbox",
  Separator => "separator", Slider => "slider", SpinButton => "spinbutton", Status => "status",
  Strong => "strong", Subscript => "subscript", Superscript => "superscript", Switch => "switch",
  Tab => "tab", Table => "table", Tablist => "tablist", TabPanel => "tabpanel", Term => "term",
  Textbox => "textbox", Time => "time", Timer => "timer", Toolbar => "toolbar", Tooltip => "tooltip",
  Tree => "tree", TreeGrid => "treegrid", TreeItem => "treeitem",
}

impl From<String> for Role {
  fn from(s: String) -> Self {
    Self::from(s.as_str())
  }
}

impl std::fmt::Display for Role {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(self.as_str())
  }
}

/// Options for role-based locators (getByRole).
#[derive(Debug, Clone, Default)]
pub struct RoleOptions {
  /// `string | RegExp` — matches the element's accessible name.
  pub name: Option<StringOrRegex>,
  /// `string | RegExp` — matches the element's accessible description
  /// (Playwright 1.60). `exact` applies to both name and description.
  pub description: Option<StringOrRegex>,
  pub exact: Option<bool>,
  pub checked: Option<bool>,
  pub disabled: Option<bool>,
  pub expanded: Option<bool>,
  pub level: Option<i32>,
  pub pressed: Option<bool>,
  pub selected: Option<bool>,
  pub include_hidden: Option<bool>,
}

/// Options for text-based locators (getByText, getByLabel, etc.).
#[derive(Debug, Clone, Default)]
pub struct TextOptions {
  pub exact: Option<bool>,
}

/// Inner-locator reference for [`FilterOptions::has`] / [`FilterOptions::has_not`].
///
/// Accepts either a full [`crate::locator::Locator`] (Rust callers
/// constructing options programmatically) or a raw selector string
/// (NAPI/BDD callers that have already extracted the inner selector). Both
/// variants produce the same encoded `internal:has=` clause —
/// [`crate::locator::Locator`] additionally enables frame-equality checking at filter
/// construction time.
#[derive(Debug, Clone)]
pub enum LocatorLike {
  /// Full locator — preferred form for Rust callers. Enables same-page
  /// checks in [`crate::locator::Locator::filter`].
  Locator(crate::locator::Locator),
  /// Inner selector string verbatim. Used by NAPI/BDD where a full
  /// [`crate::locator::Locator`] cannot be materialized across the binding boundary.
  Selector(String),
}

impl LocatorLike {
  /// The selector string the filter encoder embeds into `internal:has=...`.
  #[must_use]
  pub fn as_selector(&self) -> &str {
    match self {
      Self::Locator(l) => l.selector(),
      Self::Selector(s) => s.as_str(),
    }
  }

  /// Full [`crate::locator::Locator`] if the caller supplied one, for
  /// frame-equality checks. Returns `None` for the `Selector` variant.
  #[must_use]
  pub fn as_locator(&self) -> Option<&crate::locator::Locator> {
    match self {
      Self::Locator(l) => Some(l),
      Self::Selector(_) => None,
    }
  }
}

/// The selector of `frame_locator`: text, or `None` for whichever frame has
/// a match.
#[derive(Debug, Clone, Default)]
pub struct FrameLocatorSelector(pub(crate) Option<String>);

macro_rules! frame_selectors {
  ($($from:ty: $value:ident => $selector:expr;)+) => {
    $(
      impl From<$from> for FrameLocatorSelector {
        fn from($value: $from) -> Self {
          Self($selector)
        }
      }
    )+
  };
}

frame_selectors! {
  &str: selector => Some(selector.to_owned());
  &String: selector => Some(selector.clone());
  String: selector => Some(selector);
  Option<&str>: selector => selector.map(str::to_owned);
}

impl From<crate::locator::Locator> for LocatorLike {
  fn from(l: crate::locator::Locator) -> Self {
    Self::Locator(l)
  }
}

impl From<&crate::locator::Locator> for LocatorLike {
  fn from(l: &crate::locator::Locator) -> Self {
    Self::Locator(l.clone())
  }
}

impl<O> From<crate::locator_builder::LocatorBuilder<O>> for LocatorLike {
  fn from(l: crate::locator_builder::LocatorBuilder<O>) -> Self {
    Self::Locator(l.into_locator())
  }
}

impl<O> From<&crate::locator_builder::LocatorBuilder<O>> for LocatorLike {
  fn from(l: &crate::locator_builder::LocatorBuilder<O>) -> Self {
    Self::Locator((**l).clone())
  }
}

impl From<String> for LocatorLike {
  fn from(s: String) -> Self {
    Self::Selector(s)
  }
}

impl From<&str> for LocatorLike {
  fn from(s: &str) -> Self {
    Self::Selector(s.to_string())
  }
}

impl From<&String> for LocatorLike {
  fn from(s: &String) -> Self {
    Self::Selector(s.clone())
  }
}

/// Script argument shape for [`crate::page::Page::add_init_script`] and
/// [`crate::context::BrowserContext::add_init_script`]. Accepts the
/// `Function | string | { path?, content? }` union.
///
/// The binding layer (NAPI / `QuickJS`) is responsible for the engine-local
/// step of extracting a JS function's source via `.toString()`; everything
/// else — reading file paths, JSON-serialising `arg`, composing the
/// `(body)(arg)` wrapper, the "cannot evaluate a string with arguments"
/// invariant — runs here in core.
#[derive(Debug, Clone)]
pub enum InitScriptSource {
  /// Pre-serialised JS function body (the result of `fn.toString()` on
  /// the caller's function). Rendered as `(body)(arg)` by
  /// [`evaluation_script`]; `arg` is JSON-stringified, missing `arg`
  /// renders as the literal `undefined`.
  Function { body: String },
  /// Script source code used verbatim. Passing `arg` alongside this form
  /// errors with "Cannot evaluate a string with arguments".
  Source(String),
  /// Path to an on-disk script file. Read at [`evaluation_script`] call
  /// time; a `//# sourceURL=<path>` comment is appended. Passing `arg`
  /// alongside errors.
  Path(std::path::PathBuf),
  /// Literal script content (from the `{ content }` bag variant).
  /// Semantically equivalent to [`Self::Source`]; kept as a distinct
  /// variant so callers can route the object shape losslessly.
  /// Passing `arg` alongside errors.
  Content(String),
}

impl From<String> for InitScriptSource {
  fn from(s: String) -> Self {
    Self::Source(s)
  }
}

impl From<&str> for InitScriptSource {
  fn from(s: &str) -> Self {
    Self::Source(s.to_string())
  }
}

impl From<std::path::PathBuf> for InitScriptSource {
  fn from(p: std::path::PathBuf) -> Self {
    Self::Path(p)
  }
}

/// Lower an [`InitScriptSource`] + optional JSON argument into the
/// wire-level source string the backend receives.
///
/// Semantics:
/// - [`InitScriptSource::Function`] + `arg` → `(body)(JSON.stringify(arg))`.
///   Absent `arg` renders as `undefined` (matches `Object.is(arg, undefined)`).
///   `null` passes through as `"null"`.
/// - [`InitScriptSource::Source`] / [`InitScriptSource::Content`] →
///   the raw source; `arg.is_some()` rejects with
///   `FerriError::InvalidArgument` ("Cannot evaluate a string with
///   arguments").
/// - [`InitScriptSource::Path`] → file contents followed by
///   `//# sourceURL=<path>` (newlines in the path are stripped so the
///   pragma stays on one line). Same `arg.is_some()` rejection.
///
/// # Errors
///
/// - `arg` is `Some` while `script` is `Source`, `Content`, or `Path`.
/// - `Path` refers to a file that cannot be read.
/// - `Function` + `arg` whose JSON serialisation fails.
pub fn evaluation_script(
  script: InitScriptSource,
  arg: Option<&serde_json::Value>,
) -> Result<String, crate::error::FerriError> {
  match script {
    InitScriptSource::Function { body } => {
      let arg_str = match arg {
        None => "undefined".to_string(),
        Some(v) => serde_json::to_string(v)?,
      };
      Ok(format!("({body})({arg_str})"))
    },
    InitScriptSource::Source(s) | InitScriptSource::Content(s) => {
      if arg.is_some() {
        return Err(crate::error::FerriError::invalid_argument(
          "arg",
          "Cannot evaluate a string with arguments",
        ));
      }
      Ok(s)
    },
    InitScriptSource::Path(p) => {
      if arg.is_some() {
        return Err(crate::error::FerriError::invalid_argument(
          "arg",
          "Cannot evaluate a string with arguments",
        ));
      }
      let source = std::fs::read_to_string(&p)?;
      let safe_path = p.display().to_string().replace('\n', "");
      Ok(format!("{source}\n//# sourceURL={safe_path}"))
    },
  }
}

/// The init-script source for `addInitScript(script, arg, { exposeFunctions:
/// true })`: the argument travels as JavaScript that rebuilds it, each
/// function in it calling back through the bindings controller.
///
/// # Errors
///
/// Returns an error unless `script` is a function, or if `arg` holds a
/// handle.
pub(crate) fn evaluation_script_exposing(
  script: InitScriptSource,
  arg: &crate::protocol::SerializedValue,
) -> Result<String, crate::error::FerriError> {
  match script {
    InitScriptSource::Function { body } => Ok(format!("({body})({})", arg.to_js_source()?)),
    InitScriptSource::Source(_) | InitScriptSource::Content(_) | InitScriptSource::Path(_) => {
      Err(crate::error::FerriError::invalid_argument(
        "script",
        "Passing functions requires the init script to be a function",
      ))
    },
  }
}

/// Options for filtering locators — used by both
/// `Locator::filter(options)` and the `Locator` constructor. Every field
/// maps directly to a corresponding injected-selector clause:
///
/// * `has_text` → ` >> internal:has-text=<escaped>`
/// * `has_not_text` → ` >> internal:has-not-text=<escaped>`
/// * `has` → ` >> internal:has=<JSON-encoded inner selector>`
/// * `has_not` → ` >> internal:has-not=<JSON-encoded inner selector>`
/// * `visible` → ` >> visible=true|false`
#[derive(Debug, Clone, Default)]
pub struct FilterOptions {
  /// Playwright: `hasText?: string | RegExp` — string is a
  /// case-insensitive substring match, regex matches element text.
  pub has_text: Option<StringOrRegex>,
  /// Playwright: `hasNotText?: string | RegExp`.
  pub has_not_text: Option<StringOrRegex>,
  pub has: Option<LocatorLike>,
  pub has_not: Option<LocatorLike>,
  /// When `Some(true)`, narrow to visible elements only. When `Some(false)`,
  /// narrow to non-visible elements. `None` means no visibility filter.
  pub visible: Option<bool>,
}

/// The strings an enumerated option is written as, in the order Playwright
/// lists them when it refuses another one.
macro_rules! option_names {
  ($ty:ident, $option:literal, $first:ident = $first_name:literal $(, $variant:ident = $name:literal)* $(,)?) => {
    impl $ty {
      const EXPECTED: &'static str = concat!($first_name $(, "|", $name)*);

      #[must_use]
      pub fn as_str(self) -> &'static str {
        match self {
          Self::$first => $first_name,
          $(Self::$variant => $name,)*
        }
      }

      /// Parse the value given for `option`, the name a refusal reports.
      ///
      /// # Errors
      ///
      /// [`crate::error::FerriError::InvalidOption`] when `value` names none of the variants.
      pub fn parse_option(option: &'static str, value: &str) -> crate::error::Result<Self> {
        match value {
          $first_name => Ok(Self::$first),
          $($name => Ok(Self::$variant),)*
          _ => Err(crate::error::FerriError::InvalidOption {
            option,
            expected: Self::EXPECTED,
          }),
        }
      }
    }

    impl std::fmt::Display for $ty {
      fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
      }
    }

    impl std::str::FromStr for $ty {
      type Err = crate::error::FerriError;

      fn from_str(value: &str) -> crate::error::Result<Self> {
        Self::parse_option($option, value)
      }
    }

    impl<'de> serde::Deserialize<'de> for $ty {
      fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
          .parse()
          .map_err(serde::de::Error::custom)
      }
    }
  };
}

/// Lifecycle milestone for navigation waits — Playwright's
/// `'load' | 'domcontentloaded' | 'networkidle' | 'commit'`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LoadState {
  #[default]
  Load,
  DomContentLoaded,
  NetworkIdle,
  Commit,
}

option_names!(
  LoadState,
  "waitUntil",
  Load = "load",
  DomContentLoaded = "domcontentloaded",
  NetworkIdle = "networkidle",
  Commit = "commit",
);

/// Element state for `waitFor` / `waitForSelector` — Playwright's
/// `'attached' | 'detached' | 'visible' | 'hidden'`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WaitState {
  Attached,
  Detached,
  #[default]
  Visible,
  Hidden,
}

option_names!(
  WaitState,
  "state",
  Attached = "attached",
  Detached = "detached",
  Visible = "visible",
  Hidden = "hidden",
);

/// Options for waiting operations.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WaitOptions {
  pub state: Option<WaitState>,
  pub timeout: Option<u64>,
  /// Playwright's `waitForSelector({ strict })`: more than one match is
  /// an error. Unset, a selector takes its first match unless the
  /// context has `strictSelectors`, and a locator is strict.
  pub strict: Option<bool>,
}

/// Playwright: `page.waitForURL(url, options?: { timeout?, waitUntil? })`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WaitForUrlOptions {
  pub timeout: Option<u64>,
  pub wait_until: Option<LoadState>,
}

/// Playwright: `frame.waitForNavigation(options?: { timeout?, url?,
/// waitUntil? })`.
#[derive(Debug, Clone, Default)]
pub struct WaitForNavigationOptions {
  pub timeout: Option<u64>,
  /// Only a navigation to a URL this matches ends the wait.
  pub url: Option<crate::url_matcher::UrlMatcher>,
  pub wait_until: Option<LoadState>,
}

/// Playwright: `frame.setContent(html, options?: { timeout?, waitUntil? })`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SetContentOptions {
  pub timeout: Option<u64>,
  pub wait_until: Option<LoadState>,
}

/// Playwright: `frame.addScriptTag(options?: { content?, path?, type?, url? })`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AddScriptTagOptions {
  /// Raw JavaScript for an inline script.
  pub content: Option<String>,
  /// A file whose content becomes an inline script.
  pub path: Option<std::path::PathBuf>,
  /// The script's `type`, `module` for an ES module.
  #[serde(rename = "type")]
  pub script_type: Option<String>,
  /// The `src` of an external script.
  pub url: Option<String>,
}

/// Playwright: `frame.addStyleTag(options?: { content?, path?, url? })`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AddStyleTagOptions {
  /// Raw CSS for an inline stylesheet.
  pub content: Option<String>,
  /// A file whose content becomes an inline stylesheet.
  pub path: Option<std::path::PathBuf>,
  /// The `href` of an external stylesheet.
  pub url: Option<String>,
}

/// Playwright: `page.waitForLoadState(state?, options?: { timeout? })`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WaitForLoadStateOptions {
  /// Which state to wait for. Default: [`LoadState::Load`].
  #[serde(skip)]
  pub state: Option<LoadState>,
  pub timeout: Option<u64>,
}

/// Playwright: `page.$(selector, options?: { strict? })`.
#[derive(Debug, Clone, Copy, Default)]
pub struct QuerySelectorOptions {
  /// Fail when the selector matches more than one element. Unset, the
  /// context's `strictSelectors` decides.
  pub strict: Option<bool>,
}

/// Playwright: `page.addInitScript(script, arg?)`.
#[derive(Debug, Clone, Default)]
pub struct AddInitScriptOptions {
  /// What the script, a function then, is called with.
  pub arg: Option<serde_json::Value>,
}

/// Playwright: `page.unrouteAll(options?: { behavior? })`.
#[derive(Debug, Clone, Default)]
pub struct UnrouteAllOptions {
  pub behavior: Option<UnrouteBehavior>,
}

/// Playwright: `locator.highlight(options?: { style? })`.
#[derive(Debug, Clone, Default)]
pub struct HighlightOptions {
  /// CSS for the box around the element.
  pub style: Option<HighlightStyle>,
}

/// Which cookies [`crate::BrowserContext::delete_cookie`] deletes.
#[derive(Debug, Clone, Default)]
pub struct DeleteCookieOptions {
  /// Only of this domain.
  pub domain: Option<String>,
}

/// What a page's performance trace records.
#[derive(Debug, Clone, Default)]
pub struct PageTracingOptions {
  /// Unset, [`crate::trace_categories::DEFAULT`], the set `DevTools` and
  /// Lighthouse use.
  pub categories: Option<Vec<String>>,
}

/// `LocatorEvaluateOptions` — only the `timeout` field today.
#[derive(Debug, Clone, Default)]
pub struct EvaluateOptions {
  pub timeout: Option<u64>,
}

/// Playwright's `TimeoutOptions`, the bag of `locator.textContent`,
/// `getAttribute`, `isChecked` and the other reads.
#[derive(Debug, Clone, Default)]
pub struct TimeoutOptions {
  /// How long to wait for the element (ms); `0` waits without limit.
  /// `None` is the page's default.
  pub timeout: Option<u64>,
}

/// The bag of `page.textContent(selector, options?)` and the other
/// selector reads: Playwright's `FrameTextContentOptions & TimeoutOptions`.
#[derive(Debug, Clone, Default)]
pub struct SelectorReadOptions {
  /// More than one match is an error. Unset, the context's
  /// `strictSelectors` decides.
  pub strict: Option<bool>,
  pub timeout: Option<u64>,
}

/// Rendering mode for `locator.ariaSnapshot` / `page.ariaSnapshot`.
/// Mirrors Playwright's `mode?: 'ai' | 'default'`
/// (`/tmp/playwright/packages/playwright-core/src/client/locator.ts:327`).
/// The vendored injected `AriaTreeOptions` also has `codegen` /
/// `autoexpect`, but those are not part of the public client surface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AriaSnapshotMode {
  /// Playwright default — stable YAML without volatile refs.
  #[default]
  Default,
  /// AI-optimized — includes `[ref=eN]` labels + generic roles.
  Ai,
}

impl AriaSnapshotMode {
  #[must_use]
  pub fn as_str(self) -> &'static str {
    match self {
      AriaSnapshotMode::Default => "default",
      AriaSnapshotMode::Ai => "ai",
    }
  }

  /// Parse the public mode string; unknown values fall back to `default`
  /// (Playwright server uses `mode ?? 'default'`).
  #[must_use]
  pub fn from_opt_str(s: Option<&str>) -> Self {
    match s {
      Some("ai") => AriaSnapshotMode::Ai,
      _ => AriaSnapshotMode::Default,
    }
  }
}

/// Options for `page.content(options?)` / `frame.content(options?)`:
/// Playwright's `{ includeShadow?: boolean }`, which serializes open
/// shadow roots as declarative `<template shadowrootmode>` children.
#[derive(Debug, Clone, Default)]
pub struct ContentOptions {
  pub include_shadow: Option<bool>,
}

/// Options for `locator.ariaSnapshot(options?)`. Mirrors Playwright's
/// `TimeoutOptions & { mode?: 'ai' | 'default', depth?: number, boxes?: boolean }`
/// (`/tmp/playwright/packages/playwright-core/src/client/locator.ts:327`).
#[derive(Debug, Clone, Default)]
pub struct AriaSnapshotOptions {
  pub mode: Option<AriaSnapshotMode>,
  /// Subtree depth limit passed to the injected `generateAriaTree`.
  pub depth: Option<i32>,
  /// Append each element's bounding box as `[box=x,y,width,height]`
  /// (Playwright 1.60) — useful for AI consumption.
  pub boxes: Option<bool>,
  /// Actionability/resolution timeout (ms). `None` = page default.
  pub timeout: Option<u64>,
}

/// Full `PageScreenshotOptions` surface — 13 fields. Includes the
/// `LocatorScreenshotOptions` subset for `Locator.screenshot()` (which
/// omits `full_page` and `clip` — the locator takes the screenshot of its
/// own element, not a pixel rectangle).
///
/// Semantics per field:
/// - `animations` — `"disabled"` pauses CSS/Web Animations during capture;
///   `"allow"` (default) leaves them untouched. Finite animations are
///   fast-forwarded to completion (fires `transitionend`); infinite ones
///   revert to initial state.
/// - `caret` — `"hide"` (default) hides the text caret; `"initial"`
///   keeps it visible.
/// - `clip` — pixel rectangle relative to the viewport (not full page).
///   Only meaningful for `Page::screenshot`; ignored by `Locator`.
/// - `full_page` — capture the entire scrollable page. Only meaningful
///   for `Page::screenshot`.
/// - `mask` — locators whose matches are overlaid with `mask_color`
///   before capture. Mirrors Playwright's `mask?: Locator[]`; the
///   selector string is extracted from each locator before backend
///   dispatch.
/// - `mask_color` — CSS color for the mask overlay. Defaults to pink
///   `#FF00FF`.
/// - `omit_background` — transparent background when `true`. Ignored for
///   `jpeg` / `jpg` (no alpha channel).
/// - `path` — if set, the captured bytes are also written to disk.
/// - `quality` — 0–100 for `jpeg` / `webp`. Ignored for `png`.
/// - `scale` — `"css"` for 1 pixel per CSS pixel; `"device"` (default)
///   for 1 pixel per device pixel (Retina captures are 2× bigger).
/// - `style` — raw CSS injected via `addStyleTag` before capture and
///   removed afterwards. Pierces shadow DOM and applies to subframes.
/// - `timeout` — max ms for the capture. `0` = no timeout.
/// - `format` — `"png"` (default), `"jpeg"`, or `"webp"`. Renamed from
///   the JS `type` field because `type` is reserved in Rust. For CDP
///   both `jpeg` and `webp` honour `quality`; `webp` additionally
///   supports transparency.
#[derive(Debug, Clone, Default)]
pub struct ScreenshotOptions {
  pub animations: Option<AnimationsMode>,
  pub caret: Option<CaretMode>,
  pub clip: Option<ClipRect>,
  pub full_page: Option<bool>,
  pub format: Option<ScreenshotFormat>,
  pub mask: Vec<crate::locator::Locator>,
  pub mask_color: Option<String>,
  pub omit_background: Option<bool>,
  pub path: Option<std::path::PathBuf>,
  pub quality: Option<i64>,
  pub scale: Option<ScreenshotScale>,
  pub style: Option<String>,
  pub timeout: Option<u64>,
  /// Automatically mask `<input type="password">` and secret-filled selectors.
  /// `None` defers to the page/context setting.
  pub auto_mask_secrets: Option<bool>,
}

/// Screenshot image format — Playwright's `type?: 'png' | 'jpeg' | 'webp'`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScreenshotFormat {
  #[default]
  Png,
  Jpeg,
  Webp,
}

option_names!(ScreenshotFormat, "type", Png = "png", Jpeg = "jpeg", Webp = "webp");

/// CSS-animation handling during a screenshot — Playwright's
/// `animations?: 'disabled' | 'allow'`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AnimationsMode {
  #[default]
  Allow,
  Disabled,
}

option_names!(AnimationsMode, "animations", Disabled = "disabled", Allow = "allow");

/// Text-caret handling during a screenshot — Playwright's
/// `caret?: 'hide' | 'initial'`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CaretMode {
  #[default]
  Hide,
  Initial,
}

option_names!(CaretMode, "caret", Hide = "hide", Initial = "initial");

/// Screenshot pixel scale — Playwright's `scale?: 'css' | 'device'`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScreenshotScale {
  #[default]
  Device,
  Css,
}

option_names!(ScreenshotScale, "scale", Css = "css", Device = "device");

/// Options for element screenshots: Playwright's
/// `LocatorScreenshotOptions` / `ElementHandleScreenshotOptions`, which
/// are [`ScreenshotOptions`] without `clip` and `fullPage`.
#[derive(Debug, Clone, Default)]
pub struct ElementScreenshotOptions {
  pub animations: Option<AnimationsMode>,
  pub caret: Option<CaretMode>,
  pub format: Option<ScreenshotFormat>,
  pub mask: Vec<crate::locator::Locator>,
  pub mask_color: Option<String>,
  /// Drop the default white backdrop so the capture keeps its
  /// transparency. Playwright's `omitBackground`; ignored for jpeg.
  pub omit_background: Option<bool>,
  pub path: Option<std::path::PathBuf>,
  pub quality: Option<i64>,
  pub scale: Option<ScreenshotScale>,
  pub style: Option<String>,
  pub timeout: Option<u64>,
  /// Automatically mask `<input type="password">` and secret-filled selectors.
  /// `None` defers to the page/context setting.
  pub auto_mask_secrets: Option<bool>,
}

/// Pixel-rectangle clip for [`ScreenshotOptions::clip`]. All values are in
/// CSS pixels relative to the viewport's top-left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipRect {
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
}

impl From<(f64, f64, f64, f64)> for ClipRect {
  fn from((x, y, width, height): (f64, f64, f64, f64)) -> Self {
    Self { x, y, width, height }
  }
}

/// Element bounding box in viewport coordinates.
#[derive(Debug, Clone, Copy)]
pub struct BoundingBox {
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
}

/// A 2D point, relative to the top-left corner of an element's padding box
/// (when used as [`DragAndDropOptions::source_position`] or
/// [`DragAndDropOptions::target_position`]), or in viewport coordinates in
/// other contexts. Used by `sourcePosition`, `targetPosition`, and click
/// `position`.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Deserialize)]
pub struct Point {
  pub x: f64,
  pub y: f64,
}

impl From<(f64, f64)> for Point {
  fn from((x, y): (f64, f64)) -> Self {
    Self { x, y }
  }
}

impl From<(i32, i32)> for Point {
  fn from((x, y): (i32, i32)) -> Self {
    Self {
      x: x.into(),
      y: y.into(),
    }
  }
}

/// Playwright: `page.addLocatorHandler(locator, handler, options?: { times?,
/// noWaitAfter? })`.
#[derive(Debug, Clone, Copy, Default)]
pub struct AddLocatorHandlerOptions {
  /// How often the handler runs before it is removed. `None` is no limit.
  pub times: Option<u32>,
  /// Go on without waiting for the overlay to be hidden.
  pub no_wait_after: Option<bool>,
}

/// Milliseconds accepted by action-builder timeout/delay setters. Converts
/// from a bare integer (`u64`, `u32`, `i32` with negatives clamped to `0`) or
/// a [`std::time::Duration`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeoutMs(pub u64);

impl From<u64> for TimeoutMs {
  fn from(ms: u64) -> Self {
    Self(ms)
  }
}

impl From<u32> for TimeoutMs {
  fn from(ms: u32) -> Self {
    Self(u64::from(ms))
  }
}

impl From<i32> for TimeoutMs {
  fn from(ms: i32) -> Self {
    Self(u64::try_from(ms).unwrap_or(0))
  }
}

impl From<std::time::Duration> for TimeoutMs {
  fn from(d: std::time::Duration) -> Self {
    Self(u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
  }
}

/// Mouse button for click/dblclick/mousedown/mouseup. The `"left" |
/// "right" | "middle"` union.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MouseButton {
  /// Primary button (default).
  #[default]
  Left,
  /// Context-menu button.
  Right,
  /// Scroll wheel button.
  Middle,
}

option_names!(MouseButton, "button", Left = "left", Right = "right", Middle = "middle",);

impl MouseButton {
  /// CDP `Input.dispatchMouseEvent.button` wire value.
  #[must_use]
  pub fn as_cdp(self) -> &'static str {
    match self {
      Self::Left => "left",
      Self::Right => "right",
      Self::Middle => "middle",
    }
  }

  /// `BiDi` `input.performActions.pointerDown.button` integer: `0=left`,
  /// `1=middle`, `2=right` (per W3C `WebDriver BiDi` pointer input spec).
  #[must_use]
  pub fn as_bidi(self) -> u8 {
    match self {
      Self::Left => 0,
      Self::Middle => 1,
      Self::Right => 2,
    }
  }

  /// Legacy native-`WebKit` mouse-button byte ordering: `0=left,
  /// 1=right, 2=middle` — distinct from the CDP / `BiDi` pointer spec.
  /// The current Playwright `WebKit` backend dispatches mouse events with
  /// CDP-style string buttons (`backend/webkit/input.rs` uses
  /// `MouseButton::as_cdp`), so this numeric accessor is no longer on a
  /// live dispatch path; retained for the documented ordering and its
  /// regression test.
  #[must_use]
  pub fn as_webkit(self) -> u8 {
    match self {
      Self::Left => 0,
      Self::Right => 1,
      Self::Middle => 2,
    }
  }

  /// Parse from string form. Returns `None` on unknown input.
  #[must_use]
  pub fn parse(s: &str) -> Option<Self> {
    s.parse().ok()
  }
}

/// Single keyboard modifier. The `Alt | Control | ControlOrMeta | Meta |
/// Shift` union. `ControlOrMeta` resolves at call time — see
/// [`Self::cdp_bit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
  Alt,
  Control,
  ControlOrMeta,
  Meta,
  Shift,
}

impl<'de> serde::Deserialize<'de> for Modifier {
  fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
    let s = String::deserialize(d)?;
    Self::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("Unknown modifier: {s}")))
  }
}

impl Modifier {
  /// Parse from string form. Returns `None` on unknown input.
  #[must_use]
  pub fn parse(s: &str) -> Option<Self> {
    match s {
      "Alt" => Some(Self::Alt),
      "Control" => Some(Self::Control),
      "ControlOrMeta" => Some(Self::ControlOrMeta),
      "Meta" => Some(Self::Meta),
      "Shift" => Some(Self::Shift),
      _ => None,
    }
  }

  /// CDP `Input.dispatchMouseEvent.modifiers` bitmask bit.
  /// `Alt=1`, `Control=2`, `Meta=4`, `Shift=8` (per CDP docs).
  /// `ControlOrMeta` collapses to `Meta` on macOS, `Control` elsewhere.
  #[must_use]
  pub fn cdp_bit(self) -> u8 {
    match self {
      Self::Alt => 1,
      Self::Control => 2,
      Self::Meta => 4,
      Self::Shift => 8,
      Self::ControlOrMeta => {
        if cfg!(target_os = "macos") {
          4
        } else {
          2
        }
      },
    }
  }
}

/// Fold a list of modifiers into the CDP bitmask expected by
/// `Input.dispatchMouseEvent.modifiers`.
#[must_use]
pub(crate) fn modifiers_bitmask(mods: &[Modifier]) -> u32 {
  let mut m = 0u32;
  for md in mods {
    m |= u32::from(md.cdp_bit());
  }
  m
}

/// Whether a pointer action scrolls its target into view first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionScroll {
  #[default]
  Auto,
  None,
}

impl ActionScroll {
  /// Playwright's `'auto' | 'none'`.
  #[must_use]
  pub fn parse(value: &str) -> Option<Self> {
    match value {
      "auto" => Some(Self::Auto),
      "none" => Some(Self::None),
      _ => None,
    }
  }
}

mod action;
mod context;
mod launch;
#[cfg(test)]
mod tests;
pub(crate) mod tls;

pub(crate) use action::pdf_paper_format_size;
pub use action::{
  BrowserCloseOptions, CheckOptions, ClickOptions, ContextCloseOptions, DblClickOptions, DispatchEventOptions,
  DragAndDropOptions, DropOptions, DropPayload, EmulateMediaOptions, FilePayload, FillOptions, HoverOptions,
  InputFiles, MediaOverride, PageCloseOptions, PdfMargin, PdfOptions, PdfSize, Polling, PressOptions,
  SelectOptionOptions, SelectOptionValue, SelectOptionValues, SetInputFilesOptions, TapOptions, TypeOptions,
  UnrouteBehavior, ViewportConfig, WaitForFunctionOptions,
};
pub use context::{
  BrowserContextOptions, CookiesOptions, FrameSelector, Geolocation, GrantPermissionsOptions, HighlightStyle,
  HttpCredentials, HttpCredentialsSend, IndexedDbDatabase, IndexedDbIndex, IndexedDbRecord, IndexedDbStore, NameValue,
  NetworkConditions, NewPageOptions, OpfsEntry, OpfsEntryKind, OriginState, ProxyConfig, RecordHarContent,
  RecordHarMode, RecordHarOptions, RouteOptions, ServiceWorkerPolicy, StorageState, StorageStateInput,
  StorageStateOptions, ViewportOption, ViewportSize, WebStorageKind, matching_http_credentials,
};
pub(crate) use launch::construct_url_with_base;
pub use launch::{
  AutoConnectOptions, BrowserKind, BrowserSelection, BrowserTypeOptions, ChromiumTransport, ConnectOptions,
  ConnectOverCdpOptions, GotoOptions, IgnoreDefaultArgs, InstanceOverrides, LaunchOptions,
  LaunchPersistentContextOptions, LaunchPlan, NavigationOptions, RecordVideoOptions, VideoSize,
};
pub use tls::{ClientCertificate, LoadedClientCertificate, append_chromium_spki_flag};
pub use tls::{chromium_spki_flag, spki_sha256_from_pem};
pub(crate) use tls::{matching_client_certificate, reqwest_root_certificates, spki_list_from_ca_certs};

#[cfg(test)]
mod ergonomics_tests {
  use super::*;

  #[test]
  fn timeout_ms_accepts_untyped_u32_i32_u64_and_clamps_negatives() {
    assert_eq!(TimeoutMs::from(2_000), TimeoutMs(2_000));
    assert_eq!(TimeoutMs::from(2_000u32), TimeoutMs(2_000));
    assert_eq!(TimeoutMs::from(2_000u64), TimeoutMs(2_000));
    assert_eq!(TimeoutMs::from(-500i32), TimeoutMs(0));
    assert_eq!(TimeoutMs::from(std::time::Duration::from_secs(3)), TimeoutMs(3_000));
  }

  #[test]
  fn polling_accepts_untyped_u32_i32_and_clamps_negatives() {
    assert_eq!(Polling::from(50), Polling::Interval(50));
    assert_eq!(Polling::from(50u32), Polling::Interval(50));
    assert_eq!(Polling::from(50u64), Polling::Interval(50));
    assert_eq!(Polling::from(-10i32), Polling::Interval(0));
  }

  #[test]
  fn viewport_option_converts_from_tuple_and_config() {
    assert_eq!(
      ViewportOption::from((1280, 720)),
      ViewportOption::Size {
        width: 1280,
        height: 720,
      }
    );
    let cfg = ViewportConfig {
      width: 800,
      height: 600,
      ..ViewportConfig::default()
    };
    assert_eq!(
      ViewportOption::from(cfg),
      ViewportOption::Size {
        width: 800,
        height: 600,
      }
    );
  }

  #[test]
  fn storage_state_input_converts_from_paths_and_storage_state() {
    assert!(matches!(
      StorageStateInput::from("auth.json"),
      StorageStateInput::Path(ref p) if p == std::path::Path::new("auth.json")
    ));
    assert!(matches!(
      StorageStateInput::from(String::from("state.json")),
      StorageStateInput::Path(ref p) if p == std::path::Path::new("state.json")
    ));
    assert!(matches!(
      StorageStateInput::from(std::path::PathBuf::from("dir/state.json")),
      StorageStateInput::Path(ref p) if p == std::path::Path::new("dir/state.json")
    ));
    let state = StorageState {
      cookies: Vec::new(),
      origins: Vec::new(),
      credentials: None,
    };
    assert!(matches!(
      StorageStateInput::from(&state),
      StorageStateInput::Inline(ref v) if v.get("cookies").is_some()
    ));
    assert!(matches!(
      StorageStateInput::from(state),
      StorageStateInput::Inline(ref v) if v.get("origins").is_some()
    ));
  }

  #[test]
  fn media_override_converts_from_str_and_string() {
    assert_eq!(MediaOverride::from("dark"), MediaOverride::Set("dark".to_owned()));
    assert_eq!(
      MediaOverride::from(String::from("print")),
      MediaOverride::Set("print".to_owned())
    );
  }
}
