//! Shared canonical data model for live visual UI annotations, 3-tier
//! provenance resolution, closed-loop visual verification, and remote parity.

use super::flow::{Flow, FlowEdit, FlowReplay, FlowView};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Capability level for live visual annotation on a given page backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotateSupport {
  /// Everything works. In Chromium pins also say where event handlers and CSS rules are written.
  Full,
  /// Lightpanda, which draws nothing.
  Unsupported,
}

/// What kind of visual selection a pin represents.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationKind {
  /// A single DOM element clicked by the human.
  #[default]
  Element,
  /// A user-dragged rectangular region spanning one or more elements.
  Region,
  /// A highlighted text range inside an element (e.g., typo / copy tweak).
  TextSelection,
  /// What the person did, step by step, rather than a place on the page.
  Flow,
}

/// Lightweight developer intent tag controlling verification semantics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationIntent {
  /// General UI change or polish request.
  #[default]
  Fix,
  /// Alignment, sizing, spacing, or responsive layout adjustment.
  Layout,
  /// Text / copy / typography edit.
  Copy,
  /// Functional or visual bug (enforces zero post-settle errors).
  Bug,
  /// Exploratory question (verification does not expect visual mutation).
  Question,
}

/// Lifecycle state of an annotation batch inside [`super::store::AnnotationStore`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationBatchState {
  /// Queued by the human, not yet acknowledged/verified by the agent.
  #[default]
  Pending,
  /// Read / claimed by an agent.
  Acknowledged,
  /// Closed-loop verification passed. A failed run leaves the batch acknowledged.
  Verified,
  /// Dismissed / archived.
  Dismissed,
}

/// Axis-aligned rectangle in CSS viewport pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportRect {
  pub x: f64,
  pub y: f64,
  pub width: f64,
  pub height: f64,
}

impl ViewportRect {
  /// Returns `true` when both width and height are strictly positive.
  #[must_use]
  pub fn is_non_empty(self) -> bool {
    self.width > 0.0 && self.height > 0.0
  }

  /// Intersects two rectangles, returning `None` if disjoint.
  #[must_use]
  pub fn intersect(self, other: Self) -> Option<Self> {
    let x1 = self.x.max(other.x);
    let y1 = self.y.max(other.y);
    let x2 = (self.x + self.width).min(other.x + other.width);
    let y2 = (self.y + self.height).min(other.y + other.height);
    let w = x2 - x1;
    let h = y2 - y1;
    if w > 0.0 && h > 0.0 {
      Some(Self {
        x: x1,
        y: y1,
        width: w,
        height: h,
      })
    } else {
      None
    }
  }
}

/// Single frame in a component/owner call stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerFrame {
  /// Component name (e.g., `"CheckoutFooter"` or `"PrimaryButton"`).
  pub component: String,
  /// Execution environment when known (e.g., `"Server"`, `"Edge"`, `"Client"`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub env: Option<String>,
  /// Verified workspace-relative path (canonicalized strictly inside workspace root).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub workspace_file: Option<String>,
  /// Raw source URL / path (untrusted page metadata; never read blindly).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub untrusted_source_url: Option<String>,
  /// 1-based source line number.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub line: Option<u32>,
  /// 1-based source column number.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub column: Option<u32>,
}

/// Source location of a framework-delegated or DOM event handler (`onClick`, `onSubmit`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandlerProvenance {
  /// Event or prop name (e.g., `"onClick"`, `"onSubmit"`, `"click"`).
  pub event: String,
  /// Framework or source mechanism (`"react"`, `"vue"`, `"svelte"`, `"solid"`, `"dom"`).
  pub source: String,
  /// Function name when available.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub function_name: Option<String>,
  /// Verified workspace-relative path.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub workspace_file: Option<String>,
  /// Raw untrusted URL / source path.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub untrusted_source_url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub line: Option<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub column: Option<u32>,
}

/// Tier-1 framework component & event-handler provenance.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProvenance {
  /// Detected framework (`"react"`, `"vue"`, `"svelte"`, `"astro"`, `"angular"`, `"solid"`, `"web-component"`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub framework: Option<String>,
  /// Closest component or element definition.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub component: Option<OwnerFrame>,
  /// Owner call-site chain (from immediate owner upward, distinguishing call site from UI primitive).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub owner_stack: Vec<OwnerFrame>,
  /// Nearest `<astro-island>` host metadata when inside an Astro island.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub island: Option<OwnerFrame>,
  /// Attached framework-delegated or native event handlers.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub handlers: Vec<HandlerProvenance>,
}

