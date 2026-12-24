//! Where the event handlers and components of an element are written.

use ferridriver::cdp::dom_debugger::GetEventListeners;
use ferridriver::cdp::runtime::{GetProperties, GetPropertiesResponse};
use rustc_hash::FxHashSet;
use serde::Deserialize;

use super::ax::page_name;
use super::css_rules::from_zero;
use super::probes::{
  ANGULAR_COMPONENTS_JS, RawOwnerMeta, TIER1_FN_HARVEST_PROBE_JS, extract_harvested_entries, harvested, text_of,
};
use super::stack::should_ignore_script_url;
use super::{HARVEST_OBJECT_GROUP, MAX_OWNERS, ProvenanceResolver};
use crate::types::{HandlerProvenance, OwnerFrame, SourceProvenance};

/// Maximum depth when unwrapping bound functions via `[[TargetFunction]]`.
const MAX_BOUND_UNWRAP_DEPTH: usize = 8;
impl ProvenanceResolver {
  /// Ask Angular's own debug API for the component that owns the element and the ones above it. It
  /// patches lookup caches onto the DOM as it goes, so it cannot run under `throwOnSideEffect`.
  pub(super) async fn resolve_angular_components(&mut self, object_id: &str) -> Vec<OwnerFrame> {
    let mut frames = Vec::new();
    if let Ok(Some(props)) = self
      .call_for_properties(object_id, "angular", ANGULAR_COMPONENTS_JS, false)
      .await
      && self.ensure_debugger_enabled().await.is_ok()
    {
      let (names, constructors) = extract_harvested_entries(&props);
      for index in 0..=MAX_OWNERS {
        let Some(constructor) = constructors.get(&index) else {
          break;
        };
        if let Some(loc) = self.resolve_function_location(constructor).await {
          let name = names.get(&index).map(String::as_str).filter(|name| !name.is_empty());
          frames.push(OwnerFrame {
            component: page_name(name.or(loc.function_name.as_deref()).unwrap_or("AngularComponent")),
            env: None,
            workspace_file: loc.workspace_file,
            untrusted_source_url: loc.untrusted_source_url,
            line: loc.line,
            column: loc.column,
          });
        }
      }
    }
    self.release_object_group(HARVEST_OBJECT_GROUP).await;
    frames
  }

  pub(super) async fn build_owner_frame(&mut self, raw: &RawOwnerMeta) -> OwnerFrame {
    if let Some(frame) = raw.recorded_position(self.workspace_root.as_deref()) {
      return frame;
    }
    let frames = raw.creation_stack();
    if let Some(top) = frames.first() {
      let loc = self.map_stack_frame(top).await;
      return OwnerFrame {
        component: page_name(&raw.name),
        env: raw.env.clone(),
        workspace_file: loc.workspace_file,
        untrusted_source_url: loc.untrusted_source_url,
        line: loc.line,
        column: loc.column,
      };
    }

    OwnerFrame {
      component: page_name(&raw.name),
      env: raw.env.clone(),
      workspace_file: None,
      untrusted_source_url: None,
      line: None,
      column: None,
    }
  }

  pub(super) async fn resolve_harvested_functions(&mut self, object_id: &str, provenance: &mut SourceProvenance) {
    let mut harvested = self
      .harvest_object(object_id, "handlers", TIER1_FN_HARVEST_PROBE_JS, true)
      .await;
    if harvested.is_err() {
      harvested = self
        .harvest_object(object_id, "handlers", TIER1_FN_HARVEST_PROBE_JS, false)
        .await;
    }
    if let Ok(Some(props)) = harvested {
      let (meta_by_idx, fn_by_idx) = extract_harvested_entries(&props);
      if !fn_by_idx.is_empty() && self.ensure_debugger_enabled().await.is_ok() {
        let mut indices: Vec<usize> = fn_by_idx.keys().copied().collect();
        indices.sort_unstable();
        for idx in indices {
          if let (Some(meta_raw), Some(fn_oid)) = (meta_by_idx.get(&idx), fn_by_idx.get(&idx))
            && let Some(loc) = self.resolve_function_location(fn_oid).await
          {
            apply_harvested_function_entry(meta_raw, loc, provenance);
          }
        }
      }
    }

    self.release_object_group(HARVEST_OBJECT_GROUP).await;
  }

  pub(super) async fn resolve_dom_event_listeners(&mut self, object_id: &str, provenance: &mut SourceProvenance) {
    let ask = GetEventListeners {
      object_id,
      depth: Some(1),
      pierce: Some(true),
    };
    let Ok(reply) = self.send_bounded(&ask).await else {
      return;
    };
    if reply.listeners.is_empty() {
      return;
    }
    let _ = self.ensure_debugger_enabled().await;

    for listener in reply.listeners.into_iter().take(12) {
      let handler_oid = listener.handler.and_then(|handler| handler.object_id);

      let resolved = if let Some(ref oid) = handler_oid {
        let loc = self.resolve_function_location(oid).await;
        self.release_object(oid).await;
        loc
      } else {
        None
      };

      let final_loc = if resolved.is_some() {
        resolved
      } else {
        let (line0, col0) = (from_zero(listener.line_number), from_zero(listener.column_number));
        self
          .map_script_location_0based(&listener.script_id, line0, col0, None)
          .await
      };

      if let Some(loc) = final_loc {
        // Skip noisy framework root event delegates living in node_modules.
        if loc
          .untrusted_source_url
          .as_deref()
          .is_some_and(should_ignore_script_url)
        {
          continue;
        }
        push_unique_handler(
          &mut provenance.handlers,
          HandlerProvenance {
            event: listener.r#type,
            source: "dom".to_owned(),
            function_name: loc.function_name.as_deref().map(page_name),
            workspace_file: loc.workspace_file,
            untrusted_source_url: loc.untrusted_source_url,
            line: loc.line,
            column: loc.column,
          },
        );
      }
    }
  }

