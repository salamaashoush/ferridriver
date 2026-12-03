//! Why a node is still alive: every route from it back to a GC root.
//!
//! A dominator chain answers "what would have to let go", one step at a
//! time. This answers the wider question `get_heapsnapshot_retaining_paths`
//! asks -- ALL the ways the graph reaches this object -- and it is a
//! forest rather than a list, because a leak usually has more than one
//! holder and the interesting one is rarely the first.
//!
//! Ported from `HeapSnapshot.ts::getRetainingPaths`, minus the
//! retainers-view ignore list. That set is a `DevTools` UI affordance --
//! a reader clicks a retainer to stop it being counted -- and nothing
//! outside the panel ever adds to it, so upstream's two checks against
//! it are constant here.

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::analysis::Analysis;

/// Distance 0 is the synthetic root and 1 is `(GC roots)`, so a node
/// two edges out is already a root as far as a retaining path is
/// concerned and the walk stops there.
const ROOT_DISTANCE: i64 = 2;

/// The limits `get_heapsnapshot_retaining_paths` defaults to.
pub const DEFAULT_MAX_DEPTH: usize = 30;
pub const DEFAULT_MAX_NODES: usize = 5000;
pub const DEFAULT_MAX_SIBLINGS: usize = 100;

/// One retaining edge, with everything it in turn is retained by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetainingEdge {
  pub edge_index: usize,
  pub edge_name: String,
  pub edge_type: String,
  pub node_id: u64,
  pub node_index: usize,
  pub node_name: String,
  pub distance: i64,
  pub children: Vec<RetainingEdge>,
}

/// Which limit stopped the walk, so a caller can tell a complete answer
/// from a truncated one.
///
/// Upstream leaves a bound out of its own JSON when it did not bite;
/// all three are always present here, because a caller reading
/// `limitsReached.depth` should not have to tell `false` from absent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LimitsReached {
  pub depth: bool,
  pub nodes: bool,
  pub siblings: bool,
}

/// Everything holding one node, and what the search gave up on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetainingPaths {
  pub paths: Vec<RetainingEdge>,
  pub limits_reached: LimitsReached,
}

/// The limits a search runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathLimits {
  pub depth: usize,
  pub nodes: usize,
  pub siblings: usize,
}

impl Default for PathLimits {
  fn default() -> Self {
    Self {
      depth: DEFAULT_MAX_DEPTH,
      nodes: DEFAULT_MAX_NODES,
      siblings: DEFAULT_MAX_SIBLINGS,
    }
  }
}

impl Analysis {
  /// Every route from this node back to a GC root, nearest root first.
  ///
  /// Bounded three ways, because the retainer graph of a real page is
  /// enormous and cyclic: how deep a path may go, how many nodes the
  /// whole search may touch, and how many retainers one node may
  /// contribute. Whichever bound bit is reported alongside the result
  /// rather than silently truncating it.
  #[must_use]
  pub fn retaining_paths(&self, ordinal: usize, limits: PathLimits) -> RetainingPaths {
    let mut walk = Walk {
      analysis: self,
      limits,
      traversed: 0,
      visiting: FxHashSet::default(),
      visited: FxHashMap::default(),
      reached: LimitsReached::default(),
    };
    let paths = walk.build(ordinal);
    RetainingPaths {
      paths,
      limits_reached: walk.reached,
    }
  }
}

/// One retainer of the node being expanded, kept until they can be
/// ordered by how close to a root they sit.
#[derive(Clone, Copy)]
struct Candidate {
  slot: usize,
  distance: i64,
  ordinal: usize,
}

/// One active DFS expansion frame on the explicit heap stack.
struct Frame {
  ordinal: usize,
  depth: usize,
  candidates: Vec<Candidate>,
  next_candidate: usize,
  forest: Vec<RetainingEdge>,
  /// The candidate currently being expanded by the child frame on top of us.
  pending_candidate: Option<Candidate>,
}

struct Walk<'a> {
  analysis: &'a Analysis,
  limits: PathLimits,
  traversed: usize,
  /// On the current path, so following it again would be a cycle.
  visiting: FxHashSet<usize>,
  /// The shallowest depth this node has already been expanded at.
  visited: FxHashMap<usize, usize>,
  reached: LimitsReached,
}