/// Single matched or inherited CSS rule with optional source-map provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CssRuleMatch {
  pub selector: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub layer: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub media: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub container_query: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pseudo: Option<String>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub inherited: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub workspace_file: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub untrusted_source_url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub line: Option<u32>,
  /// Effective `property: value` declarations from this rule.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub declarations: Vec<(String, String)>,
}

/// Resolved CSS custom property / design token (`--*`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignTokenMatch {
  pub name: String,
  pub value: String,
  /// CSS property referencing this token or matched against it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub property: Option<String>,
  /// `true` when suggested as nearest `:root`/`@theme` token for a raw literal value.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub suggested: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub workspace_file: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub untrusted_source_url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub line: Option<u32>,
}

/// Compact box-model and overflow summary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxModelSummary {
  pub width: f64,
  pub height: f64,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub padding: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub margin: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub border: Option<String>,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub overflow_x: bool,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub overflow_y: bool,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub small_touch_target: bool,
}

/// Sibling layout & alignment geometry relative to parent container.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiblingAlignment {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub parent_display: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub flex_direction: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub align_items: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub justify_content: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub gap: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub grid_template_columns: Option<String>,
  pub sibling_index: usize,
  pub sibling_count: usize,
  /// Vertical top/center misalignment relative to nearest sibling (`px`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub baseline_delta_px: Option<f64>,
  /// Sibling heights for quick visual parity checks.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub sibling_heights_px: Vec<f64>,
  /// Measured gaps between adjacent siblings (`px`).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub measured_gaps_px: Vec<f64>,
}

/// Tier-2 CSS, design-token, box-model, and sibling-layout provenance.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CssProvenance {
  /// Compact class list (Tailwind utilities compacted instead of 30+ generated rules).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub classes: Vec<String>,
  /// Key computed styles (`display`, `fontSize`, `fontWeight`, `color`, `backgroundColor`, `borderRadius`, `padding`, `margin`, `gap`, `position`, `zIndex`, `opacity`, `lineHeight`).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub computed: Vec<(String, String)>,
  /// Authored matched & winning inherited CSS rules (non-UA, `--tw-*` filtered).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub rules: Vec<CssRuleMatch>,
  /// Referenced and suggested CSS custom property design tokens.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tokens: Vec<DesignTokenMatch>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub box_model: Option<BoxModelSummary>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub layout: Option<SiblingAlignment>,
  /// Approximate WCAG foreground/background contrast ratio when resolvable.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub contrast_ratio: Option<f64>,
}

/// Secret-redacted recent failed HTTP/GraphQL request attached as causal bug context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CausalNetworkFailure {
  pub method: String,
  pub url: String,
  pub status: u16,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub resource_type: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub failure_text: Option<String>,
}

/// Recent console error or uncaught page error attached as causal bug context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CausalConsoleError {
  pub kind: String,
  pub text: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub line: Option<u32>,
}

/// Recent failed network/console events observed immediately prior to pin drop.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CausalContext {
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub failed_requests: Vec<CausalNetworkFailure>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub console_errors: Vec<CausalConsoleError>,
}

/// Tier-3 semantic & resilient target descriptor (always emitted, even on prod/minified sites).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinTarget {
  /// Playwright-grade interactive locator (may retarget child icon to parent button; great for test graduation).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub interactive_locator: Option<String>,
  /// Exact non-retargeting selector used for Mode C re-location & pixel crops.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exact_selector: Option<String>,
  /// Frame chain when inside an iframe (`iframe[src*="..."] >> ...`).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub frame_path: Vec<String>,
  pub tag: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub test_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub role: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessible_name: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub states: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub inner_text: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub selected_text: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub outer_html: Option<String>,
  /// Bounding rectangle in CSS viewport pixels at capture time.
  pub rect: ViewportRect,
  /// Whether target (or an ancestor) is `position: fixed` / `sticky`.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_fixed: bool,
  /// Summary of top intersecting child elements for `AnnotationKind::Region`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub region_children: Vec<String>,
}

/// Optional author attribution for collaborative or multi-user annotation surfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationAuthor {
  pub id: String,
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub color: Option<String>,
}

