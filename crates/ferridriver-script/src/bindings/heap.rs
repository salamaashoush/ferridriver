//! `HeapSnapshotJs`: `QuickJS` binding for a captured V8 heap.
//!
//! Returned by `page.takeHeapSnapshot()`. A thin delegation to
//! [`ferridriver_audits::heap::HeapSnapshot`]; every question is answered in
//! Rust, and every result crosses as its serde shape rather than being
//! rebuilt here.
//!
//! Chromium-only, because the format is V8's. The other backends throw
//! the typed `Unsupported` the core raises.

use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use rquickjs::function::Opt;
use rquickjs::{Ctx, Value, class::Trace};

use crate::bindings::convert::{FerriResultCtxExt, serde_from_js, serde_to_js};

const DEFAULT_SUMMARY_TOP_CLASSES: usize = 10;

#[derive(Trace, rquickjs::JsLifetime)]
#[rquickjs::class(rename = "HeapSnapshot")]
pub struct HeapSnapshotJs {
  #[qjs(skip_trace)]
  inner: Arc<RwLock<ferridriver_audits::heap::HeapSnapshot>>,
}

impl HeapSnapshotJs {
  #[must_use]
  pub fn new(inner: ferridriver_audits::heap::HeapSnapshot) -> Self {
    Self {
      inner: Arc::new(RwLock::new(inner)),
    }
  }

  fn read(&self) -> RwLockReadGuard<'_, ferridriver_audits::heap::HeapSnapshot> {
    self.inner.read().unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  fn write(&self) -> RwLockWriteGuard<'_, ferridriver_audits::heap::HeapSnapshot> {
    self.inner.write().unwrap_or_else(std::sync::PoisonError::into_inner)
  }
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct JsHeapParseOptions {
  compact: Option<bool>,
}

