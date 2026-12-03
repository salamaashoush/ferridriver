//! The event-driven page-load simulation.
//!
//! From devtools-frontend `lantern/simulation/Simulator.ts`, plus the
//! connection pool and DNS cache it drives.
//!
//! The loop is: start whatever can start, work out which in-flight node
//! finishes soonest, advance every node by exactly that much, repeat. It
//! is the "advance to the next event" shape rather than a fixed tick, so
//! its cost is proportional to the number of state changes and not to
//! the simulated duration.

use rustc_hash::FxHashMap;

use crate::lantern::constants::Throttling;
use crate::lantern::graph::{Graph, NodeId, NodeKind, RequestFacts};
use crate::lantern::network_analyzer::{DEFAULT_SERVER_RESPONSE_TIME, NetworkAnalysis};
use crate::lantern::tcp::{DownloadOptions, TcpConnection};

/// Chrome's own cap on parallel delayable requests.
const MAXIMUM_CONCURRENT_REQUESTS: usize = 10;

/// Connections a browser opens per origin over HTTP/1.
const CONNECTIONS_PER_ORIGIN: usize = 6;

/// Past this a task is almost certainly not CPU-bound, and scaling it
/// further just invents time.
const MAXIMUM_CPU_TASK_DURATION_MS: f64 = 10_000.0;

/// DNS is assumed to cost this many round trips.
const DNS_RESOLUTION_RTT_MULTIPLIER: f64 = 2.0;

/// Guard against a graph that never settles.
const MAX_ITERATIONS: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
  Unreachable,
  NotReady,
  Ready,
  InProgress,
  Complete,
}

#[derive(Debug, Clone, Default)]
struct Timing {
  start_time: f64,
  end_time: f64,
  time_elapsed: f64,
  /// A node can be told to advance past the boundary it was measured
  /// to; the excess is carried so it is not charged twice.
  time_elapsed_overshoot: f64,
  bytes_downloaded: f64,
  estimated_time_elapsed: f64,
}

/// What one simulation run changes as it goes.
///
/// Indexed densely by `NodeId` (`0..graph.nodes.len()`) so the hot event
/// loop avoids hash lookups, per-iteration allocations, and `Timing` clones.
struct Run {
  state: Vec<State>,
  timings: Vec<Timing>,
  active_cpu: usize,
  active_network: usize,
  pool: ConnectionPool,
  dns: DnsCache,
}

#[derive(Debug, Clone)]
pub struct SimulationResult {
  /// Simulated wall time in milliseconds.
  pub time_ms: f64,
  /// Per node, when it started and finished in that simulated timeline.
  pub node_timings: FxHashMap<NodeId, (f64, f64)>,
}

#[derive(Debug, thiserror::Error)]
pub enum SimulationError {
  #[error("cannot simulate a graph containing a cycle")]
  Cycle,
  #[error("simulation stalled: no node could start")]
  Stalled,
  #[error("simulation exceeded {MAX_ITERATIONS} iterations")]
  TooManyIterations,
}

pub struct Simulator<'a> {
  facts: &'a [RequestFacts],
  rtt: f64,
  throughput: f64,
  cpu_slowdown: f64,
  layout_slowdown: f64,
  analysis: &'a NetworkAnalysis,
}

impl<'a> Simulator<'a> {
  #[must_use]
  pub fn new(facts: &'a [RequestFacts], analysis: &'a NetworkAnalysis, throttling: Throttling) -> Self {
    Self {
      facts,
      rtt: throttling.rtt_ms,
      throughput: throttling.throughput_bps,
      cpu_slowdown: throttling.cpu_slowdown_multiplier,
      // Upstream stacks the two rather than choosing between them, so
      // Slow 4G lays out at 2x and not at half speed.
      layout_slowdown: throttling.cpu_slowdown_multiplier * throttling.layout_task_multiplier,
      analysis,
    }
  }