/// An element a pin is about besides its main target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelatedElement {
  pub target: PinTarget,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub source: Option<SourceProvenance>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub css: Option<CssProvenance>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub baseline: Option<PinBaseline>,
}

/// One property the person changed on the live page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinEdit {
  /// CSS property in kebab case, or `text` for the element's own text.
  pub property: String,
  /// Computed value before the change.
  pub before: String,
  /// Computed value with the change applied.
  pub after: String,
}

/// Where a sent pin stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinStatus {
  /// Nobody has settled it.
  #[default]
  Open,
  /// The agent asked something and waits for the person.
  Question,
  /// The agent says it is done.
  Resolved,
  /// The agent will not do it, and said why.
  Dismissed,
}

/// Who wrote a [`PinMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
  Human,
  Agent,
}

/// One message about a sent pin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinMessage {
  pub role: MessageRole,
  pub text: String,
  /// Person who wrote it, on surfaces that know.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub author: Option<AnnotationAuthor>,
  pub created_at_ms: u64,
  /// Whether an agent has been handed this human message.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub delivered: bool,
}

/// A single human-placed visual annotation pin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotation {
  /// Stable ID within batch (e.g., `"pin_1"`).
  pub id: String,
  /// 1-based visual badge number rendered on `annotated.png` (`#1`, `#2`, ...).
  pub number: u32,
  pub kind: AnnotationKind,
  pub intent: AnnotationIntent,
  /// Trusted human-typed instruction captured from the isolated closed-shadow HUD.
  pub note: String,
  /// Whether the note was verified to originate from an `isTrusted` input to the HUD.
  #[serde(default)]
  pub trusted_human_input: bool,
  /// Optional author attribution (e.g., remote collaborator identity).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub author: Option<AnnotationAuthor>,
  pub target: PinTarget,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub source: Option<SourceProvenance>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub css: Option<CssProvenance>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub causal: Option<CausalContext>,
  /// What the note is about for [`AnnotationKind::Flow`]. For a pin, what the person did in the
  /// document before dropping it, if anything.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub flow: Option<Box<Flow>>,
  /// Document URL at drop time. A batch may hold pins from several pages.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page_url: Option<String>,
  /// URI of the annotated screenshot showing this pin, set when the pin was dropped
  /// on another page or scroll position than the batch's `annotated_image_uri`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub drop_crop_artifact: Option<String>,
  /// Clean PNG `target.rect` is relative to, set together with `drop_crop_artifact`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub before_clean_path: Option<PathBuf>,
  /// State at drop time that verification compares against.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub baseline: Option<PinBaseline>,
  /// Further elements the note is about, for "make these match" kinds of requests.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub related: Vec<RelatedElement>,
  /// Changes the person tried on the live page and wants made.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub edits: Vec<PinEdit>,
  /// Screenshot with `edits` applied.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proposed_image_uri: Option<String>,
  /// Freehand strokes, as points in the same viewport pixels as `target.rect`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub strokes: Vec<Vec<(f64, f64)>>,
  /// Where the pin stands between the person and the agent.
  #[serde(default)]
  pub status: PinStatus,
  /// Messages exchanged about the pin after it was sent.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub thread: Vec<PinMessage>,
  /// Unix epoch milliseconds when the pin was dropped.
  pub created_at_ms: u64,
}

/// A submitted or queued batch of visual annotations for a page state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationBatch {
  /// Unique batch identifier (e.g., `"ann_01"`).
  pub id: String,
  pub state: AnnotationBatchState,
  pub url: String,
  pub title: String,
  pub viewport_width: f64,
  pub viewport_height: f64,
  pub device_pixel_ratio: f64,
  /// Optional prompt shown to the human during Mode A collect.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub prompt: Option<String>,
  pub pins: Vec<Annotation>,
  /// Clean full-viewport PNG captured before compositing badges (baseline for Mode C).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub before_clean_path: Option<PathBuf>,
  /// Single-RTT Rust-composited PNG with numbered `#1`/`#2` callout boxes.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub annotated_image_path: Option<PathBuf>,
  /// Relative artifact URIs (`artifact://...`) when persisted under an MCP output dir.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub before_clean_uri: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub annotated_image_uri: Option<String>,
  /// Set to `true` if the HUD noticed the page tampering with it.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub tampered: bool,
  /// Unix epoch milliseconds when the batch was created.
  pub created_at_ms: u64,
  /// Monotonic console/network baseline index at capture time (for post-settle checks).
  #[serde(default)]
  pub console_error_baseline: usize,
  #[serde(default)]
  pub page_error_baseline: usize,
  /// Last closed-loop verification report, if verified.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub last_verification: Option<VerifyReport>,
}