  /// Inspect a V8 function `RemoteObject`, recursively unwrapping `[[TargetFunction]]`
  /// for bound functions, reading `[[FunctionLocation]]`, and mapping through [`SourceMapCache`].
  async fn resolve_function_location(&mut self, initial_object_id: &str) -> Option<ResolvedFnLocation> {
    let mut current_id = initial_object_id.to_owned();
    let mut visited: FxHashSet<String> = FxHashSet::default();
    let mut owned_temp_ids: Vec<String> = Vec::new();
    let mut best_name: Option<String> = None;
    let mut found_loc: Option<(String, u32, u32)> = None;

    for _ in 0..MAX_BOUND_UNWRAP_DEPTH {
      if !visited.insert(current_id.clone()) {
        break;
      }
      let properties = GetProperties {
        object_id: &current_id,
        own_properties: Some(false),
        ..GetProperties::default()
      };
      let Ok(props) = self.send_bounded(&properties).await else {
        break;
      };

      let inspected = inspect_function_properties(&props);
      if best_name.is_none() {
        best_name = inspected.fn_name;
      }

      if let Some(target_oid) = inspected.next_target_id {
        owned_temp_ids.push(target_oid.clone());
        current_id = target_oid;
        continue;
      }

      found_loc = inspected.location;
      break;
    }

    for temp_id in owned_temp_ids {
      self.release_object(&temp_id).await;
    }

    let (script_id, line0, col0) = found_loc?;
    self
      .map_script_location_0based(&script_id, line0, col0, best_name)
      .await
  }
}

fn apply_harvested_function_entry(meta_raw: &str, loc: ResolvedFnLocation, provenance: &mut SourceProvenance) {
  let mut parts = meta_raw.split('\t');
  let kind = parts.next().unwrap_or_default();
  let source = parts.next().unwrap_or_default();
  let event = parts.next().unwrap_or_default();
  let fn_name_hint = parts.next().unwrap_or_default();

  if kind == "component" {
    if let Some(ref mut known) = provenance.component
      && known.line.is_none()
      && known.workspace_file.is_some()
      && known.workspace_file == loc.workspace_file
    {
      known.line = loc.line;
      known.column = loc.column;
    }
    let needs_fill = provenance
      .component
      .as_ref()
      .is_none_or(|c| c.workspace_file.is_none() && c.untrusted_source_url.is_none());
    if needs_fill {
      let comp_name = provenance
        .component
        .as_ref()
        .map(|c| c.component.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| (!fn_name_hint.is_empty()).then(|| fn_name_hint.to_owned()))
        .or_else(|| loc.function_name.clone())
        .unwrap_or_else(|| "Anonymous".to_owned());
      let env = provenance.component.as_ref().and_then(|c| c.env.clone());
      provenance.component = Some(OwnerFrame {
        component: page_name(&comp_name),
        env,
        workspace_file: loc.workspace_file,
        untrusted_source_url: loc.untrusted_source_url,
        line: loc.line,
        column: loc.column,
      });
    }
  } else if kind == "handler" {
    let handler = HandlerProvenance {
      event: event.to_owned(),
      source: source.to_owned(),
      function_name: loc
        .function_name
        .or_else(|| (!fn_name_hint.is_empty()).then(|| fn_name_hint.to_owned()))
        .map(|name| page_name(&name)),
      workspace_file: loc.workspace_file,
      untrusted_source_url: loc.untrusted_source_url,
      line: loc.line,
      column: loc.column,
    };
    push_unique_handler(&mut provenance.handlers, handler);
  }
}

struct InspectedFnProps {
  fn_name: Option<String>,
  next_target_id: Option<String>,
  location: Option<(String, u32, u32)>,
}

/// Where V8 says a function is, counted from zero.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FunctionLocation {
  script_id: String,
  line_number: u32,
  column_number: u32,
}

fn inspect_function_properties(props: &GetPropertiesResponse) -> InspectedFnProps {
  let mut names = harvested(props).filter(|(name, _)| *name == "name");
  let fn_name = names.find_map(|(_, value)| {
    let raw = text_of(value)?.trim();
    let name = raw.strip_prefix("bound ").unwrap_or(raw);
    (!name.is_empty()).then(|| name.to_owned())
  });

  let mut next_target_id = None;
  let mut location = None;
  for internal in props.internal_properties.iter().flatten() {
    let Some(value) = &internal.value else { continue };
    match internal.name.as_str() {
      "[[TargetFunction]]" => next_target_id.clone_from(&value.object_id),
      "[[FunctionLocation]]" => {
        location = value
          .value
          .as_ref()
          .and_then(|told| FunctionLocation::deserialize(told).ok());
      },
      _ => {},
    }
  }

  InspectedFnProps {
    fn_name,
    next_target_id,
    location: location.map(|at| (at.script_id, at.line_number, at.column_number)),
  }
}

pub(super) struct ResolvedFnLocation {
  pub(super) function_name: Option<String>,
  pub(super) workspace_file: Option<String>,
  pub(super) untrusted_source_url: Option<String>,
  pub(super) line: Option<u32>,
  pub(super) column: Option<u32>,
}

fn push_unique_handler(handlers: &mut Vec<HandlerProvenance>, candidate: HandlerProvenance) {
  let exists = handlers.iter().any(|h| {
    h.event == candidate.event
      && h.source == candidate.source
      && h.workspace_file == candidate.workspace_file
      && h.untrusted_source_url == candidate.untrusted_source_url
      && h.line == candidate.line
      && h.column == candidate.column
  });
  if !exists {
    handlers.push(candidate);
  }
}
