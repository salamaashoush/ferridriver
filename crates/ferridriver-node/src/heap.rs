//! `HeapSnapshot` — NAPI binding for a captured V8 heap.
//!
//! Returned by `page.takeHeapSnapshot()`. Every question is answered by
//! [`ferridriver_audits::heap::HeapSnapshot`]; this layer only lowers the
//! answers into `#[napi(object)]` shapes so the generated `.d.ts` names
//! them, and lifts the option bags back.
//!
//! Chromium-only, because the format is V8's. On `WebKit` and Firefox the
//! capture throws the typed `Unsupported` the core raises.

use napi::Result;
use napi::bindgen_prelude::Buffer;
use napi_derive::napi;

use crate::error::IntoNapi;

/// A size, count or id as the integer napi hands JS, saturating where V8's
/// unsigned value would not fit.
fn js_int<T: TryInto<i64>>(value: T) -> i64 {
  value.try_into().unwrap_or(i64::MAX)
}

/// Convert a JS integer parameter into a `u64`, rejecting negative values cleanly.
fn non_negative_u64(value: i64, field: &str) -> Result<u64> {
  u64::try_from(value).map_err(|_| {
    napi::Error::new(
      napi::Status::InvalidArg,
      format!("{field} must be non-negative, got {value}"),
    )
  })
}

/// One object as every list here reports it.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapNode {
  pub id: i64,
  /// What `DevTools` shows: a concatenated string assembled from its
  /// pieces, a plain object named after the properties it carries.
  pub name: String,
  /// Edges from a user root, or a number past every real distance for
  /// an object only the system can reach.
  pub distance: i64,
  /// The object's offset in the snapshot's flat node array.
  pub node_index: i64,
  pub retained_size: i64,
  pub self_size: i64,
  #[napi(js_name = "type")]
  pub kind: String,
  pub can_be_queried: bool,
  #[napi(js_name = "detachedDOMTreeNode")]
  pub detached_dom_tree_node: bool,
}

impl From<ferridriver_audits::heap::NodeSummary> for HeapNode {
  fn from(node: ferridriver_audits::heap::NodeSummary) -> Self {
    Self {
      id: js_int(node.id),
      name: node.name,
      distance: node.distance,
      node_index: js_int(node.node_index),
      retained_size: js_int(node.retained_size),
      self_size: js_int(node.self_size),
      kind: node.kind,
      can_be_queried: node.can_be_queried,
      detached_dom_tree_node: node.detached_dom_tree_node,
    }
  }
}

/// One reference, with the object at the other end of it.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapEdge {
  /// The property, element index or internal slot this reference sits
  /// in.
  pub name: String,
  pub node: HeapNode,
  #[napi(js_name = "type")]
  pub kind: String,
  pub edge_index: i64,
}

impl From<ferridriver_audits::heap::EdgeSummary> for HeapEdge {
  fn from(edge: ferridriver_audits::heap::EdgeSummary) -> Self {
    Self {
      name: edge.name,
      node: edge.node.into(),
      kind: edge.kind,
      edge_index: js_int(edge.edge_index),
    }
  }
}

/// Everything known about one object.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapObject {
  pub id: i64,
  pub name: String,
  #[napi(js_name = "type")]
  pub kind: String,
  pub node_index: i64,
  /// `0` unknown, `1` attached, `2` detached, after propagation through
  /// the graph -- which is what makes it worth reading.
  pub detachedness: i64,
  pub self_size: i64,
  pub retained_size: i64,
  pub distance: i64,
  pub edge_count: i64,
  pub retainer_count: i64,
}

impl From<ferridriver_audits::heap::ObjectInfo> for HeapObject {
  fn from(info: ferridriver_audits::heap::ObjectInfo) -> Self {
    Self {
      id: js_int(info.id),
      name: info.name,
      kind: info.kind,
      node_index: js_int(info.node_index),
      detachedness: js_int(info.detachedness),
      self_size: js_int(info.self_size),
      retained_size: js_int(info.retained_size),
      distance: info.distance,
      edge_count: js_int(info.edge_count),
      retainer_count: js_int(info.retainer_count),
    }
  }
}