/// What to do with the recording of a flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowRequest {
  Start,
  /// End the recording and stage its flow, to be edited and sent like a pin.
  Stop,
  /// End the recording without keeping it.
  Discard,
  /// Stage a flow of what was done in the last minutes, recorded or not.
  Recent,
}

/// Options for Mode A (`collect`) and Mode B (`enable`) annotation sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotateOptions {
  /// Optional banner prompt shown inside the HUD pill.
  #[serde(default)]
  pub prompt: Option<String>,
  /// Timeout in milliseconds for blocking Mode A collection (default: `300_000` ms).
  #[serde(default = "default_collect_timeout_ms")]
  pub timeout_ms: u64,
  /// Optional workspace root used to canonicalize verified `workspace_file` paths.
  #[serde(default)]
  pub workspace_root: Option<PathBuf>,
  /// Directory where clean/annotated/verify PNGs are persisted.
  #[serde(default)]
  pub artifact_dir: Option<PathBuf>,
  /// Whether to attempt Tier-1/Tier-2 CDP source-map & CSS resolution (default: `true`).
  #[serde(default = "default_true")]
  pub resolve_sources: bool,
  /// Whether to attach causal failed-network & console-error context (default: `true`).
  #[serde(default = "default_true")]
  pub include_causal_context: bool,
}

const fn default_collect_timeout_ms() -> u64 {
  300_000
}

const fn default_true() -> bool {
  true
}

impl Default for AnnotateOptions {
  fn default() -> Self {
    Self {
      prompt: None,
      timeout_ms: default_collect_timeout_ms(),
      workspace_root: None,
      artifact_dir: None,
      resolve_sources: true,
      include_causal_context: true,
    }
  }
}

/// Options for Mode C closed-loop visual verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyOptions {
  /// Max milliseconds to wait for HMR/layout/animation settle (default: `3_000` ms).
  #[serde(default = "default_settle_timeout_ms")]
  pub settle_timeout_ms: u64,
  /// Run a brief `390x844` mobile viewport overflow check and restore viewport (default: `false`).
  #[serde(default)]
  pub check_mobile_overflow: bool,
  /// Do recorded steps again on any site. Without it they are only done again on this machine and
  /// its network, since they may order, send or delete something.
  #[serde(default)]
  pub replay_anywhere: bool,
  /// Also emit a graduated `ferridriver` test & BDD regression snippet (default: `false`).
  #[serde(default)]
  pub graduate: bool,
  /// Directory where `verify-*.png` Before|After composites are persisted.
  #[serde(default)]
  pub artifact_dir: Option<PathBuf>,
}

const fn default_settle_timeout_ms() -> u64 {
  3_000
}

impl Default for VerifyOptions {
  fn default() -> Self {
    Self {
      settle_timeout_ms: default_settle_timeout_ms(),
      check_mobile_overflow: false,
      replay_anywhere: false,
      graduate: false,
      artifact_dir: None,
    }
  }
}

/// Outcome of re-locating a single pin during Mode C verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinVerifyStatus {
  /// Pin uniquely re-located, changed since capture (unless it is a question), and no guardrail
  /// regressed.
  Verified,
  /// Pin uniquely re-located, but nothing about it changed since capture.
  Unchanged,
  /// Something about the pin changed, but not everything it asks for: a tried edit is not
  /// made, or an element that should be gone is still there.
  Incomplete,
  /// Pin uniquely re-located, but one or more guardrails regressed.
  Regressed,
  /// Target element is no longer in the DOM (e.g., intentionally removed).
  Removed,
  /// The pinned element could not be told apart from others, or the pin could not be compared.
  Ambiguous,
  /// The pin was dropped on another page than the one being verified, and was not judged.
  OtherPage,
}

/// A guardrail that can already be tripped when a pin is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardrailKind {
  HorizontalOverflow,
  ElementClipped,
  ContentSpills,
  ZeroSize,
  ContrastFailed,
}

