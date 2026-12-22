//! What this crate adds to a live [`Page`].

use std::future::Future;
use std::sync::Arc;

use ferridriver::action::Action;
use ferridriver::error::Result;
use ferridriver::page::Page;
use ferridriver_perf::{Report as PerformanceReport, ScoringPreset};

use crate::audit::{AuditCategorySelection, AuditOptions, PerformanceOptions, UnifiedAuditReport};
use crate::heap::HeapSnapshot;
use crate::{AuditBudget, AuditCategory, PageQualityOptions, PageQualityReport, audit, quality};

/// Audits, performance traces, and heap snapshots of a [`Page`]: import this to call them.
pub trait PageAudits {
  /// Record a Chrome performance trace and analyse it with `ferridriver-perf`.
  ///
  /// Captures Core Web Vitals (FCP, LCP, TBT, CLS, INP, TTFB), Lighthouse v12
  /// Performance scoring, Lantern simulated projections, main-thread
  /// diagnostics, and `DevTools` insights directly over raw UTF-8 trace bytes
  /// from [`Page::stop_tracing_raw`].
  ///
  /// Options chain as setters: `.url("https://example.com")`, `.desktop()`,
  /// `.include_coverage(true)`, `.save_trace_path("trace.json")`.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::FerriError::Unsupported`] on non-Chromium backends, or a
  /// navigation/protocol/I/O error if tracing, coverage, or trace analysis
  /// fails.
  #[track_caller]
  fn analyze_performance(self: &Arc<Self>) -> Action<'_, PerformanceOptions, PerformanceReport>;

  /// Run a unified Lighthouse-style audit across Performance, Accessibility,
  /// Best Practices, SEO, and Security headers.
  ///
  /// When [`AuditOptions::categories`] is empty (the default), all four
  /// categories run. If `axe-core` is not installed and other categories were
  /// also requested, the actionable install message is recorded in
  /// [`UnifiedAuditReport::accessibility_error`] rather than aborting the
  /// entire audit.
  ///
  /// Options chain as setters: `.url("https://example.com")`, `.desktop()`,
  /// `.categories([AuditCategorySelection::Performance, AuditCategorySelection::Seo])`,
  /// `.budget(budget)`.
  ///
  /// # Errors
  ///
  /// Returns an error if navigation, tracing (when Performance is selected),
  /// page-quality gathering, or accessibility auditing (when it is the only
  /// selected category or fails for a non-missing-axe reason) fails.
  #[track_caller]
  fn audit(self: &Arc<Self>) -> Action<'_, AuditOptions, UnifiedAuditReport>;

  /// Capture a V8 heap snapshot of this page, analysed.
  ///
  /// Garbage is collected first, so what comes back is what the page is
  /// still holding rather than what it has merely not dropped yet.
  ///
  /// Take two of these either side of the thing under suspicion and ask
  /// the second what changed: `heap.diff_since(&before)` names the
  /// classes that grew, and `retaining_paths` on one of their objects
  /// says what is holding it.
  ///
  /// # Errors
  ///
  /// Returns [`ferridriver::error::FerriError::Unsupported`] on the `WebKit`
  /// and `BiDi` backends: the format is V8's, and neither engine writes
  /// anything a reader of it could open.
  fn take_heap_snapshot(self: &Arc<Self>) -> impl Future<Output = Result<HeapSnapshot>> + Send;

  /// Audit the page against the Lighthouse SEO, Best Practices, and Security
  /// header checks over a live DOM snapshot plus observed network & console
  /// artifacts.
  ///
  /// Runs 24 Lighthouse-compatible audits across two scored categories plus
  /// security header advisories:
  ///
  /// - **SEO**: `document-title`, `meta-description`, `image-alt`, `canonical`,
  ///   `hreflang`, `crawlable-anchors`, `link-text`, `http-status-code`,
  ///   `is-crawlable`, `robots-txt`, and `structured-data`.
  /// - **Best Practices & Security**: `doctype`, `charset`, `viewport`,
  ///   `image-aspect-ratio`, `image-size-responsive`, `paste-preventing-inputs`,
  ///   `is-on-https`, `errors-in-console`, plus the five security header
  ///   advisories (`csp-xss`, `has-hsts`, `origin-isolation`,
  ///   `clickjacking-mitigation`, `trusted-types-xss`).
  ///
  /// Header-dependent audits read the main document's own response from the
  /// context's network log (with an SPA `pushState` same-origin fallback and
  /// per-page request buffer fallback), while `is-crawlable` and `robots-txt`
  /// fetch `/robots.txt` concurrently with DOM gathering.
  ///
  /// See [`crate`] for what these are ported from, and for the
  /// one input `crawlable-anchors` cannot see.
  ///
  /// # Errors
  ///
  /// [`ferridriver::error::FerriError::Backend`] when the page could not be
  /// read.
  ///
  /// Options chain as setters: `.only(["image-alt", "is-crawlable"])`,
  /// `.exclude(["robots-txt"])`, `.categories([AuditCategory::Seo])`,
  /// `.include_not_applicable(false)`.
  #[track_caller]
  fn check_page_quality(self: &Arc<Self>) -> Action<'_, PageQualityOptions, PageQualityReport>;
}