/// One step of the chain from an object up to the root.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapDominator {
  pub node_id: i64,
  pub node_index: i64,
  pub node_name: String,
  pub retained_size: i64,
  pub self_size: i64,
}

impl From<ferridriver_audits::heap::DominatorStep> for HeapDominator {
  fn from(step: ferridriver_audits::heap::DominatorStep) -> Self {
    Self {
      node_id: js_int(step.node_id),
      node_index: js_int(step.node_index),
      node_name: step.node_name,
      retained_size: js_int(step.retained_size),
      self_size: js_int(step.self_size),
    }
  }
}

/// One retaining edge, with everything IT is retained by.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapRetainingEdge {
  pub edge_index: i64,
  pub edge_name: String,
  pub edge_type: String,
  pub node_id: i64,
  pub node_index: i64,
  pub node_name: String,
  pub distance: i64,
  pub children: Vec<HeapRetainingEdge>,
}

impl From<ferridriver_audits::heap::RetainingEdge> for HeapRetainingEdge {
  fn from(edge: ferridriver_audits::heap::RetainingEdge) -> Self {
    Self {
      edge_index: js_int(edge.edge_index),
      edge_name: edge.edge_name,
      edge_type: edge.edge_type,
      node_id: js_int(edge.node_id),
      node_index: js_int(edge.node_index),
      node_name: edge.node_name,
      distance: edge.distance,
      children: edge.children.into_iter().map(Into::into).collect(),
    }
  }
}

/// Which bound stopped the search, so a truncated answer says so.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapPathLimitsReached {
  pub depth: bool,
  pub nodes: bool,
  pub siblings: bool,
}

/// Everything holding one object, and what the search gave up on.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapRetainingPaths {
  pub paths: Vec<HeapRetainingEdge>,
  pub limits_reached: HeapPathLimitsReached,
}

impl From<ferridriver_audits::heap::RetainingPaths> for HeapRetainingPaths {
  fn from(paths: ferridriver_audits::heap::RetainingPaths) -> Self {
    Self {
      paths: paths.paths.into_iter().map(Into::into).collect(),
      limits_reached: HeapPathLimitsReached {
        depth: paths.limits_reached.depth,
        nodes: paths.limits_reached.nodes,
        siblings: paths.limits_reached.siblings,
      },
    }
  }
}

/// How far a retaining-path search may go. Omitted fields keep the
/// defaults `get_heapsnapshot_retaining_paths` sends: 30, 5000, 100.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct HeapRetainingPathOptions {
  #[napi(js_name = "maxDepth")]
  pub depth: Option<u32>,
  #[napi(js_name = "maxNodes")]
  pub nodes: Option<u32>,
  #[napi(js_name = "maxSiblings")]
  pub siblings: Option<u32>,
}

impl From<HeapRetainingPathOptions> for ferridriver_audits::heap::PathLimits {
  fn from(options: HeapRetainingPathOptions) -> Self {
    let defaults = Self::default();
    Self {
      depth: options.depth.map_or(defaults.depth, |v| v as usize),
      nodes: options.nodes.map_or(defaults.nodes, |v| v as usize),
      siblings: options.siblings.map_or(defaults.siblings, |v| v as usize),
    }
  }
}

/// Which objects a question is about.
///
/// `filterName` narrows the heap; `objectId` names the realm that
/// `attributedToNativeContext` attributes to and is required only for
/// that one.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct HeapClassOptions {
  #[napi(
    ts_type = "'allObjects' | 'objectsRetainedByContexts' | 'objectsRetainedByDetachedDomNodes' | 'objectsRetainedByConsole' | 'objectsRetainedByEventHandlers' | 'sharedNativeContext' | 'noNativeContext' | 'attributedToNativeContext'"
  )]
  pub filter_name: Option<String>,
  pub object_id: Option<i64>,
}