/// What a pin looked like when it was dropped, for telling what the edit changed and which
/// problems it did not cause.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinBaseline {
  /// `performance.timeOrigin` of the document, which a reload changes.
  pub document_origin_ms: f64,
  pub scroll_x: f64,
  pub scroll_y: f64,
  pub viewport_width: f64,
  pub viewport_height: f64,
  pub horizontal_overflow: bool,
  /// Hashes of the console and page error texts the document had already reported.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub known_errors: Vec<u32>,
  /// `None` when no selector of the pin found it again right after the drop.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub element: Option<ElementBaseline>,
}

/// Fingerprint of a pinned element. Hashes keep page text out of the batch.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ElementBaseline {
  /// Text and authored attributes (`href`, `src`, `alt`, `aria-label`, ...).
  pub identity: u32,
  /// Identities of the parent's children with the same tag, this element included.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub siblings: Vec<u32>,
  /// Computed styles that do not depend on the viewport size.
  pub style: u32,
  /// Position within the parent, unaffected by scrolling.
  pub offset_x: f64,
  pub offset_y: f64,
  pub width: f64,
  pub height: f64,
  /// Whether the pointer was over it, which `:hover` styles depend on.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub hovered: bool,
  /// Guardrails the element already tripped.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub tripped: Vec<GuardrailKind>,
}

/// Factual bounding-box change between Before and After.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeometryDelta {
  pub before: ViewportRect,
  pub after: ViewportRect,
  pub dx: f64,
  pub dy: f64,
  pub dw: f64,
  pub dh: f64,
}

/// Single computed-style property change between Before and After.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StyleDelta {
  pub property: String,
  pub before: String,
  pub after: String,
}

/// A change to try on the live page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditRequest {
  /// CSS property in kebab case, or `text`.
  pub property: String,
  pub value: String,
}

/// Whether the page now has the value the person asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditCheck {
  pub property: String,
  pub wanted: String,
  pub actual: String,
  pub met: bool,
}

/// Invariant regression guardrails evaluated post-settle.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
  clippy::struct_excessive_bools,
  reason = "independent orthogonal boolean guardrail flags serialized directly to JSON"
)]
pub struct GuardrailReport {
  pub horizontal_overflow: bool,
  pub element_clipped: bool,
  /// Something in the element is laid out past its box and over its neighbours.
  #[serde(default)]
  pub content_spills: bool,
  pub zero_size: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub contrast_ratio: Option<f64>,
  pub contrast_failed: bool,
  pub post_settle_console_errors: usize,
  pub post_settle_page_errors: usize,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub mobile_horizontal_overflow: Option<bool>,
  /// Tripped guardrails that were already tripped at capture. They do not fail the check.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub preexisting: Vec<GuardrailKind>,
  /// Problems that appeared since capture.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub issues: Vec<String>,
}

impl GuardrailReport {
  /// Returns `true` when zero guardrail regressions were detected.
  #[must_use]
  pub fn passed(&self) -> bool {
    let regressed = |tripped: bool, kind: GuardrailKind| tripped && !self.preexisting.contains(&kind);
    !regressed(self.horizontal_overflow, GuardrailKind::HorizontalOverflow)
      && !regressed(self.element_clipped, GuardrailKind::ElementClipped)
      && !regressed(self.content_spills, GuardrailKind::ContentSpills)
      && !regressed(self.zero_size, GuardrailKind::ZeroSize)
      && !regressed(self.contrast_failed, GuardrailKind::ContrastFailed)
      && self.post_settle_console_errors == 0
      && self.post_settle_page_errors == 0
      && !self.mobile_horizontal_overflow.unwrap_or(false)
      && self.issues.is_empty()
  }
}

/// Mode C verification result for a single pin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinVerifyResult {
  pub pin_id: String,
  pub number: u32,
  pub status: PinVerifyStatus,
  /// Whether the pinned element (or region) was found again.
  #[serde(default)]
  pub relocated: bool,
  /// Whether its geometry, styles, content or pixels differ from capture. `None` when there was
  /// nothing to compare.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub changed: Option<bool>,
  /// Whether no guardrail regressed.
  #[serde(default)]
  pub healthy: bool,
  /// Strategy that uniquely matched (`"exact_selector"`, `"test_id"`, `"aria"`,
  /// `"interactive_locator"`), `"sibling_content"` when the element moved among its siblings, or
  /// `"region"`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub matched_by: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub geometry_delta: Option<GeometryDelta>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub style_deltas: Vec<StyleDelta>,
  /// Percentage of changed pixels around the target, before and after (`0.0..=100.0`). `None` when
  /// the two screenshots are not comparable.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pixel_diff_percent: Option<f64>,
  /// Whether each of the pin's `edits` was made, in the same order.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub edits: Vec<EditCheck>,
  /// Verdict on each of the pin's `related` elements, in the same order.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub related: Vec<PinVerifyStatus>,
  /// How doing the flow again went, for a pin that is one.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub replay: Option<FlowReplay>,
  pub guardrails: GuardrailReport,
}