impl PageAudits for Page {
  #[track_caller]
  fn analyze_performance(self: &Arc<Self>) -> Action<'_, PerformanceOptions, PerformanceReport> {
    Action::new(move |opts| Box::pin(async move { audit::analyze_performance_impl(self, opts).await }))
  }

  #[track_caller]
  fn audit(self: &Arc<Self>) -> Action<'_, AuditOptions, UnifiedAuditReport> {
    Action::new(move |opts| Box::pin(async move { audit::audit_impl(self, opts).await }))
  }

  async fn take_heap_snapshot(self: &Arc<Self>) -> Result<HeapSnapshot> {
    let json = self.inner().take_heap_snapshot().await?;
    HeapSnapshot::parse(json)
  }

  #[track_caller]
  fn check_page_quality(self: &Arc<Self>) -> Action<'_, PageQualityOptions, PageQualityReport> {
    Action::new(move |opts| Box::pin(async move { quality::check_page_quality_impl(self, opts).await }))
  }
}

/// Setters on an [`Action`] whose options are defined here.
macro_rules! setters {
  ($(#[$doc:meta])* $trait:ident for $opts:ty { $($kind:ident $name:ident: $ty:ty,)* }) => {
    $(#[$doc])*
    pub trait $trait: Sized {
      $(setters!(@decl $kind $name $ty);)*
    }

    impl<T> $trait for Action<'_, $opts, T> {
      $(setters!(@def $kind $name $ty);)*
    }
  };
  (@decl strs $name:ident $ty:ty) => {
    #[doc = concat!("Set the `", stringify!($name), "` option.")]
    #[must_use]
    fn $name(self, value: impl IntoIterator<Item = impl Into<String>>) -> Self;
  };
  (@decl ostrs $name:ident $ty:ty) => { setters!(@decl strs $name $ty); };
  (@decl vec $name:ident $ty:ty) => {
    #[doc = concat!("Set the `", stringify!($name), "` option.")]
    #[must_use]
    fn $name(self, value: impl IntoIterator<Item = $ty>) -> Self;
  };
  (@decl $kind:ident $name:ident $ty:ty) => {
    #[doc = concat!("Set the `", stringify!($name), "` option.")]
    #[must_use]
    fn $name(self, value: impl Into<$ty>) -> Self;
  };
  (@def strs $name:ident $ty:ty) => {
    fn $name(self, value: impl IntoIterator<Item = impl Into<String>>) -> Self {
      self.with(|opts| opts.$name = value.into_iter().map(Into::into).collect())
    }
  };
  (@def ostrs $name:ident $ty:ty) => {
    fn $name(self, value: impl IntoIterator<Item = impl Into<String>>) -> Self {
      self.with(|opts| opts.$name = Some(value.into_iter().map(Into::into).collect()))
    }
  };
  (@def vec $name:ident $ty:ty) => {
    fn $name(self, value: impl IntoIterator<Item = $ty>) -> Self {
      self.with(|opts| opts.$name = value.into_iter().collect())
    }
  };
  (@def opt $name:ident $ty:ty) => {
    fn $name(self, value: impl Into<$ty>) -> Self {
      self.with(|opts| opts.$name = Some(value.into()))
    }
  };
  (@def raw $name:ident $ty:ty) => {
    fn $name(self, value: impl Into<$ty>) -> Self {
      self.with(|opts| opts.$name = value.into())
    }
  };
}

setters!(
  /// Options of [`PageAudits::check_page_quality`].
  PageQualityAction for PageQualityOptions {
    strs only: String,
    strs exclude: String,
    vec categories: AuditCategory,
    raw include_not_applicable: bool,
  }
);

setters!(
  /// Options of [`PageAudits::analyze_performance`].
  PerformanceAction for PerformanceOptions {
    opt url: String,
    raw reload: bool,
    raw preset: ScoringPreset,
    raw include_coverage: bool,
    raw include_selector_stats: bool,
    opt save_trace_path: std::path::PathBuf,
    raw settle_frames: u32,
    ostrs categories: String,
  }
);

setters!(
  /// Options of [`PageAudits::audit`].
  AuditAction for AuditOptions {
    opt url: String,
    opt reload: bool,
    raw preset: ScoringPreset,
    vec categories: AuditCategorySelection,
    raw include_coverage: bool,
    raw include_selector_stats: bool,
    opt save_trace_path: std::path::PathBuf,
    opt budget: AuditBudget,
    raw emulate_viewport: bool,
    raw accessibility: ferridriver::accessibility::AccessibilityOptions,
    raw page_quality: PageQualityOptions,
  }
);

/// Lighthouse's two scoring presets.
pub trait PresetAction: Sized {
  /// Use the Lighthouse Mobile scoring and Lantern Slow-4G preset.
  #[must_use]
  fn mobile(self) -> Self;

  /// Use the Lighthouse Desktop scoring and Lantern Dense-4G preset.
  #[must_use]
  fn desktop(self) -> Self;
}

impl<T> PresetAction for Action<'_, PerformanceOptions, T> {
  fn mobile(self) -> Self {
    self.with(|opts| opts.preset = ScoringPreset::Mobile)
  }

  fn desktop(self) -> Self {
    self.with(|opts| opts.preset = ScoringPreset::Desktop)
  }
}

impl<T> PresetAction for Action<'_, AuditOptions, T> {
  fn mobile(self) -> Self {
    self.with(|opts| opts.preset = ScoringPreset::Mobile)
  }

  fn desktop(self) -> Self {
    self.with(|opts| opts.preset = ScoringPreset::Desktop)
  }
}
