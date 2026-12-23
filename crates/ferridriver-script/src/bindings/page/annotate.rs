//! Live visual UI annotation bindings for `PageJs` (Modes A, B, and C):
//! - `page.annotateSupport(): "full" | "unsupported"`
//! - `page.annotate(options?): Promise<AnnotationBatch>`
//! - `page.enableAnnotations(options?): Promise<void>`
//! - `page.disableAnnotations(): Promise<void>`
//! - `page.annotations(): Promise<AnnotationBatch[]>`
//! - `page.verifyAnnotations(batchOrId, options?): Promise<VerifyReport>`

use ferridriver_annotate::PageAnnotations as _;
use std::path::{Path, PathBuf};

use ferridriver_annotate::{AnnotateOptions, AnnotateSupport, AnnotationBatch, MessageRole, PinStatus, VerifyOptions};
use rquickjs::function::Opt;
use rquickjs::{Ctx, Value};

use super::PageJs;
use crate::bindings::convert::{
  FerriResultCtxExt, readable, serde_from_js, serde_to_js, throw_named, type_error, writable,
};

/// Convert [`AnnotateSupport`] to its JS string wire representation.
#[must_use]
pub(super) const fn annotate_support_str(support: AnnotateSupport) -> &'static str {
  match support {
    AnnotateSupport::Full => "full",
    AnnotateSupport::Unsupported => "unsupported",
  }
}

/// First argument of `page.verifyAnnotations(batchOrId, options?)`.
pub(super) enum VerifyBatchInput {
  Id(String),
  Batch(Box<AnnotationBatch>),
}

/// Resolve `path` via `std::fs::canonicalize`, falling back to canonicalizing
/// its nearest existing ancestor and re-appending the non-existent suffix so
/// symlink escapes inside not-yet-created artifact subdirectories are still
/// caught by realm permission checks.
fn canonicalize_or_existing_ancestor(path: &Path) -> Option<PathBuf> {
  let abs;
  let target = if path.is_absolute() {
    path
  } else {
    abs = std::env::current_dir().ok()?.join(path);
    &abs
  };
  if let Ok(canonical) = std::fs::canonicalize(target) {
    return Some(canonical);
  }
  let mut missing_suffix = Vec::new();
  let mut cur = target;
  loop {
    let parent = cur.parent()?;
    if let Some(name) = cur.file_name() {
      missing_suffix.push(name.to_os_string());
    }
    if let Ok(canonical_parent) = std::fs::canonicalize(parent) {
      let mut resolved = canonical_parent;
      for part in missing_suffix.into_iter().rev() {
        resolved.push(part);
      }
      return Some(resolved);
    }
    if parent == cur {
      return None;
    }
    cur = parent;
  }
}

/// Enforce the realm's read permission on `path` and its canonical target.
fn check_readable_path(ctx: &Ctx<'_>, path: &Path) -> rquickjs::Result<()> {
  readable(ctx, path)?;
  if let Some(canonical) = canonicalize_or_existing_ancestor(path) {
    readable(ctx, &canonical)?;
  }
  Ok(())
}

/// Enforce the realm's write permission on `path` and its canonical target.
fn check_writable_path(ctx: &Ctx<'_>, path: &Path) -> rquickjs::Result<()> {
  writable(ctx, path)?;
  if let Some(canonical) = canonicalize_or_existing_ancestor(path) {
    writable(ctx, &canonical)?;
  }
  Ok(())
}

/// Parse `page.annotate(options?)` / `page.enableAnnotations(options?)` from JS
/// and enforce realm filesystem permissions on `workspaceRoot` (read) and
/// `artifactDir` (write) when explicitly supplied.
pub(super) fn parse_annotate_options<'js>(
  ctx: &Ctx<'js>,
  options: Opt<Value<'js>>,
) -> rquickjs::Result<AnnotateOptions> {
  let opts = match options.into_inner() {
    None => AnnotateOptions::default(),
    Some(v) if v.is_undefined() || v.is_null() => AnnotateOptions::default(),
    Some(v) => {
      if v.is_array() || !v.is_object() {
        return Err(type_error(ctx, "annotate options must be a plain object"));
      }
      serde_from_js::<AnnotateOptions>(ctx, v)?
    },
  };
  if let Some(ref workspace_root) = opts.workspace_root {
    check_readable_path(ctx, workspace_root)?;
  }
  if let Some(ref artifact_dir) = opts.artifact_dir {
    check_writable_path(ctx, artifact_dir)?;
  }
  Ok(opts)
}