impl Walk<'_> {
  fn try_enter(&mut self, ordinal: usize, depth: usize) -> Option<Frame> {
    self.traversed += 1;
    if self.traversed > self.limits.nodes {
      self.reached.nodes = true;
      return None;
    }
    if depth >= self.limits.depth {
      self.reached.depth = true;
      return None;
    }
    // Already a root, so there is no path left to describe.
    if self.analysis.distance(ordinal) <= ROOT_DISTANCE {
      return None;
    }
    if self.visiting.contains(&ordinal) {
      return None;
    }
    // Revisited only from higher up, where a shorter path to a root may
    // still exist that the deeper visit could not reach.
    if self
      .visited
      .get(&ordinal)
      .is_some_and(|&prev_depth| depth >= prev_depth)
    {
      return None;
    }

    self.visiting.insert(ordinal);
    let candidates = self.candidates(ordinal, depth);
    Some(Frame {
      ordinal,
      depth,
      candidates,
      next_candidate: 0,
      forest: Vec::new(),
      pending_candidate: None,
    })
  }

  fn make_edge(&self, candidate: Candidate, children: Vec<RetainingEdge>) -> RetainingEdge {
    let analysis = self.analysis;
    let edge = analysis.retaining_edges[candidate.slot];
    RetainingEdge {
      edge_index: edge * analysis.snapshot.edge_layout.field_count,
      edge_name: analysis.edge_display_name(edge),
      edge_type: analysis.edge_type_name(edge).to_string(),
      node_id: analysis.snapshot.node_id(candidate.ordinal),
      node_index: analysis.node_index(candidate.ordinal),
      node_name: analysis.node_name(candidate.ordinal),
      distance: candidate.distance,
      children,
    }
  }

  /// Iterative DFS over the retainer graph, preserving exact candidate
  /// order and traversal accounting without risking call-stack overflow.
  fn build(&mut self, root_ordinal: usize) -> Vec<RetainingEdge> {
    let Some(first) = self.try_enter(root_ordinal, 0) else {
      return Vec::new();
    };
    let mut stack = vec![first];

    while let Some(top) = stack.last_mut() {
      if top.next_candidate < top.candidates.len() {
        let candidate = top.candidates[top.next_candidate];
        top.next_candidate += 1;
        let depth = top.depth;

        if candidate.distance == ROOT_DISTANCE {
          // A root ends the path, and costs one node of the budget.
          self.traversed += 1;
          if self.traversed > self.limits.nodes {
            self.reached.nodes = true;
            // Match `break` out of the candidate loop: finalize this frame.
            top.next_candidate = top.candidates.len();
            continue;
          }
          let edge = self.make_edge(candidate, Vec::new());
          top.forest.push(edge);
        } else if let Some(child_frame) = self.try_enter(candidate.ordinal, depth + 1) {
          top.pending_candidate = Some(candidate);
          stack.push(child_frame);
        }
        continue;
      }

      // All candidates for `top` have been processed: pop and return its forest.
      let Some(finished) = stack.pop() else {
        break;
      };
      self.visiting.remove(&finished.ordinal);
      self.visited.insert(finished.ordinal, finished.depth);

      if let Some(parent) = stack.last_mut() {
        if let Some(candidate) = parent.pending_candidate.take()
          && !finished.forest.is_empty()
        {
          let edge = self.make_edge(candidate, finished.forest);
          parent.forest.push(edge);
        }
      } else {
        return finished.forest;
      }
    }

    Vec::new()
  }

  /// The retainers worth following.
  ///
  /// A weak edge holds nothing, and an unreachable retainer is no route
  /// to a root. The rest are kept only if a root is still within reach:
  /// a retainer `d` from a root needs exactly `d - 2` more edges, so one
  /// that cannot fit in the remaining depth is dropped here rather than
  /// recursed into and abandoned.
  fn candidates(&mut self, ordinal: usize, depth: usize) -> Vec<Candidate> {
    let analysis = self.analysis;
    let mut candidates = Vec::new();
    for slot in analysis.first_retainer_index[ordinal]..analysis.first_retainer_index[ordinal + 1] {
      let edge = analysis.retaining_edges[slot];
      if analysis.snapshot.edge_type(edge) == analysis.snapshot.edge_types.weak {
        continue;
      }
      let retainer = analysis.retaining_nodes[slot];
      let distance = analysis.distance(retainer);
      if distance < 0 {
        continue;
      }
      let remaining = i64::try_from(self.limits.depth - depth).unwrap_or(i64::MAX);
      if distance - ROOT_DISTANCE < remaining {
        candidates.push(Candidate {
          slot,
          distance,
          ordinal: retainer,
        });
      } else {
        self.reached.depth = true;
      }
    }
    // Nearest to a root first, ties in the order the heap holds them.
    candidates.sort_by_key(|candidate| candidate.distance);
    if candidates.len() > self.limits.siblings {
      self.reached.siblings = true;
      candidates.truncate(self.limits.siblings);
    }
    candidates
  }
}