/// Through the core's own parser, so this and the `QuickJS` binding
/// cannot disagree about what an unknown name means.
fn node_filter(options: Option<HeapClassOptions>) -> Result<ferridriver_audits::heap::NodeFilter> {
  let options = options.unwrap_or_default();
  let object_id = options.object_id.map(|v| non_negative_u64(v, "objectId")).transpose()?;
  ferridriver_audits::heap::NodeFilter::parse(options.filter_name.as_deref(), object_id)
    .map_err(|e| napi::Error::new(napi::Status::InvalidArg, e.to_string()))
}

/// One JavaScript realm, and how much of the heap it owns.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapNativeContext {
  pub node_id: i64,
  pub node_index: i64,
  pub node_name: String,
  /// Every byte whose owner is this realm, which is not what it
  /// retains: a realm dominates far less than it owns.
  pub attributed_size: i64,
  pub retained_size: i64,
  pub self_size: i64,
}

/// Every realm, and what belongs to none of them.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapNativeContexts {
  pub native_contexts: Vec<HeapNativeContext>,
  /// What more than one realm can reach, so no single one is to blame.
  pub shared_size: i64,
  pub no_attribution_size: i64,
}

impl From<ferridriver_audits::heap::NativeContextSizes> for HeapNativeContexts {
  fn from(sizes: ferridriver_audits::heap::NativeContextSizes) -> Self {
    Self {
      native_contexts: sizes
        .native_contexts
        .into_iter()
        .map(|context| HeapNativeContext {
          node_id: js_int(context.node_id),
          node_index: js_int(context.node_index),
          node_name: context.node_name,
          attributed_size: js_int(context.attributed_size),
          retained_size: js_int(context.retained_size),
          self_size: js_int(context.self_size),
        })
        .collect(),
      shared_size: js_int(sizes.shared_size),
      no_attribution_size: js_int(sizes.no_attribution_size),
    }
  }
}

/// How much of the heap only a closure's captured scope is holding.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapContextSummary {
  pub context_count: i64,
  pub retained_by_context_size: i64,
  pub retained_by_context_count: i64,
  pub not_retained_by_context_size: i64,
  pub not_retained_by_context_count: i64,
  pub total_size: i64,
}

impl From<ferridriver_audits::heap::RetainedByContextSummary> for HeapContextSummary {
  fn from(summary: ferridriver_audits::heap::RetainedByContextSummary) -> Self {
    Self {
      context_count: js_int(summary.context_count),
      retained_by_context_size: js_int(summary.retained_by_context_size),
      retained_by_context_count: js_int(summary.retained_by_context_count),
      not_retained_by_context_size: js_int(summary.not_retained_by_context_size),
      not_retained_by_context_count: js_int(summary.not_retained_by_context_count),
      total_size: js_int(summary.total_size),
    }
  }
}

/// One class of objects, counted and measured.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapClass {
  /// What `classObjects` takes. `,<name>` for an ordinary class, and
  /// `<script>,<line>,<column>,<name>` where the constructor has a
  /// location, so two constructors of the same name from different
  /// scripts stay apart.
  pub class_key: String,
  pub name: String,
  pub count: i64,
  pub distance: i64,
  pub self_size: i64,
  /// What the class holds that nothing outside it holds. The number to
  /// read when asking where the memory went.
  pub max_retained_size: i64,
}

impl From<ferridriver_audits::heap::HeapClass> for HeapClass {
  fn from(class: ferridriver_audits::heap::HeapClass) -> Self {
    Self {
      class_key: class.class_key,
      name: class.name,
      count: js_int(class.count),
      distance: class.distance,
      self_size: js_int(class.self_size),
      max_retained_size: js_int(class.max_retained_size),
    }
  }
}