/// Optional durable regression snippet graduated from a verified annotation batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraduatedCheck {
  /// Runnable `ferridriver-script` JS assertion snippet.
  pub script: String,
  /// Equivalent Gherkin scenario snippet for `run_bdd`.
  pub bdd: String,
}

/// Full Mode C closed-loop visual verification report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
  pub batch_id: String,
  pub passed: bool,
  pub verified_at_ms: u64,
  pub pins: Vec<PinVerifyResult>,
  pub guardrails: GuardrailReport,
  /// Single side-by-side `Before | After` composite PNG path.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub before_after_path: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub before_after_uri: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub graduated: Option<GraduatedCheck>,
}

/// Runtime discovery descriptor written by `ferridriver annotate [url]` (`0600`, loopback-only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotateDiscoveryDescriptor {
  pub ws_endpoint: String,
  pub pid: u32,
  pub url: String,
  pub started_at_ms: u64,
  /// Where the window's process leaves feedback for a server.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub inbox: Option<PathBuf>,
}

/// Runtime descriptor for a local loopback annotation event bridge (`0600`, `127.0.0.1` only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotateEventDescriptor {
  pub pid: u32,
  pub session: String,
  pub port: u16,
  pub token: String,
  pub started_at_ms: u64,
}

/// Surface-agnostic input payload for staging or one-shot submitting an annotation pin.
///
/// Remote viewers (canvas/WebRTC/Wayland) and SDK callers can pass just `(client_x, client_y)`
/// or `rect` plus `note`; `ferridriver` resolves the target DOM element, bounding box, and
/// 3-tier provenance purely over CDP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinInput {
  /// Optional caller-supplied pin ID (auto-generated when `None` or empty).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pin_id: Option<String>,
  /// Pin selection kind (`element`, `region`, or `text_selection`).
  #[serde(default)]
  pub kind: AnnotationKind,
  /// Lightweight developer intent tag (`fix`, `layout`, `copy`, `bug`, `question`).
  #[serde(default)]
  pub intent: AnnotationIntent,
  /// Human-typed annotation instruction / note.
  #[serde(default)]
  pub note: String,
  /// Viewport CSS X coordinate for hit-testing.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub client_x: Option<f64>,
  /// Viewport CSS Y coordinate for hit-testing.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub client_y: Option<f64>,
  /// Explicit CSS viewport bounding rectangle (required for `AnnotationKind::Region`,
  /// optional fallback for `Element`/`TextSelection`).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub rect: Option<ViewportRect>,
  /// Highlighted text excerpt for `AnnotationKind::TextSelection`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub selected_text: Option<String>,
  /// Optional pre-populated target hint (e.g., from an in-page HUD); resolution
  /// fills any missing fields.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub target_hint: Option<PinTarget>,
  /// Points of further elements the note is about.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub related_points: Vec<(f64, f64)>,
  /// Freehand strokes in viewport CSS pixels, for a region pin.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub strokes: Vec<Vec<(f64, f64)>>,
  /// Optional CSS class hints from the calling surface.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub classes: Vec<String>,
  /// Whether this pin originated from trusted human input (defaults to `true`).
  #[serde(default = "default_true")]
  pub trusted_human_input: bool,
  /// Optional author attribution.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub author: Option<AnnotationAuthor>,
  /// Optional creation timestamp in Unix epoch milliseconds (defaults to current time).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub created_at_ms: Option<u64>,
}

impl Default for PinInput {
  fn default() -> Self {
    Self {
      pin_id: None,
      kind: AnnotationKind::default(),
      intent: AnnotationIntent::default(),
      note: String::new(),
      client_x: None,
      client_y: None,
      rect: None,
      selected_text: None,
      target_hint: None,
      related_points: Vec::new(),
      strokes: Vec::new(),
      classes: Vec::new(),
      trusted_human_input: true,
      author: None,
      created_at_ms: None,
    }
  }
}