#[rquickjs::methods]
impl HeapSnapshotJs {
  /// JS constructor placeholder so `Class::<HeapSnapshotJs>::define` publishes
  /// `HeapSnapshot` on `globalThis` (with its static `parse`/`fromFile`
  /// methods and `instanceof` support) while disallowing bare `new HeapSnapshot()`.
  ///
  /// # Errors
  ///
  /// Always throws a `TypeError`.
  #[qjs(constructor)]
  pub fn constructor(
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a constructor its `Ctx` by value"
    )]
    ctx: Ctx<'_>,
  ) -> rquickjs::Result<Self> {
    Err(crate::bindings::convert::type_error(
      &ctx,
      "HeapSnapshot cannot be constructed directly; use page.takeHeapSnapshot(), HeapSnapshot.parse(), or HeapSnapshot.fromFile()",
    ))
  }

  /// Parse a `.heapsnapshot` JSON string into a queryable [`HeapSnapshotJs`].
  ///
  /// Pass `{ compact: true }` to discard the raw JSON buffer immediately after
  /// building the analysis graph (halving peak memory on large snapshots).
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed options bag, or a `FerriError` when
  /// the text is not a valid V8 heap snapshot.
  #[qjs(static, rename = "parse")]
  pub fn parse<'js>(
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    json: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Self> {
    let parsed: JsHeapParseOptions = match options.into_inner() {
      Some(value) if !value.is_undefined() && !value.is_null() => serde_from_js(&ctx, value)?,
      _ => JsHeapParseOptions::default(),
    };
    let snapshot = if parsed.compact.unwrap_or(false) {
      ferridriver_audits::heap::HeapSnapshot::parse_compact(&json)
    } else {
      ferridriver_audits::heap::HeapSnapshot::parse(json)
    }
    .into_js_with(&ctx)?;
    Ok(Self::new(snapshot))
  }

  /// Read a `.heapsnapshot` file asynchronously from disk and parse it
  /// compactly (without retaining the raw JSON buffer).
  ///
  /// # Errors
  ///
  /// Throws a sandbox error when `path` is not readable, or a `FerriError`
  /// when the file cannot be read or is not a valid V8 heap snapshot.
  #[qjs(static, rename = "fromFile")]
  pub async fn from_file(ctx: Ctx<'_>, path: String) -> rquickjs::Result<Self> {
    crate::bindings::convert::readable(&ctx, std::path::Path::new(&path))?;
    let snapshot = ferridriver_audits::heap::HeapSnapshot::from_file(&path)
      .await
      .into_js_with(&ctx)?;
    Ok(Self::new(snapshot))
  }

  /// The snapshot as it would be written to a `.heapsnapshot` file.
  /// Pair with `await artifacts.writeBytes('heap.heapsnapshot', bytes)`
  /// to open it in the `DevTools` Memory panel.
  #[qjs(rename = "bytes")]
  #[must_use]
  pub fn bytes(&self) -> ferrijs_std::buffer::Buffer {
    ferrijs_std::buffer::Buffer(self.read().as_json().as_bytes().to_vec())
  }

  /// Release the retained raw `.heapsnapshot` JSON buffer while keeping the
  /// parsed analysis graph intact.
  #[qjs(rename = "dropRawJson")]
  pub fn drop_raw_json(&self) {
    self.write().drop_raw_json();
  }

  /// Whether the raw `.heapsnapshot` JSON text is still retained in memory.
  #[qjs(rename = "hasRawJson")]
  #[must_use]
  pub fn has_raw_json(&self) -> bool {
    self.read().has_raw_json()
  }

  /// How the heap divides between V8 and what it does not own.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` when the result cannot be converted to a JS value.
  #[qjs(rename = "statistics")]
  pub fn statistics<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Value<'js>> {
    serde_to_js(&ctx, &self.read().statistics())
  }

  /// Every byte the snapshot accounts for.
  #[qjs(rename = "totalSize")]
  #[must_use]
  pub fn total_size(&self) -> f64 {
    crate::bindings::convert::u64_to_f64(self.read().total_size())
  }

  /// How many nodes the graph holds.
  #[qjs(rename = "nodeCount")]
  #[must_use]
  pub fn node_count(&self) -> f64 {
    crate::bindings::convert::usize_to_f64(self.read().node_count())
  }

  /// Every class, heaviest first.
  ///
  /// Options narrow it to what one filter keeps:
  /// `{ filterName?, objectId? }`, where `filterName` is one of
  /// `objectsRetainedByContexts`, `objectsRetainedByDetachedDomNodes`,
  /// `objectsRetainedByConsole`, `objectsRetainedByEventHandlers`,
  /// `sharedNativeContext`, `noNativeContext` or
  /// `attributedToNativeContext`, and `objectId` names the realm the
  /// last of those attributes to.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed options bag, or the core error for an unknown `filterName`
  /// or a filter the snapshot cannot apply.
  #[qjs(rename = "classes")]
  pub fn classes<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let filter = parse_filter(&ctx, options)?;
    let classes = self.read().classes_with_filter(filter).into_js_with(&ctx)?;
    serde_to_js(&ctx, &classes)
  }

  /// Every object of one class, by the `classKey` from `classes()`.
  ///
  /// Takes the same options, and the key has to have come from
  /// `classes()` under the SAME filter: a filter changes which classes
  /// there are.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed options bag, or the core error for an unknown `filterName`,
  /// a filter the snapshot cannot apply, or a `classKey` it does not hold.
  #[qjs(rename = "classObjects")]
  pub fn class_objects<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    class_key: String,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let filter = parse_filter(&ctx, options)?;
    let objects = self
      .read()
      .class_objects_with_filter(&class_key, filter)
      .into_js_with(&ctx)?;
    serde_to_js(&ctx, &objects)
  }

  /// Every JavaScript realm, and how much of the heap each one owns.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` when the result cannot be converted to a JS value.
  #[qjs(rename = "nativeContexts")]
  pub fn native_contexts<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Value<'js>> {
    serde_to_js(&ctx, &self.read().native_contexts())
  }

  /// How much of the heap only a closure's captured scope is holding.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` when the result cannot be converted to a JS value.
  #[qjs(rename = "contextSummary")]
  pub fn context_summary<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Value<'js>> {
    serde_to_js(&ctx, &self.read().context_summary())
  }

  /// What one object is.
  ///
  /// # Errors
  ///
  /// Throws the core error when the snapshot holds no node with that id.
  #[qjs(rename = "object")]
  pub fn object<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    node_id: f64,
  ) -> rquickjs::Result<Value<'js>> {
    let info = self.read().object(node_id_of(node_id)).into_js_with(&ctx)?;
    serde_to_js(&ctx, &info)
  }

  /// What this object points at.
  ///
  /// # Errors
  ///
  /// Throws the core error when the snapshot holds no node with that id.
  #[qjs(rename = "edges")]
  pub fn edges<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    node_id: f64,
  ) -> rquickjs::Result<Value<'js>> {
    let edges = self.read().edges(node_id_of(node_id)).into_js_with(&ctx)?;
    serde_to_js(&ctx, &edges)
  }

  /// What points at this object; each answer names the retainer.
  ///
  /// # Errors
  ///
  /// Throws the core error when the snapshot holds no node with that id.
  #[qjs(rename = "retainers")]
  pub fn retainers<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    node_id: f64,
  ) -> rquickjs::Result<Value<'js>> {
    let retainers = self.read().retainers(node_id_of(node_id)).into_js_with(&ctx)?;
    serde_to_js(&ctx, &retainers)
  }

  /// Every route from this object back to a GC root. Options are
  /// `{ maxDepth?, maxNodes?, maxSiblings? }`, defaulting to 30, 5000
  /// and 100 -- the limits `get_heapsnapshot_retaining_paths` sends.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed options bag, or the core error when the snapshot holds no
  /// node with that id.
  #[qjs(rename = "retainingPaths")]
  pub fn retaining_paths<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    node_id: f64,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let parsed: JsPathLimits = match options.into_inner() {
      Some(value) if !value.is_undefined() && !value.is_null() => serde_from_js(&ctx, value)?,
      _ => JsPathLimits::default(),
    };
    let paths = self
      .read()
      .retaining_paths(node_id_of(node_id), Some(parsed.into()))
      .into_js_with(&ctx)?;
    serde_to_js(&ctx, &paths)
  }

  /// What would have to let go for this object to be freed, one step at
  /// a time: itself first and the root last.
  ///
  /// # Errors
  ///
  /// Throws the core error when the snapshot holds no node with that id.
  #[qjs(rename = "dominators")]
  pub fn dominators<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    node_id: f64,
  ) -> rquickjs::Result<Value<'js>> {
    let chain = self.read().dominators(node_id_of(node_id)).into_js_with(&ctx)?;
    serde_to_js(&ctx, &chain)
  }

  /// Strings the page holds more than one copy of, heaviest first.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` when the result cannot be converted to a JS value.
  #[qjs(rename = "duplicateStrings")]
  pub fn duplicate_strings<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Value<'js>> {
    serde_to_js(&ctx, &self.read().duplicate_strings())
  }

  /// Find objects by what they look like: `{ className?, propertyName?,
  /// nodeType?, minSelfSize?, maxSelfSize?, minRetainedSize?,
  /// maxRetainedSize?, isDetached?, sortBy? }`. `className` and
  /// `propertyName` are regular expressions, matched case-insensitively.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed query, or the core error for a pattern that does not
  /// compile.
  #[qjs(rename = "query")]
  pub fn query<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let parsed: ferridriver_audits::heap::ObjectQuery = match options.into_inner() {
      Some(value) if !value.is_undefined() && !value.is_null() => serde_from_js(&ctx, value)?,
      _ => ferridriver_audits::heap::ObjectQuery::default(),
    };
    let found = self.read().query(&parsed).into_js_with(&ctx)?;
    serde_to_js(&ctx, &found)
  }

  /// Every class that gained or lost an object since an earlier
  /// snapshot of the same page, by how much it grew.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` when the result cannot be converted to a JS value.
  #[qjs(rename = "diffSince")]
  pub fn diff_since<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    base: rquickjs::class::Class<'js, Self>,
  ) -> rquickjs::Result<Value<'js>> {
    let base_arc = Arc::clone(&base.borrow().inner);
    let diffs = if Arc::ptr_eq(&self.inner, &base_arc) {
      let guard = self.read();
      guard.diff_since(&guard)
    } else {
      let current = self.read();
      let base_guard = base_arc.read().unwrap_or_else(std::sync::PoisonError::into_inner);
      current.diff_since(&base_guard)
    };
    serde_to_js(&ctx, &diffs)
  }

  /// Compare this snapshot against an earlier `before` snapshot and return a
  /// structured leak report covering V8/native deltas, top growing classes
  /// with dominators and retaining paths, detached DOM growth, and duplicate
  /// strings.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` for a malformed options bag or when the result
  /// cannot be converted to a JS value.
  #[qjs(rename = "detectLeaks")]
  pub fn detect_leaks<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts JS arguments by value; a `&T` parameter would mean a borrowed class instance"
    )]
    before: rquickjs::class::Class<'js, Self>,
    options: Opt<Value<'js>>,
  ) -> rquickjs::Result<Value<'js>> {
    let opts: ferridriver_audits::heap::LeakOptions = match options.into_inner() {
      Some(value) if !value.is_undefined() && !value.is_null() => serde_from_js(&ctx, value)?,
      _ => ferridriver_audits::heap::LeakOptions::default(),
    };
    let before_arc = Arc::clone(&before.borrow().inner);
    let report = if Arc::ptr_eq(&self.inner, &before_arc) {
      let guard = self.read();
      guard.detect_leaks(&guard, &opts)
    } else {
      let current = self.read();
      let before_guard = before_arc.read().unwrap_or_else(std::sync::PoisonError::into_inner);
      current.detect_leaks(&before_guard, &opts)
    };
    serde_to_js(&ctx, &report)
  }

  /// Summarize this heap snapshot in a single structured report: breakdown
  /// statistics, top classes by retained size, detached DOM subtrees, closure
  /// context retention, and top duplicate strings.
  ///
  /// # Errors
  ///
  /// Throws a `TypeError` when the result cannot be converted to a JS value.
  #[qjs(rename = "summaryReport")]
  pub fn summary_report<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
    top_classes: Opt<f64>,
  ) -> rquickjs::Result<Value<'js>> {
    let top_classes = match top_classes.into_inner() {
      Some(n) if n.is_finite() && n >= 0.0 => {
        usize::try_from(crate::bindings::convert::f64_to_u64(n)).unwrap_or(usize::MAX)
      },
      _ => DEFAULT_SUMMARY_TOP_CLASSES,
    };
    let report = self.read().summary_report(top_classes);
    serde_to_js(&ctx, &report)
  }
}