  /// Run the graph to completion and report how long it took.
  ///
  /// # Errors
  ///
  /// [`SimulationError::Cycle`] when the graph is not a DAG, and
  /// [`SimulationError::Stalled`] when no node can start, which happens
  /// on a graph whose cache and connection-reuse flags disagree.
  pub fn simulate(&self, graph: &Graph) -> Result<SimulationResult, SimulationError> {
    if graph.has_cycle() {
      return Err(SimulationError::Cycle);
    }
    let reachable = graph.reachable();
    if reachable.is_empty() {
      return Ok(SimulationResult {
        time_ms: 0.0,
        node_timings: FxHashMap::default(),
      });
    }

    let mut state = vec![State::Unreachable; graph.nodes.len()];
    for &node in &reachable {
      state[node] = State::NotReady;
    }
    let mut run = Run {
      state,
      timings: vec![Timing::default(); graph.nodes.len()],
      active_cpu: 0,
      active_network: 0,
      pool: ConnectionPool::new(self.facts, self.analysis, self.rtt, self.throughput),
      dns: DnsCache::new(self.rtt),
    };
    let mut total_elapsed = 0.0f64;
    let mut ready: Vec<NodeId> = Vec::new();
    let mut in_progress: Vec<NodeId> = Vec::new();
    let mut completed: Vec<NodeId> = Vec::new();

    run.mark_ready_if_possible(graph, graph.root, total_elapsed, &mut ready);

    for iteration in 0.. {
      if iteration > MAX_ITERATIONS {
        return Err(SimulationError::TooManyIterations);
      }
      if ready.is_empty() && in_progress.is_empty() {
        break;
      }

      sort_ready(&mut ready, graph, self.facts);
      for &node in &ready {
        self.start_if_possible(graph, node, total_elapsed, &mut run, &mut in_progress);
      }
      ready.retain(|&node| run.state[node] == State::Ready);

      if in_progress.is_empty() {
        return Err(SimulationError::Stalled);
      }

      // Every in-flight request shares the link.
      if run.active_network > 0 {
        run
          .pool
          .set_shared_throughput(self.throughput / crate::units::len_to_f64(run.active_network));
      }

      let mut minimum = f64::INFINITY;
      for &node in &in_progress {
        let est = self.estimate_time_remaining(graph, node, &mut run);
        if est < minimum {
          minimum = est;
        }
      }
      if !minimum.is_finite() {
        return Err(SimulationError::TooManyIterations);
      }
      total_elapsed += minimum;

      completed.clear();
      for &node in &in_progress {
        if self.advance(graph, node, minimum, total_elapsed, &mut run) {
          completed.push(node);
        }
      }
      in_progress.retain(|&node| run.state[node] == State::InProgress);

      // A completed node may have unblocked its dependents.
      for &node in &completed {
        for &dependent in &graph.dependents[node] {
          if run.state[dependent] == State::NotReady {
            run.mark_ready_if_possible(graph, dependent, total_elapsed, &mut ready);
          }
        }
      }
    }

    let mut node_timings = FxHashMap::with_capacity_and_hasher(reachable.len(), rustc_hash::FxBuildHasher);
    for node in reachable {
      let t = &run.timings[node];
      node_timings.insert(node, (t.start_time, t.end_time));
    }

    Ok(SimulationResult {
      time_ms: total_elapsed,
      node_timings,
    })
  }

  fn start_if_possible(&self, graph: &Graph, node: NodeId, now: f64, run: &mut Run, in_progress: &mut Vec<NodeId>) {
    match graph.nodes[node].kind {
      // One main thread, so one CPU task at a time.
      NodeKind::Cpu { .. } => {
        if run.active_cpu == 0 {
          run.start(graph, node, now, in_progress);
        }
      },
      NodeKind::Network(request) => {
        let fact = &self.facts[request];
        if fact.delivery.is_connectionless() {
          run.start(graph, node, now, in_progress);
          return;
        }
        if run.active_network >= MAXIMUM_CONCURRENT_REQUESTS {
          return;
        }
        if run.pool.acquire(request).is_some() {
          run.start(graph, node, now, in_progress);
        }
      },
    }
  }