#[cfg(test)]
mod tests {
  use super::PathLimits;
  use crate::{Analysis, Snapshot};

  /// Build a synthetic chain `root -> Window -> n_0 -> n_1 -> ... -> n_{len-1}`
  /// plus a cycle edge `n_{len-1} -> n_0` to exercise deep iterative DFS and
  /// cycle avoidance without hitting OS stack limits.
  fn deep_chain_snapshot(chain_len: usize) -> crate::Result<Analysis> {
    // Nodes:
    //   0: synthetic "(root)" -> edge to node 1
    //   1: object "Window" (user root, distance 1) -> edge to node 2
    //   2: object "Holder" (distance 2 = ROOT_DISTANCE) -> edge to node 3
    //   3..3+chain_len: objects "Link" forming a chain of `chain_len` links,
    //                   with the tail also pointing back to node 3 (a cycle).
    let node_count = 3 + chain_len;
    let mut nodes = Vec::with_capacity(node_count * 6);
    let mut edges = Vec::with_capacity((2 + chain_len) * 3);

    // node 0: root
    nodes.extend_from_slice(&[9, 1, 1, 0, 1, 0]);
    edges.extend_from_slice(&[2, 4, 6]); // -> node 1

    // node 1: Window (distance 1)
    nodes.extend_from_slice(&[3, 2, 3, 64, 1, 0]);
    edges.extend_from_slice(&[2, 4, 12]); // -> node 2

    // node 2: Holder (distance 2)
    nodes.extend_from_slice(&[3, 3, 5, 64, 1, 0]);
    edges.extend_from_slice(&[2, 4, 18]); // -> node 3

    for i in 0..chain_len {
      let ordinal = 3 + i;
      let id = 7 + (i as u64) * 2;
      let target = if i + 1 < chain_len { ordinal + 1 } else { 3 };
      nodes.extend_from_slice(&[3, 5, id, 32, 1, 0]);
      edges.extend_from_slice(&[2, 4, (target * 6) as u64]);
    }

    let edge_count = edges.len() / 3;
    let text = serde_json::json!({
      "snapshot": {
        "meta": {
          "node_fields": ["type", "name", "id", "self_size", "edge_count", "detachedness"],
          "node_types": [
            ["hidden", "array", "string", "object", "code", "closure", "regexp", "number", "native", "synthetic"],
            "string",
            "number",
            "number",
            "number",
            "number"
          ],
          "edge_fields": ["type", "name_or_index", "to_node"],
          "edge_types": [
            ["context", "element", "property", "internal", "hidden", "shortcut", "weak"],
            "string_or_number",
            "node"
          ]
        },
        "node_count": node_count,
        "edge_count": edge_count
      },
      "nodes": nodes,
      "edges": edges,
      "strings": ["", "(root)", "Window", "Holder", "next", "Link"]
    })
    .to_string();

    Ok(Analysis::new(Snapshot::parse(&text)?))
  }

  #[test]
  fn iterative_retaining_paths_walks_deep_chain_with_cycle() -> crate::Result<()> {
    let chain_len = 250;
    let analysis = deep_chain_snapshot(chain_len)?;
    let tail = 3 + chain_len - 1;

    // Budget large enough for both the 250-link chain and checking the cycle
    // back-edge (which is rejected by `visiting`, not by depth truncation).
    let result = analysis.retaining_paths(
      tail,
      PathLimits {
        depth: 600,
        nodes: 2000,
        siblings: 10,
      },
    );
    assert!(!result.limits_reached.depth);
    assert!(!result.limits_reached.nodes);
    assert!(!result.limits_reached.siblings);
    assert_eq!(result.paths.len(), 1);

    // Follow the single retaining path all the way back to Holder (distance 2).
    let mut depth = 0usize;
    let mut cursor = &result.paths[0];
    while !cursor.children.is_empty() {
      assert_eq!(cursor.children.len(), 1);
      cursor = &cursor.children[0];
      depth += 1;
    }
    assert_eq!(depth, chain_len - 1);
    assert_eq!(cursor.node_name, "Holder");
    assert_eq!(cursor.distance, 2);

    // Tight depth budget stops early and reports `limits_reached.depth`.
    let truncated = analysis.retaining_paths(
      tail,
      PathLimits {
        depth: 50,
        nodes: 2000,
        siblings: 10,
      },
    );
    assert!(truncated.limits_reached.depth);
    assert_eq!(truncated.paths.len(), 0);
    Ok(())
  }
}