/// Parse `page.verifyAnnotations(batchOrId, options?)` options from JS and
/// enforce realm write permission on `artifactDir` when explicitly supplied.
pub(super) fn parse_verify_options<'js>(ctx: &Ctx<'js>, options: Opt<Value<'js>>) -> rquickjs::Result<VerifyOptions> {
  let opts = match options.into_inner() {
    None => VerifyOptions::default(),
    Some(v) if v.is_undefined() || v.is_null() => VerifyOptions::default(),
    Some(v) => {
      if v.is_array() || !v.is_object() {
        return Err(type_error(ctx, "verifyAnnotations options must be a plain object"));
      }
      serde_from_js::<VerifyOptions>(ctx, v)?
    },
  };
  if let Some(ref artifact_dir) = opts.artifact_dir {
    check_writable_path(ctx, artifact_dir)?;
  }
  Ok(opts)
}

/// Parse the first argument (`batchOrId: string | AnnotationBatch`) of
/// `page.verifyAnnotations`. When a JS `AnnotationBatch` object is supplied
/// directly with a `beforeCleanPath`, enforces realm read permission on that
/// path before verification reads it from disk.
pub(super) fn parse_verify_batch_input<'js>(
  ctx: &Ctx<'js>,
  batch_or_id: Value<'js>,
) -> rquickjs::Result<VerifyBatchInput> {
  if let Some(s) = batch_or_id.as_string() {
    return Ok(VerifyBatchInput::Id(s.to_string()?));
  }
  if batch_or_id.is_object() && !batch_or_id.is_array() {
    let batch: AnnotationBatch = serde_from_js(ctx, batch_or_id)?;
    if let Some(ref before_clean_path) = batch.before_clean_path {
      check_readable_path(ctx, before_clean_path)?;
    }
    return Ok(VerifyBatchInput::Batch(Box::new(batch)));
  }
  Err(type_error(
    ctx,
    "verifyAnnotations: first argument must be a batch id string or an AnnotationBatch object",
  ))
}

impl PageJs {
  pub(super) fn annotate_support_impl(&self) -> &'static str {
    annotate_support_str(self.inner.annotate_support())
  }

  pub(super) async fn annotate_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let opts = parse_annotate_options(ctx, options)?;
    let batch = Box::pin(self.inner.annotate(opts)).await.into_js_with(ctx)?;
    serde_to_js(ctx, &batch)
  }

  pub(super) async fn enable_annotations_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<()> {
    let opts = parse_annotate_options(ctx, options)?;
    Box::pin(self.inner.enable_annotations(opts, None, None))
      .await
      .into_js_with(ctx)
  }

  pub(super) async fn disable_annotations_impl(&self) {
    self.inner.disable_annotations().await;
  }

  pub(super) async fn annotations_impl<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let batches = self.inner.annotations().await;
    serde_to_js(ctx, &batches)
  }

  pub(super) async fn answer_annotation_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    batch_id: &str,
    pin: &str,
    message: &str,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    #[derive(Default, serde::Deserialize)]
    #[serde(default, rename_all = "camelCase", deny_unknown_fields)]
    struct AnswerOptions {
      status: Option<PinStatus>,
    }
    let options = match options.into_inner() {
      Some(v) if !v.is_undefined() && !v.is_null() => serde_from_js::<AnswerOptions>(ctx, v)?,
      _ => AnswerOptions::default(),
    };
    let store = self.inner.annotation_store().await;
    let pin = store
      .post_message(batch_id, pin, MessageRole::Agent, message, None, options.status)
      .into_js_with(ctx)?;
    serde_to_js(ctx, &pin)
  }

  pub(super) async fn annotation_replies_impl<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let replies = self.inner.annotation_store().await.take_replies();
    serde_to_js(ctx, &replies)
  }

  pub(super) async fn verify_annotations_impl<'js>(
    &self,
    ctx: &Ctx<'js>,
    batch_or_id: Value<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let opts = parse_verify_options(ctx, options)?;
    let input = parse_verify_batch_input(ctx, batch_or_id)?;
    let batch = match input {
      VerifyBatchInput::Id(id) => self
        .inner
        .annotation_store()
        .await
        .get(&id)
        .ok_or_else(|| throw_named(ctx, "Error", format!("annotation batch {id:?} not found in page store")))?,
      VerifyBatchInput::Batch(batch) => *batch,
    };
    let report = self.inner.verify_annotations(&batch, &opts).await.into_js_with(ctx)?;
    serde_to_js(ctx, &report)
  }
}