  fn estimate_time_remaining(&self, graph: &Graph, node: NodeId, run: &mut Run) -> f64 {
    let timing = &mut run.timings[node];
    let estimated = match graph.nodes[node].kind {
      NodeKind::Cpu {
        duration_us,
        did_perform_layout,
        ..
      } => {
        let multiplier = if did_perform_layout {
          self.layout_slowdown
        } else {
          self.cpu_slowdown
        };
        let total = (crate::units::micros_to_ms(duration_us) * multiplier)
          .round()
          .min(MAXIMUM_CPU_TASK_DURATION_MS);
        total - timing.time_elapsed
      },
      NodeKind::Network(request) => {
        let fact = &self.facts[request];
        if fact.delivery.is_cached() {
          // Seek plus a sequential read: 8ms and 20ms per megabyte.
          let mb = crate::units::count_to_f64(fact.resource_size) / 1024.0 / 1024.0;
          8.0 + 20.0 * mb - timing.time_elapsed
        } else if fact.delivery.is_connectionless() {
          // Decoding a data URL: 2ms and 10ms per megabyte.
          let mb = crate::units::count_to_f64(fact.resource_size) / 1024.0 / 1024.0;
          2.0 + 10.0 * mb - timing.time_elapsed
        } else {
          let dns_time = run.dns.time_until_resolution(&fact.host, timing.start_time, true);
          let connection = run.pool.active(request);
          let remaining = crate::units::count_to_f64(fact.transfer_size) - timing.bytes_downloaded;
          connection
            .simulate_download_until(
              remaining,
              DownloadOptions {
                dns_resolution_time: dns_time,
                time_already_elapsed: timing.time_elapsed,
                maximum_time_to_elapse: f64::INFINITY,
              },
            )
            .time_elapsed
        }
      },
    };
    let estimated = estimated + timing.time_elapsed_overshoot;
    timing.estimated_time_elapsed = estimated;
    estimated
  }

  fn advance(&self, graph: &Graph, node: NodeId, period: f64, now: f64, run: &mut Run) -> bool {
    let estimated = run.timings[node].estimated_time_elapsed;
    // The node whose estimate set the period is the one that finishes.
    let finished = (estimated - period).abs() < f64::EPSILON;

    let connectionless = match graph.nodes[node].kind {
      NodeKind::Cpu { .. } => true,
      NodeKind::Network(request) => {
        let fact = &self.facts[request];
        fact.delivery.is_connectionless() || fact.delivery.is_cached()
      },
    };

    if connectionless {
      if finished {
        run.complete(graph, node, now);
        return true;
      }
      run.timings[node].time_elapsed += period;
      return false;
    }

    let NodeKind::Network(request) = graph.nodes[node].kind else {
      return false;
    };
    let fact = &self.facts[request];
    let timing = &mut run.timings[node];
    let dns_time = run.dns.time_until_resolution(&fact.host, timing.start_time, true);
    let remaining = crate::units::count_to_f64(fact.transfer_size) - timing.bytes_downloaded;
    let calculation = run.pool.active(request).simulate_download_until(
      remaining,
      DownloadOptions {
        dns_resolution_time: dns_time,
        time_already_elapsed: timing.time_elapsed,
        maximum_time_to_elapse: period - timing.time_elapsed_overshoot,
      },
    );
    run.pool.record_progress(
      request,
      calculation.congestion_window,
      calculation.extra_bytes_downloaded,
    );

    if finished {
      run.pool.release(request);
      run.complete(graph, node, now);
      true
    } else {
      timing.time_elapsed += calculation.time_elapsed;
      timing.time_elapsed_overshoot += calculation.time_elapsed - period;
      timing.bytes_downloaded += calculation.bytes_downloaded;
      false
    }
  }
}

impl Run {
  fn mark_ready_if_possible(&mut self, graph: &Graph, node: NodeId, now: f64, ready: &mut Vec<NodeId>) {
    if graph.dependencies[node]
      .iter()
      .all(|&d| self.state[d] == State::Complete)
    {
      self.state[node] = State::Ready;
      self.timings[node].start_time = now;
      ready.push(node);
    }
  }