/// `{ filterName?, objectId? }` into the typed filter, through the
/// core's own parser so this and the NAPI binding cannot disagree about
/// an unknown name.
fn parse_filter<'js>(
  ctx: &Ctx<'js>,
  options: Opt<Value<'js>>,
) -> rquickjs::Result<ferridriver_audits::heap::NodeFilter> {
  let parsed: JsNodeFilter = match options.into_inner() {
    Some(value) if !value.is_undefined() && !value.is_null() => serde_from_js(ctx, value)?,
    _ => JsNodeFilter::default(),
  };
  ferridriver_audits::heap::NodeFilter::parse(parsed.filter_name.as_deref(), parsed.object_id.map(node_id_of)).map_err(
    |e| crate::bindings::convert::ferri_throw(ctx, &ferridriver::FerriError::invalid_argument("filter", e.to_string())),
  )
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct JsNodeFilter {
  filter_name: Option<String>,
  object_id: Option<f64>,
}

/// JS hands numbers as `f64`; an object id is a positive integer well
/// inside what one holds exactly.
fn node_id_of(node_id: f64) -> u64 {
  if node_id.is_finite() && node_id >= 0.0 {
    crate::bindings::convert::f64_to_u64(node_id)
  } else {
    0
  }
}

/// The names are upstream's, so a reader coming from
/// `get_heapsnapshot_retaining_paths` writes the same option bag.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
struct JsPathLimits {
  #[serde(rename = "maxDepth")]
  depth: Option<u32>,
  #[serde(rename = "maxNodes")]
  nodes: Option<u32>,
  #[serde(rename = "maxSiblings")]
  siblings: Option<u32>,
}

impl From<JsPathLimits> for ferridriver_audits::heap::PathLimits {
  fn from(limits: JsPathLimits) -> Self {
    let defaults = Self::default();
    Self {
      depth: limits.depth.map_or(defaults.depth, |v| v as usize),
      nodes: limits.nodes.map_or(defaults.nodes, |v| v as usize),
      siblings: limits.siblings.map_or(defaults.siblings, |v| v as usize),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use rquickjs::class::Class;

  fn minimal_snapshot_json(extra_node: bool) -> &'static str {
    if extra_node {
      r#"{
        "snapshot": {
          "meta": {
            "node_fields": ["type", "name", "id", "self_size", "edge_count", "trace_node_id", "detachedness"],
            "node_types": [["hidden", "array", "string", "object", "code", "closure", "regexp", "number", "native", "synthetic", "concatenated string", "sliced string", "symbol", "bigint"], "string", "number", "number", "number", "number", "number"],
            "edge_fields": ["type", "name_or_index", "to_node"],
            "edge_types": [["context", "element", "property", "internal", "hidden", "shortcut", "weak"], "string_or_number", "node"]
          },
          "node_count": 3,
          "edge_count": 2
        },
        "nodes": [
          9, 1, 1, 0, 2, 0, 0,
          3, 2, 2, 64, 0, 0, 0,
          3, 3, 3, 2048, 0, 0, 0
        ],
        "edges": [
          2, 4, 7,
          2, 5, 14
        ],
        "strings": ["", "(GC roots)", "Window", "LeakedItem", "win", "leak"]
      }"#
    } else {
      r#"{
        "snapshot": {
          "meta": {
            "node_fields": ["type", "name", "id", "self_size", "edge_count", "trace_node_id", "detachedness"],
            "node_types": [["hidden", "array", "string", "object", "code", "closure", "regexp", "number", "native", "synthetic", "concatenated string", "sliced string", "symbol", "bigint"], "string", "number", "number", "number", "number", "number"],
            "edge_fields": ["type", "name_or_index", "to_node"],
            "edge_types": [["context", "element", "property", "internal", "hidden", "shortcut", "weak"], "string_or_number", "node"]
          },
          "node_count": 2,
          "edge_count": 1
        },
        "nodes": [
          9, 1, 1, 0, 1, 0, 0,
          3, 2, 2, 64, 0, 0, 0
        ],
        "edges": [
          2, 4, 7
        ],
        "strings": ["", "(GC roots)", "Window", "LeakedItem", "win", "leak"]
      }"#
    }
  }

  #[test]
  fn heap_snapshot_parse_drop_raw_json_summary_and_detect_leaks() {
    let rt = rquickjs::Runtime::new().expect("runtime");
    let ctx = rquickjs::Context::full(&rt).expect("context");
    ctx.with(|ctx| {
      ferrijs_std::init(&ctx).expect("the standard library, whose Buffer `bytes` answers");
      Class::<HeapSnapshotJs>::define(&ctx.globals()).expect("define HeapSnapshot");
      ctx
        .globals()
        .set("BASE_JSON", minimal_snapshot_json(false))
        .expect("set BASE_JSON");
      ctx
        .globals()
        .set("GROWN_JSON", minimal_snapshot_json(true))
        .expect("set GROWN_JSON");

      let res: rquickjs::Result<bool> = ctx.eval(
        r"
          const base = HeapSnapshot.parse(BASE_JSON);
          if (!base.hasRawJson()) throw new Error('expected raw json retained');
          if (base.bytes().length === 0) throw new Error('expected non-empty bytes');
          base.dropRawJson();
          if (base.hasRawJson()) throw new Error('expected raw json dropped');
          if (base.bytes().length !== 0) throw new Error('expected empty bytes after dropRawJson');

          const grown = HeapSnapshot.parse(GROWN_JSON, { compact: true });
          if (grown.hasRawJson()) throw new Error('expected compact parse to drop raw json');
          if (grown.nodeCount() !== 3) throw new Error('expected 3 nodes');

          const summary = grown.summaryReport(5);
          if (summary.statistics.total < 2048) throw new Error('expected total >= 2048');
          if (!Array.isArray(summary.topClasses) || summary.topClasses.length === 0) {
            throw new Error('expected topClasses');
          }

          const leaks = grown.detectLeaks(base, {
            topClasses: 5,
            minDeltaBytes: 1,
            maxRetainingPaths: 2,
            maxPathDepth: 8,
          });
          if (leaks.totalDeltaBytes < 2048) throw new Error('expected delta >= 2048');
          if (!leaks.growingClasses.some(c => c.name === 'LeakedItem')) {
            throw new Error('expected LeakedItem in growingClasses');
          }

          // Self-comparison must not deadlock and must show zero delta.
          const selfLeaks = grown.detectLeaks(grown);
          if (selfLeaks.totalDeltaBytes !== 0) throw new Error('expected zero self delta');
          true
          ",
      );
      let ok = res.unwrap_or_else(|e| panic!("eval heap script failed ({e:?}): {:?}", ctx.catch()));
      assert!(ok);
    });
  }

  #[tokio::test]
  async fn heap_snapshot_from_file_loads_compact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("sample.heapsnapshot");
    tokio::fs::write(&path, minimal_snapshot_json(true))
      .await
      .expect("write fixture");

    let rt = rquickjs::AsyncRuntime::new().expect("async runtime");
    let ctx = rquickjs::AsyncContext::full(&rt).await.expect("async context");
    let path_str = path.to_string_lossy().into_owned();
    let ok = ctx
      .async_with(async |ctx| {
        Class::<HeapSnapshotJs>::define(&ctx.globals()).expect("define HeapSnapshot");
        ctx.globals().set("SNAP_PATH", path_str).expect("set SNAP_PATH");
        let promise: rquickjs::Promise<'_> = ctx
          .eval(
            r"
          (async () => {
            const snap = await HeapSnapshot.fromFile(SNAP_PATH);
            if (!(snap instanceof HeapSnapshot)) throw new Error('expected instanceof HeapSnapshot');
            if (snap.hasRawJson()) throw new Error('fromFile should be compact');
            if (snap.nodeCount() !== 3) throw new Error('expected 3 nodes');
            if (snap.totalSize() < 2048) throw new Error('expected size >= 2048');
            return true;
          })()
          ",
          )
          .expect("eval promise");
        let res: rquickjs::Result<bool> = promise.into_future().await;
        res.unwrap_or_else(|e| panic!("resolve promise failed ({e:?}): {:?}", ctx.catch()))
      })
      .await
      .expect("async_with");
    assert!(ok);
  }
}