#[cfg(test)]
mod tests {
  use std::path::PathBuf;

  use ferridriver_annotate::{
    AnnotateSupport, Annotation, AnnotationBatch, AnnotationBatchState, AnnotationIntent, AnnotationKind,
    GeometryDelta, GraduatedCheck, GuardrailReport, PinTarget, PinVerifyResult, PinVerifyStatus, StyleDelta,
    VerifyReport, ViewportRect,
  };
  use rquickjs::class::Class;
  use rquickjs::function::Opt;

  use super::{
    VerifyBatchInput, annotate_support_str, parse_annotate_options, parse_verify_batch_input, parse_verify_options,
  };
  use crate::bindings::convert::serde_to_js;
  use crate::bindings::page::PageJs;

  fn sample_batch(before_clean_path: Option<PathBuf>) -> AnnotationBatch {
    AnnotationBatch {
      id: "ann_01".into(),
      state: AnnotationBatchState::Pending,
      url: "http://127.0.0.1:3000/checkout".into(),
      title: "Checkout".into(),
      viewport_width: 1280.0,
      viewport_height: 800.0,
      device_pixel_ratio: 2.0,
      prompt: Some("Pin header issues".into()),
      pins: vec![Annotation {
        id: "pin_1".into(),
        number: 1,
        kind: AnnotationKind::Element,
        intent: AnnotationIntent::Layout,
        note: "Align CTA button with price".into(),
        trusted_human_input: true,
        author: None,
        target: PinTarget {
          interactive_locator: Some("getByRole('button', { name: 'Pay now' })".into()),
          exact_selector: Some("button[data-testid='pay-now']".into()),
          frame_path: Vec::new(),
          tag: "button".into(),
          id: Some("pay-btn".into()),
          test_id: Some("pay-now".into()),
          role: Some("button".into()),
          accessible_name: Some("Pay now".into()),
          states: vec!["enabled".into()],
          inner_text: Some("Pay now".into()),
          selected_text: None,
          outer_html: Some("<button id=\"pay-btn\">Pay now</button>".into()),
          rect: ViewportRect {
            x: 100.0,
            y: 200.0,
            width: 120.0,
            height: 40.0,
          },
          is_fixed: false,
          region_children: Vec::new(),
        },
        source: None,
        css: None,
        causal: None,
        flow: None,
        page_url: None,
        drop_crop_artifact: None,
        before_clean_path: None,
        baseline: None,
        related: Vec::new(),
        edits: Vec::new(),
        proposed_image_uri: None,
        strokes: Vec::new(),
        status: ferridriver_annotate::PinStatus::default(),
        thread: Vec::new(),
        created_at_ms: 1_700_000_000_000,
      }],
      before_clean_path,
      annotated_image_path: None,
      before_clean_uri: Some("artifact://ann_01-clean.png".into()),
      annotated_image_uri: Some("artifact://ann_01-annotated.png".into()),
      tampered: false,
      created_at_ms: 1_700_000_000_001,
      console_error_baseline: 0,
      page_error_baseline: 0,
      last_verification: None,
    }
  }