  fn start(&mut self, graph: &Graph, node: NodeId, now: f64, in_progress: &mut Vec<NodeId>) {
    self.state[node] = State::InProgress;
    self.timings[node].start_time = now;
    match graph.nodes[node].kind {
      NodeKind::Cpu { .. } => self.active_cpu += 1,
      NodeKind::Network(_) => self.active_network += 1,
    }
    in_progress.push(node);
  }

  fn complete(&mut self, graph: &Graph, node: NodeId, now: f64) {
    self.state[node] = State::Complete;
    self.timings[node].end_time = now;
    match graph.nodes[node].kind {
      NodeKind::Cpu { .. } => self.active_cpu = self.active_cpu.saturating_sub(1),
      NodeKind::Network(_) => self.active_network = self.active_network.saturating_sub(1),
    }
  }
}

/// Ready nodes in the order a browser would start them: by priority,
/// then by when they were observed to start.
fn sort_ready(nodes: &mut [NodeId], graph: &Graph, facts: &[RequestFacts]) {
  nodes.sort_by(|a, b| {
    let key = |node: &NodeId| {
      let penalty = match graph.nodes[*node].kind {
        NodeKind::Network(request) => priority_penalty(&facts[request].priority),
        NodeKind::Cpu { .. } => 0.0,
      };
      crate::units::micros_to_ms(graph.nodes[*node].start_time_us) + penalty * 1000.0
    };
    key(a).total_cmp(&key(b))
  });
}

/// Lower-priority requests are started later, in round trips.
fn priority_penalty(priority: &str) -> f64 {
  match priority {
    "VeryHigh" => 0.0,
    "High" => 0.25,
    "Medium" => 0.5,
    "Low" => 1.0,
    _ => 2.0,
  }
}

/// Connections, grouped by interned origin id, as a browser would keep them.
struct ConnectionPool {
  /// `by_origin[origin_id][slot] = (connection, in_use)`
  by_origin: Vec<Vec<(TcpConnection, bool)>>,
  /// request index -> `(origin_id, slot)` while assigned
  assigned: Vec<Option<(usize, usize)>>,
  /// Active `(origin_id, slot)` pairs (bounded by `MAXIMUM_CONCURRENT_REQUESTS`).
  in_use: Vec<(usize, usize)>,
  /// request index -> `origin_id`, so the hot path never hashes or clones strings.
  origin_by_request: Vec<Option<usize>>,
}

impl ConnectionPool {
  fn new(facts: &[RequestFacts], analysis: &NetworkAnalysis, rtt: f64, throughput: f64) -> Self {
    let mut origin_ids: FxHashMap<&str, usize> = FxHashMap::default();
    let mut by_origin: Vec<Vec<(TcpConnection, bool)>> = Vec::new();
    let mut origin_by_request = vec![None; facts.len()];

    for (index, fact) in facts.iter().enumerate() {
      if fact.delivery.is_connectionless() {
        continue;
      }
      let origin_id = if let Some(&id) = origin_ids.get(fact.origin.as_str()) {
        id
      } else {
        let id = by_origin.len();
        origin_ids.insert(fact.origin.as_str(), id);
        by_origin.push(Vec::new());
        id
      };
      origin_by_request[index] = Some(origin_id);
      let additional = analysis
        .additional_rtt_by_origin
        .get(&fact.origin)
        .copied()
        .unwrap_or(0.0);
      // A measured zero means the estimate was clamped: the observed
      // time to first byte came out no larger than the round trip, so
      // the trace could not separate the server from the network. No
      // server answers instantly, and upstream reads a zero the same
      // way — `serverResponseTimeByOrigin.get(origin) || DEFAULT` in
      // JavaScript falls through on zero as well as on absence.
      let response = analysis
        .server_response_time_by_origin
        .get(&fact.origin)
        .copied()
        .filter(|measured| *measured > 0.0)
        .unwrap_or(DEFAULT_SERVER_RESPONSE_TIME);
      let connection = TcpConnection::new(
        rtt + additional,
        throughput,
        response,
        fact.delivery.is_tls(),
        fact.delivery.is_h2(),
      );
      by_origin[origin_id].push((connection, false));
    }

    // An origin must have enough connections to saturate the link. h2
    // multiplexes, so one is already enough there.
    for connections in &mut by_origin {
      let minimum = if connections.first().is_some_and(|(c, _)| c.h2) {
        1
      } else {
        CONNECTIONS_PER_ORIGIN
      };
      while connections.len() < minimum {
        let template = connections[0].0.clone();
        connections.push((template, false));
      }
    }

    Self {
      by_origin,
      assigned: vec![None; facts.len()],
      in_use: Vec::with_capacity(MAXIMUM_CONCURRENT_REQUESTS),
      origin_by_request,
    }
  }