/// How one class changed between two snapshots.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapClassDiff {
  pub class_key: String,
  pub name: String,
  pub added_count: i64,
  pub removed_count: i64,
  pub added_size: i64,
  pub removed_size: i64,
  pub count_delta: i64,
  pub size_delta: i64,
  /// The objects allocated since the base snapshot, oldest first.
  pub added_ids: Vec<i64>,
  pub added_self_sizes: Vec<i64>,
  /// And the ones collected.
  pub deleted_ids: Vec<i64>,
  pub deleted_self_sizes: Vec<i64>,
}

impl From<ferridriver_audits::heap::HeapClassDiff> for HeapClassDiff {
  fn from(diff: ferridriver_audits::heap::HeapClassDiff) -> Self {
    Self {
      class_key: diff.class_key,
      name: diff.name,
      added_count: js_int(diff.added_count),
      removed_count: js_int(diff.removed_count),
      added_size: js_int(diff.added_size),
      removed_size: js_int(diff.removed_size),
      count_delta: diff.count_delta,
      size_delta: diff.size_delta,
      added_ids: diff.added_ids.into_iter().map(js_int).collect(),
      added_self_sizes: diff.added_self_sizes.into_iter().map(js_int).collect(),
      deleted_ids: diff.deleted_ids.into_iter().map(js_int).collect(),
      deleted_self_sizes: diff.deleted_self_sizes.into_iter().map(js_int).collect(),
    }
  }
}

/// One string the page holds more than one copy of.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapDuplicateString {
  pub value: String,
  pub count: i64,
  pub total_self_size: i64,
  pub total_retained_size: i64,
  pub nodes: Vec<HeapDuplicateStringNode>,
  /// V8 stores only a prefix of a very long string, so two that read
  /// alike can differ past the cut. Those group on length and hash too.
  pub truncated: bool,
  pub length: Option<i64>,
  pub hash: Option<i64>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapDuplicateStringNode {
  pub id: i64,
  pub self_size: i64,
  pub retained_size: i64,
  pub distance: i64,
}

impl From<ferridriver_audits::heap::DuplicateStringGroup> for HeapDuplicateString {
  fn from(group: ferridriver_audits::heap::DuplicateStringGroup) -> Self {
    Self {
      value: group.value,
      count: js_int(group.count),
      total_self_size: js_int(group.total_self_size),
      total_retained_size: js_int(group.total_retained_size),
      nodes: group
        .nodes
        .into_iter()
        .map(|node| HeapDuplicateStringNode {
          id: js_int(node.id),
          self_size: js_int(node.self_size),
          retained_size: js_int(node.retained_size),
          distance: node.distance,
        })
        .collect(),
      truncated: group.truncated,
      length: group.length,
      hash: group.hash,
    }
  }
}

/// The heap broken down the way the `DevTools` Memory panel's summary
/// reports it.
#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapStatistics {
  pub total: i64,
  pub native: HeapNativeStatistics,
  #[napi(js_name = "v8heap")]
  pub v8heap: HeapV8Statistics,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapNativeStatistics {
  pub total: i64,
  pub typed_arrays: i64,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct HeapV8Statistics {
  pub total: i64,
  pub code: i64,
  pub js_arrays: i64,
  pub strings: i64,
  pub system: i64,
}

impl From<ferridriver_audits::heap::Statistics> for HeapStatistics {
  fn from(stats: ferridriver_audits::heap::Statistics) -> Self {
    Self {
      total: js_int(stats.total),
      native: HeapNativeStatistics {
        total: js_int(stats.native.total),
        typed_arrays: js_int(stats.native.typed_arrays),
      },
      v8heap: HeapV8Statistics {
        total: js_int(stats.v8heap.total),
        code: js_int(stats.v8heap.code),
        js_arrays: js_int(stats.v8heap.js_arrays),
        strings: js_int(stats.v8heap.strings),
        system: js_int(stats.v8heap.system),
      },
    }
  }
}

/// What to look for. Every field left out is a filter not applied.
#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct HeapQueryOptions {
  /// A regular expression against the object's displayed name, matched
  /// case-insensitively and unanchored.
  pub class_name: Option<String>,
  /// The same, against the name of any reference the object holds.
  pub property_name: Option<String>,
  /// A V8 node type: `object`, `closure`, `string`, `array`, `code`.
  pub node_type: Option<String>,
  pub min_retained_size: Option<i64>,
  pub max_retained_size: Option<i64>,
  pub min_self_size: Option<i64>,
  pub max_self_size: Option<i64>,
  pub is_detached: Option<bool>,
  #[napi(ts_type = "'retainedSize' | 'selfSize' | 'id'")]
  pub sort_by: Option<String>,
}