  fn caught_error_name(ctx: &rquickjs::Ctx<'_>) -> String {
    let exc = ctx.catch();
    exc
      .as_object()
      .and_then(|o| o.get::<_, String>("name").ok())
      .unwrap_or_default()
  }

  #[test]
  fn annotate_support_wire_strings() {
    assert_eq!(annotate_support_str(AnnotateSupport::Full), "full");
    assert_eq!(annotate_support_str(AnnotateSupport::Unsupported), "unsupported");
  }

  #[test]
  fn parse_annotate_options_defaults_camel_case_and_rejects_invalid() {
    let runtime = rquickjs::Runtime::new().expect("rquickjs runtime");
    let context = rquickjs::Context::full(&runtime).expect("rquickjs context");
    context.with(|ctx| {
      let defaults = parse_annotate_options(&ctx, Opt(None)).expect("default annotate options");
      assert!(defaults.prompt.is_none());
      assert_eq!(defaults.timeout_ms, 300_000);
      assert!(defaults.workspace_root.is_none());
      assert!(defaults.artifact_dir.is_none());
      assert!(defaults.resolve_sources);
      assert!(defaults.include_causal_context);

      let undef: rquickjs::Value<'_> = ctx.eval("undefined").expect("eval undefined");
      let from_undef = parse_annotate_options(&ctx, Opt(Some(undef))).expect("undefined opts");
      assert_eq!(from_undef.timeout_ms, 300_000);
      assert!(from_undef.resolve_sources);

      let empty_obj: rquickjs::Value<'_> = ctx.eval("({ prompt: undefined, timeoutMs: undefined })").expect("eval");
      let from_empty = parse_annotate_options(&ctx, Opt(Some(empty_obj))).expect("empty object opts");
      assert!(from_empty.prompt.is_none());
      assert_eq!(from_empty.timeout_ms, 300_000);
      assert!(from_empty.resolve_sources);
      assert!(from_empty.include_causal_context);

      let custom_val: rquickjs::Value<'_> = ctx
        .eval(
          r#"({
            prompt: "Highlight spacing bugs",
            timeoutMs: 45000,
            workspaceRoot: "/tmp/workspace",
            artifactDir: "/tmp/artifacts",
            resolveSources: false,
            includeCausalContext: false
          })"#,
        )
        .expect("eval custom annotate options");
      let custom = parse_annotate_options(&ctx, Opt(Some(custom_val))).expect("parse custom annotate options");
      assert_eq!(custom.prompt.as_deref(), Some("Highlight spacing bugs"));
      assert_eq!(custom.timeout_ms, 45_000);
      assert_eq!(custom.workspace_root, Some(PathBuf::from("/tmp/workspace")));
      assert_eq!(custom.artifact_dir, Some(PathBuf::from("/tmp/artifacts")));
      assert!(!custom.resolve_sources);
      assert!(!custom.include_causal_context);

      let arr_val: rquickjs::Value<'_> = ctx.eval("[]").expect("eval array");
      assert!(parse_annotate_options(&ctx, Opt(Some(arr_val))).is_err());
      assert_eq!(caught_error_name(&ctx), "TypeError");

      let bad_timeout: rquickjs::Value<'_> = ctx.eval("({ timeoutMs: 'fast' })").expect("eval bad timeout");
      assert!(parse_annotate_options(&ctx, Opt(Some(bad_timeout))).is_err());
      assert_eq!(caught_error_name(&ctx), "TypeError");
    });
  }

  #[test]
  fn parse_verify_options_defaults_camel_case_and_rejects_invalid() {
    let runtime = rquickjs::Runtime::new().expect("rquickjs runtime");
    let context = rquickjs::Context::full(&runtime).expect("rquickjs context");
    context.with(|ctx| {
      let defaults = parse_verify_options(&ctx, Opt(None)).expect("default verify options");
      assert_eq!(defaults.settle_timeout_ms, 3_000);
      assert!(!defaults.check_mobile_overflow);
      assert!(!defaults.graduate);
      assert!(defaults.artifact_dir.is_none());

      let custom_val: rquickjs::Value<'_> = ctx
        .eval(
          r#"({
            settleTimeoutMs: 7500,
            checkMobileOverflow: true,
            graduate: true,
            artifactDir: "/tmp/verify-out"
          })"#,
        )
        .expect("eval custom verify options");
      let custom = parse_verify_options(&ctx, Opt(Some(custom_val))).expect("parse custom verify options");
      assert_eq!(custom.settle_timeout_ms, 7_500);
      assert!(custom.check_mobile_overflow);
      assert!(custom.graduate);
      assert_eq!(custom.artifact_dir, Some(PathBuf::from("/tmp/verify-out")));

      let num_val: rquickjs::Value<'_> = ctx.eval("42").expect("eval number");
      assert!(parse_verify_options(&ctx, Opt(Some(num_val))).is_err());
      assert_eq!(caught_error_name(&ctx), "TypeError");

      let arr_val: rquickjs::Value<'_> = ctx.eval("[]").expect("eval array");
      assert!(parse_verify_options(&ctx, Opt(Some(arr_val))).is_err());
      assert_eq!(caught_error_name(&ctx), "TypeError");
    });
  }

  #[test]
  fn parse_verify_batch_input_accepts_id_and_roundtrips_batch_and_report() {
    let runtime = rquickjs::Runtime::new().expect("rquickjs runtime");
    let context = rquickjs::Context::full(&runtime).expect("rquickjs context");
    context.with(|ctx| {
      let id_val: rquickjs::Value<'_> = ctx.eval("'ann_01'").expect("eval id");
      let parsed_id = parse_verify_batch_input(&ctx, id_val).expect("parse batch id");
      assert!(matches!(parsed_id, VerifyBatchInput::Id(ref id) if id == "ann_01"));

      let batch = sample_batch(None);
      let js_batch = serde_to_js(&ctx, &batch).expect("serialize batch to JS");
      let parsed_batch = parse_verify_batch_input(&ctx, js_batch).expect("deserialize batch from JS");
      assert!(
        matches!(parsed_batch, VerifyBatchInput::Batch(ref roundtripped) if **roundtripped == batch),
        "expected deserialized AnnotationBatch matching input"
      );

      let bad_num: rquickjs::Value<'_> = ctx.eval("123").expect("eval number");
      assert!(parse_verify_batch_input(&ctx, bad_num).is_err());
      assert_eq!(caught_error_name(&ctx), "TypeError");

      let report = VerifyReport {
        batch_id: "ann_01".into(),
        passed: true,
        verified_at_ms: 1_700_000_000_555,
        pins: vec![PinVerifyResult {
          pin_id: "pin_1".into(),
          number: 1,
          status: PinVerifyStatus::Verified,
          relocated: true,
          changed: Some(true),
          healthy: true,
          matched_by: Some("exact_selector".into()),
          geometry_delta: Some(GeometryDelta {
            before: ViewportRect {
              x: 100.0,
              y: 200.0,
              width: 120.0,
              height: 40.0,
            },
            after: ViewportRect {
              x: 100.0,
              y: 204.0,
              width: 120.0,
              height: 40.0,
            },
            dx: 0.0,
            dy: 4.0,
            dw: 0.0,
            dh: 0.0,
          }),
          style_deltas: vec![StyleDelta {
            property: "marginTop".into(),
            before: "0px".into(),
            after: "4px".into(),
          }],
          pixel_diff_percent: Some(3.25),
          edits: Vec::new(),
          related: Vec::new(),
          replay: None,
          guardrails: GuardrailReport::default(),
        }],
        guardrails: GuardrailReport::default(),
        before_after_path: Some(PathBuf::from("/tmp/verify-1.png")),
        before_after_uri: Some("artifact://verify-1.png".into()),
        graduated: Some(GraduatedCheck {
          script: "await expect(page.getByRole('button', { name: 'Pay now' })).toBeVisible();".into(),
          bdd: "Then the 'Pay now' button is visible".into(),
        }),
      };

      let js_report = serde_to_js(&ctx, &report).expect("serialize VerifyReport to JS");
      let obj = js_report.into_object().expect("VerifyReport JS object");
      assert_eq!(obj.get::<_, String>("batchId").expect("batchId"), "ann_01");
      assert!(obj.get::<_, bool>("passed").expect("passed"));
      assert_eq!(
        obj.get::<_, String>("beforeAfterUri").expect("beforeAfterUri"),
        "artifact://verify-1.png"
      );
      let pins = obj.get::<_, rquickjs::Array<'_>>("pins").expect("pins array");
      assert_eq!(pins.len(), 1);
      let first_pin = pins.get::<rquickjs::Object<'_>>(0).expect("pin[0]");
      assert_eq!(first_pin.get::<_, String>("pinId").expect("pinId"), "pin_1");
      assert_eq!(first_pin.get::<_, String>("status").expect("status"), "verified");
      assert_eq!(
        first_pin.get::<_, String>("matchedBy").expect("matchedBy"),
        "exact_selector"
      );
      let grad = obj.get::<_, rquickjs::Object<'_>>("graduated").expect("graduated");
      assert!(grad.get::<_, String>("script").expect("script").contains("Pay now"));
    });
  }

  #[test]
  fn page_js_prototype_exposes_all_annotation_methods() {
    let runtime = rquickjs::Runtime::new().expect("rquickjs runtime");
    let context = rquickjs::Context::full(&runtime).expect("rquickjs context");
    context.with(|ctx| {
      let proto = Class::<PageJs>::prototype(&ctx)
        .expect("query PageJs prototype")
        .expect("PageJs prototype exists");
      for name in [
        "annotateSupport",
        "annotate",
        "enableAnnotations",
        "disableAnnotations",
        "annotations",
        "verifyAnnotations",
      ] {
        let prop: rquickjs::Value<'_> = proto.get(name).expect("read prototype property");
        assert!(prop.is_function(), "Page.prototype.{name} must be a function");
      }
    });
  }

  #[tokio::test]
  async fn realm_fs_permissions_enforced_for_workspace_root_artifact_dir_and_before_clean_path() {
    let allowed_read = tempfile::tempdir().expect("allowed read tempdir");
    let allowed_write = tempfile::tempdir().expect("allowed write tempdir");
    let forbidden = tempfile::tempdir().expect("forbidden tempdir");

    let perms = ferrijs::Permissions::none()
      .allow_read([allowed_read.path()])
      .allow_write([allowed_write.path()]);
    let rt = ferrijs::Runtime::builder()
      .permissions(perms)
      .build()
      .await
      .expect("build restricted ferrijs runtime");

    let allowed_read_str = allowed_read.path().to_string_lossy().into_owned();
    let allowed_write_sub = allowed_write.path().join("new-artifacts");
    let allowed_write_str = allowed_write_sub.to_string_lossy().into_owned();
    let forbidden_str = forbidden.path().to_string_lossy().into_owned();
    let allowed_clean_png = allowed_read.path().join("clean.png");
    let forbidden_clean_png = forbidden.path().join("secret.png");

    let vm = rt.handle();
    crate::vm_with!(&vm => |ctx| {
      // Allowed workspaceRoot + allowed (not-yet-created) artifactDir succeed.
      let ok_val: rquickjs::Value<'_> = ctx
        .eval(format!(
          "({{ workspaceRoot: {}, artifactDir: {} }})",
          serde_json::to_string(&allowed_read_str).expect("json"),
          serde_json::to_string(&allowed_write_str).expect("json"),
        ))
        .expect("eval allowed annotate opts");
      let ok_opts = parse_annotate_options(&ctx, Opt(Some(ok_val))).expect("allowed paths pass");
      assert_eq!(ok_opts.workspace_root, Some(PathBuf::from(&allowed_read_str)));
      assert_eq!(ok_opts.artifact_dir, Some(allowed_write_sub));

      // Forbidden workspaceRoot rejected with PermissionDeniedError.
      let bad_ws: rquickjs::Value<'_> = ctx
        .eval(format!(
          "({{ workspaceRoot: {} }})",
          serde_json::to_string(&forbidden_str).expect("json"),
        ))
        .expect("eval forbidden workspaceRoot");
      assert!(parse_annotate_options(&ctx, Opt(Some(bad_ws))).is_err());
      assert_eq!(caught_error_name(&ctx), "PermissionDeniedError");

      // Forbidden artifactDir in AnnotateOptions rejected with PermissionDeniedError.
      let bad_art: rquickjs::Value<'_> = ctx
        .eval(format!(
          "({{ artifactDir: {} }})",
          serde_json::to_string(&forbidden_str).expect("json"),
        ))
        .expect("eval forbidden artifactDir");
      assert!(parse_annotate_options(&ctx, Opt(Some(bad_art))).is_err());
      assert_eq!(caught_error_name(&ctx), "PermissionDeniedError");

      // Forbidden artifactDir in VerifyOptions rejected with PermissionDeniedError.
      let bad_verify_art: rquickjs::Value<'_> = ctx
        .eval(format!(
          "({{ artifactDir: {} }})",
          serde_json::to_string(&forbidden_str).expect("json"),
        ))
        .expect("eval forbidden verify artifactDir");
      assert!(parse_verify_options(&ctx, Opt(Some(bad_verify_art))).is_err());
      assert_eq!(caught_error_name(&ctx), "PermissionDeniedError");

      // JS AnnotationBatch with allowed beforeCleanPath passes.
      let ok_batch = serde_to_js(&ctx, &sample_batch(Some(allowed_clean_png))).expect("ok batch");
      assert!(parse_verify_batch_input(&ctx, ok_batch).is_ok());

      // JS AnnotationBatch with forbidden beforeCleanPath rejected with PermissionDeniedError.
      let bad_batch = serde_to_js(&ctx, &sample_batch(Some(forbidden_clean_png))).expect("bad batch");
      assert!(parse_verify_batch_input(&ctx, bad_batch).is_err());
      assert_eq!(caught_error_name(&ctx), "PermissionDeniedError");
    })
    .await
    .expect("vm_with");
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn realm_fs_permissions_block_symlink_escape_for_annotate_paths() {
    let allowed = tempfile::tempdir().expect("allowed tempdir");
    let forbidden = tempfile::tempdir().expect("forbidden tempdir");
    let escape_link = allowed.path().join("escape");
    std::os::unix::fs::symlink(forbidden.path(), &escape_link).expect("create symlink");

    let perms = ferrijs::Permissions::none()
      .allow_read([allowed.path()])
      .allow_write([allowed.path()]);
    let rt = ferrijs::Runtime::builder()
      .permissions(perms)
      .build()
      .await
      .expect("build restricted ferrijs runtime");

    let escape_ws = escape_link.to_string_lossy().into_owned();
    let escape_art_child = escape_link.join("nested-out").to_string_lossy().into_owned();

    let vm = rt.handle();
    crate::vm_with!(&vm => |ctx| {
      let ws_val: rquickjs::Value<'_> = ctx
        .eval(format!(
          "({{ workspaceRoot: {} }})",
          serde_json::to_string(&escape_ws).expect("json"),
        ))
        .expect("eval symlink workspaceRoot");
      assert!(parse_annotate_options(&ctx, Opt(Some(ws_val))).is_err());
      assert_eq!(caught_error_name(&ctx), "PermissionDeniedError");

      let art_val: rquickjs::Value<'_> = ctx
        .eval(format!(
          "({{ artifactDir: {} }})",
          serde_json::to_string(&escape_art_child).expect("json"),
        ))
        .expect("eval symlink artifactDir");
      assert!(parse_verify_options(&ctx, Opt(Some(art_val))).is_err());
      assert_eq!(caught_error_name(&ctx), "PermissionDeniedError");
    })
    .await
    .expect("vm_with");
  }
}