/// Incremental patch applied to an already-staged annotation pin.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinPatch {
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub flow: Option<FlowEdit>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub intent: Option<AnnotationIntent>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub note: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub rect: Option<ViewportRect>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub selected_text: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tag: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub test_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub inner_text: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub outer_html: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub is_fixed: Option<bool>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exact_selector: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub author: Option<AnnotationAuthor>,
}

/// Lightweight hover/point inspection result for remote or headless
/// annotation surfaces (zero `Debugger` activation, zero HUD DOM).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointInspectResult {
  pub tag: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub test_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exact_selector: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub role: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub accessible_name: Option<String>,
  pub rect: ViewportRect,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub is_fixed: bool,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub frame_path: Vec<String>,
}

/// Surface-facing view of a currently staged (unsubmitted) annotation pin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedPinView {
  pub pin_id: String,
  pub number: u32,
  pub kind: AnnotationKind,
  pub intent: AnnotationIntent,
  pub note: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub flow: Option<FlowView>,
  pub rect: ViewportRect,
  pub tag: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exact_selector: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub preview_label: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub author: Option<AnnotationAuthor>,
  /// Document URL at drop time.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page_url: Option<String>,
  /// Whether `rect` currently falls on the page's viewport. `false` once the target
  /// is scrolled out, removed, or belongs to another document.
  #[serde(default = "default_true")]
  pub visible: bool,
  /// Frame selector chain of a pin inside an iframe.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub frame_path: Vec<String>,
  /// Where the further elements the note is about are now.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub related_rects: Vec<ViewportRect>,
  /// Selectors of those elements, for finding them again in a new document.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub related_selectors: Vec<String>,
  /// Freehand strokes in viewport pixels, moved along with `rect`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub strokes: Vec<Vec<(f64, f64)>>,
  /// Changes tried on the live page.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub edits: Vec<PinEdit>,
  pub created_at_ms: u64,
}

/// Surface-facing view of a sent batch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentBatchView {
  pub id: String,
  pub state: AnnotationBatchState,
  pub url: String,
  pub created_at_ms: u64,
  pub pins: Vec<SentPinView>,
}

/// Surface-facing view of a sent pin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentPinView {
  pub pin_id: String,
  pub number: u32,
  pub kind: AnnotationKind,
  pub intent: AnnotationIntent,
  pub note: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub flow: Option<FlowView>,
  pub tag: String,
  /// Where the element is now, while a viewer watches the page. Else where it was.
  pub rect: ViewportRect,
  /// `false` once the element is scrolled out of view, gone, or on another page.
  #[serde(default = "default_true")]
  pub visible: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub exact_selector: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub frame_path: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub preview_label: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub author: Option<AnnotationAuthor>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub page_url: Option<String>,
  pub status: PinStatus,
  /// Outcome of the last verification.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub verified: Option<PinVerifyStatus>,
  /// What the last verification measured or complained about.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub verified_detail: Option<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub thread: Vec<PinMessage>,
}

/// Broadcast lifecycle and state-sync events emitted by [`super::hub::AnnotationHub`]
/// to all attached annotation surfaces (local HUD, remote canvas/WebRTC/Wayland viewers, SDKs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnnotationHubEvent {
  /// Full state. Replaces whatever the surface held; may arrive at any time.
  Snapshot {
    active_prompt: Option<String>,
    /// An agent is waiting for a batch, with or without a prompt.
    #[serde(default)]
    collecting: bool,
    staged: Vec<StagedPinView>,
    pending_batches: usize,
    /// Sent batches with their pins' status and messages, newest first.
    #[serde(default)]
    sent: Vec<SentBatchView>,
    /// Timers, animations, and media of the page are held still.
    #[serde(default)]
    frozen: bool,
    /// Steps of the flow being recorded, `None` when none is.
    #[serde(default)]
    recording: Option<usize>,
  },
  CollectRequested {
    prompt: Option<String>,
    timeout_ms: u64,
  },
  CollectEnded,
  PinStaged {
    pin: StagedPinView,
  },
  PinPreviewReady {
    pin_id: String,
    preview_label: String,
  },
  PinUpdated {
    pin: StagedPinView,
  },
  PinDeleted {
    pin_id: String,
  },
  BatchFinalized {
    batch_id: String,
    pin_count: usize,
    /// Submitted pins. Staged pins missing here stay staged.
    #[serde(default)]
    pin_ids: Vec<String>,
    url: String,
  },
  BatchVerified {
    batch_id: String,
    passed: bool,
    summary: String,
  },
  Toast {
    message: String,
  },
}