impl TryFrom<HeapQueryOptions> for ferridriver_audits::heap::ObjectQuery {
  type Error = napi::Error;

  fn try_from(options: HeapQueryOptions) -> Result<Self> {
    let sort_by = match options.sort_by.as_deref() {
      None => None,
      Some("retainedSize") => Some(ferridriver_audits::heap::QuerySort::RetainedSize),
      Some("selfSize") => Some(ferridriver_audits::heap::QuerySort::SelfSize),
      Some("id") => Some(ferridriver_audits::heap::QuerySort::Id),
      Some(other) => {
        return Err(napi::Error::from_reason(format!(
          "sortBy must be 'retainedSize', 'selfSize' or 'id', got {other:?}"
        )));
      },
    };
    Ok(Self {
      class_name: options.class_name,
      property_name: options.property_name,
      node_type: options.node_type,
      min_retained_size: options
        .min_retained_size
        .map(|v| non_negative_u64(v, "minRetainedSize"))
        .transpose()?,
      max_retained_size: options
        .max_retained_size
        .map(|v| non_negative_u64(v, "maxRetainedSize"))
        .transpose()?,
      min_self_size: options
        .min_self_size
        .map(|v| non_negative_u64(v, "minSelfSize"))
        .transpose()?,
      max_self_size: options
        .max_self_size
        .map(|v| non_negative_u64(v, "maxSelfSize"))
        .transpose()?,
      is_detached: options.is_detached,
      sort_by,
    })
  }
}

/// A captured heap, with the queries on it.
#[napi]
pub struct HeapSnapshot {
  inner: std::sync::Arc<ferridriver_audits::heap::HeapSnapshot>,
}

impl HeapSnapshot {
  pub fn new(inner: ferridriver_audits::heap::HeapSnapshot) -> Self {
    Self {
      inner: std::sync::Arc::new(inner),
    }
  }
}

#[napi]
#[expect(
  clippy::needless_pass_by_value,
  reason = "napi-derive takes JS strings, functions and option bags only by value"
)]
impl HeapSnapshot {
  /// Parse a `.heapsnapshot` JSON string directly offline.
  #[napi(factory)]
  pub fn parse(json: String) -> Result<Self> {
    let snapshot = ferridriver_audits::heap::HeapSnapshot::parse(json).into_napi()?;
    Ok(Self::new(snapshot))
  }

  /// Read a `.heapsnapshot` file asynchronously from disk and parse it
  /// compactly (releasing the raw JSON text once parsed).
  #[napi]
  pub async fn from_file(path: String) -> Result<Self> {
    let snapshot = ferridriver_audits::heap::HeapSnapshot::from_file(&path)
      .await
      .into_napi()?;
    Ok(Self::new(snapshot))
  }

  /// The snapshot as a `.heapsnapshot` file holds it. Write it out to
  /// open it in the `DevTools` Memory panel.
  #[napi]
  pub fn bytes(&self) -> Buffer {
    Buffer::from(self.inner.as_json().as_bytes())
  }

  /// How the heap divides between V8 and what it does not own.
  #[napi]
  pub fn statistics(&self) -> HeapStatistics {
    self.inner.statistics().into()
  }

  /// Every byte the snapshot accounts for.
  #[napi]
  pub fn total_size(&self) -> i64 {
    js_int(self.inner.total_size())
  }

  /// How many nodes the graph holds.
  #[napi]
  pub fn node_count(&self) -> i64 {
    js_int(self.inner.node_count())
  }