  /// Take the free connection with the largest congestion window: it is
  /// already warmed up and will finish soonest.
  fn acquire(&mut self, request: usize) -> Option<()> {
    if self.assigned.get(request).copied().flatten().is_some() {
      return Some(());
    }
    let origin_id = self.origin_by_request.get(request).copied().flatten()?;
    let connections = self.by_origin.get_mut(origin_id)?;
    let slot = connections
      .iter()
      .enumerate()
      .filter(|(_, (_, in_use))| !*in_use)
      .max_by(|a, b| a.1.0.congestion_window.total_cmp(&b.1.0.congestion_window))
      .map(|(slot, _)| slot)?;

    connections[slot].1 = true;
    self.in_use.push((origin_id, slot));
    self.assigned[request] = Some((origin_id, slot));
    Some(())
  }

  fn active(&self, request: usize) -> &TcpConnection {
    let (origin_id, slot) = self.assigned[request].unwrap_or((0, 0));
    &self.by_origin[origin_id][slot].0
  }

  fn record_progress(&mut self, request: usize, congestion_window: f64, extra_bytes: f64) {
    if let Some((origin_id, slot)) = self.assigned.get(request).copied().flatten()
      && let Some((connection, _)) = self.by_origin.get_mut(origin_id).and_then(|c| c.get_mut(slot))
    {
      connection.congestion_window = congestion_window;
      connection.h2_overflow_bytes_downloaded = extra_bytes;
    }
  }

  fn release(&mut self, request: usize) {
    if let Some((origin_id, slot)) = self.assigned.get_mut(request).and_then(Option::take) {
      if let Some((connection, in_use)) = self.by_origin.get_mut(origin_id).and_then(|c| c.get_mut(slot)) {
        connection.warmed = true;
        *in_use = false;
      }
      if let Some(pos) = self.in_use.iter().position(|pair| *pair == (origin_id, slot)) {
        self.in_use.swap_remove(pos);
      }
    }
  }

  fn set_shared_throughput(&mut self, throughput: f64) {
    for &(origin_id, slot) in &self.in_use {
      if let Some((connection, _)) = self.by_origin.get_mut(origin_id).and_then(|c| c.get_mut(slot)) {
        connection.throughput = throughput;
      }
    }
  }
}

/// Domains already resolved cost nothing to resolve again.
struct DnsCache {
  rtt: f64,
  resolved: FxHashMap<String, f64>,
}

impl DnsCache {
  fn new(rtt: f64) -> Self {
    Self {
      rtt,
      resolved: FxHashMap::default(),
    }
  }

  fn time_until_resolution(&mut self, host: &str, requested_at: f64, update: bool) -> f64 {
    let mut time_until = self.rtt * DNS_RESOLUTION_RTT_MULTIPLIER;
    if let Some(resolved_at) = self.resolved.get_mut(host) {
      time_until = time_until.min((*resolved_at - requested_at).max(0.0));
      if update {
        let next = requested_at + time_until;
        *resolved_at = resolved_at.min(next);
      }
      return time_until;
    }
    if update {
      self.resolved.insert(host.to_string(), requested_at + time_until);
    }
    time_until
  }
}