  /// Every class, heaviest first, or only what one filter keeps.
  ///
  /// Four of the filters answer "what is X holding" by walking the
  /// graph AVOIDING X and keeping what the walk missed, so what comes
  /// back is what would be freed if X let go.
  #[napi]
  pub fn classes(&self, options: Option<HeapClassOptions>) -> Result<Vec<HeapClass>> {
    let filter = node_filter(options)?;
    Ok(
      self
        .inner
        .classes_with_filter(filter)
        .into_napi()?
        .into_iter()
        .map(Into::into)
        .collect(),
    )
  }

  /// Every object of one class, by the `classKey` from `classes()`.
  ///
  /// The key has to have come from `classes()` under the SAME filter: a
  /// filter changes which classes there are.
  #[napi]
  pub fn class_objects(&self, class_key: String, options: Option<HeapClassOptions>) -> Result<Vec<HeapNode>> {
    let filter = node_filter(options)?;
    Ok(
      self
        .inner
        .class_objects_with_filter(&class_key, filter)
        .into_napi()?
        .into_iter()
        .map(Into::into)
        .collect(),
    )
  }

  /// Every JavaScript realm, and how much of the heap each one owns.
  #[napi]
  pub fn native_contexts(&self) -> HeapNativeContexts {
    self.inner.native_contexts().into()
  }

  /// How much of the heap only a closure's captured scope is holding.
  #[napi]
  pub fn context_summary(&self) -> HeapContextSummary {
    self.inner.context_summary().into()
  }

  /// What one object is.
  #[napi]
  pub fn object(&self, node_id: i64) -> Result<HeapObject> {
    let id = non_negative_u64(node_id, "nodeId")?;
    Ok(self.inner.object(id).into_napi()?.into())
  }

  /// What this object points at.
  #[napi]
  pub fn edges(&self, node_id: i64) -> Result<Vec<HeapEdge>> {
    let id = non_negative_u64(node_id, "nodeId")?;
    Ok(self.inner.edges(id).into_napi()?.into_iter().map(Into::into).collect())
  }

  /// What points at this object; each answer names the retainer, not
  /// the object retained.
  #[napi]
  pub fn retainers(&self, node_id: i64) -> Result<Vec<HeapEdge>> {
    let id = non_negative_u64(node_id, "nodeId")?;
    Ok(
      self
        .inner
        .retainers(id)
        .into_napi()?
        .into_iter()
        .map(Into::into)
        .collect(),
    )
  }

  /// Every route from this object back to a GC root, nearest root
  /// first: the answer to why it is still alive.
  #[napi]
  pub fn retaining_paths(&self, node_id: i64, options: Option<HeapRetainingPathOptions>) -> Result<HeapRetainingPaths> {
    let id = non_negative_u64(node_id, "nodeId")?;
    Ok(
      self
        .inner
        .retaining_paths(id, Some(options.unwrap_or_default().into()))
        .into_napi()?
        .into(),
    )
  }

  /// What would have to let go for this object to be freed, one step at
  /// a time: itself first and the root last.
  #[napi]
  pub fn dominators(&self, node_id: i64) -> Result<Vec<HeapDominator>> {
    let id = non_negative_u64(node_id, "nodeId")?;
    Ok(
      self
        .inner
        .dominators(id)
        .into_napi()?
        .into_iter()
        .map(Into::into)
        .collect(),
    )
  }

  /// Strings the page holds more than one copy of, heaviest first.
  #[napi]
  pub fn duplicate_strings(&self) -> Vec<HeapDuplicateString> {
    self.inner.duplicate_strings().into_iter().map(Into::into).collect()
  }

  /// Find objects by what they look like.
  #[napi]
  pub fn query(&self, options: Option<HeapQueryOptions>) -> Result<Vec<HeapNode>> {
    let query = ferridriver_audits::heap::ObjectQuery::try_from(options.unwrap_or_default())?;
    Ok(
      self
        .inner
        .query(&query)
        .into_napi()?
        .into_iter()
        .map(Into::into)
        .collect(),
    )
  }

  /// Every class that gained or lost an object since an earlier
  /// snapshot of the same page, by how much it grew.
  #[napi]
  pub fn diff_since(&self, base: &HeapSnapshot) -> Vec<HeapClassDiff> {
    self.inner.diff_since(&base.inner).into_iter().map(Into::into).collect()
  }

  /// Compare this snapshot against an earlier `before` snapshot and return a
  /// structured leak report (V8/native deltas, top growing classes with
  /// dominator chains and retaining paths, detached DOM growth, and duplicate
  /// strings).
  #[napi]
  pub fn detect_leaks(&self, before: &HeapSnapshot, options: Option<serde_json::Value>) -> Result<serde_json::Value> {
    let opts: ferridriver_audits::heap::LeakOptions = match options {
      Some(value) if !value.is_null() => serde_json::from_value(value)
        .map_err(|e| napi::Error::new(napi::Status::InvalidArg, format!("invalid detectLeaks options: {e}")))?,
      _ => ferridriver_audits::heap::LeakOptions::default(),
    };
    let report = self.inner.detect_leaks(&before.inner, &opts);
    serde_json::to_value(&report).map_err(|e| napi::Error::from_reason(format!("failed to serialize leak report: {e}")))
  }

  /// Summarize this heap snapshot in a single structured report: breakdown
  /// statistics, top classes by retained size, detached DOM subtrees,
  /// closure context retention, and duplicate strings.
  #[napi]
  pub fn summary_report(&self, top_classes: Option<u32>) -> Result<serde_json::Value> {
    let top = top_classes.map_or(10, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let report = self.inner.summary_report(top);
    serde_json::to_value(&report)
      .map_err(|e| napi::Error::from_reason(format!("failed to serialize heap summary report: {e}")))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn minimal_snapshot_json(extra_node: bool) -> String {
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
      .to_owned()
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
      .to_owned()
    }
  }

  #[test]
  fn negative_ids_and_size_bounds_return_invalid_arg() {
    let filter_err = node_filter(Some(HeapClassOptions {
      filter_name: Some("attributedToNativeContext".into()),
      object_id: Some(-5),
    }))
    .unwrap_err();
    assert_eq!(filter_err.status, napi::Status::InvalidArg);

    let query_err = ferridriver_audits::heap::ObjectQuery::try_from(HeapQueryOptions {
      min_retained_size: Some(-1),
      ..Default::default()
    })
    .unwrap_err();
    assert_eq!(query_err.status, napi::Status::InvalidArg);

    let snap = HeapSnapshot::parse(minimal_snapshot_json(false)).unwrap();
    assert_eq!(snap.object(-1).unwrap_err().status, napi::Status::InvalidArg);
    assert_eq!(snap.edges(-1).unwrap_err().status, napi::Status::InvalidArg);
    assert_eq!(snap.retainers(-1).unwrap_err().status, napi::Status::InvalidArg);
    assert_eq!(
      snap.retaining_paths(-1, None).unwrap_err().status,
      napi::Status::InvalidArg
    );
    assert_eq!(snap.dominators(-1).unwrap_err().status, napi::Status::InvalidArg);
  }

  #[test]
  fn parse_summary_report_and_detect_leaks_work() {
    let before = HeapSnapshot::parse(minimal_snapshot_json(false)).unwrap();
    let after = HeapSnapshot::parse(minimal_snapshot_json(true)).unwrap();

    let summary = after.summary_report(Some(5)).unwrap();
    assert!(summary["statistics"]["total"].as_u64().unwrap_or(0) >= 2048);

    let leaks = after
      .detect_leaks(&before, Some(serde_json::json!({ "minDeltaBytes": 1 })))
      .unwrap();
    assert!(leaks["totalDeltaBytes"].as_i64().unwrap_or(0) >= 2048);
    assert!(
      leaks["growingClasses"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|c| c["name"] == "LeakedItem"))
    );
  }
}
