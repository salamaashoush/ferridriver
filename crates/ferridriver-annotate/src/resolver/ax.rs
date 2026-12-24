//! Role and name of an element, from the accessibility tree.

use ferridriver::cdp::accessibility::{AXPropertyName, GetPartialAXTree, GetPartialAXTreeResponse};
use ferridriver::element_handle::ElementHandle;
use ferridriver::page::Page;
use ferridriver_types::protocol::name_of;
use serde::Deserialize;
use serde_json::Value;

use super::ProvenanceResolver;

/// Longest page-supplied name (component, handler) passed on to an agent.
pub(super) const MAX_PAGE_NAME_CHARS: usize = 120;

/// Accessibility metadata extracted via `Accessibility.getPartialAXTree`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AxNodeInfo {
  pub role: Option<String>,
  pub accessible_name: Option<String>,
  pub states: Vec<String>,
}
impl ProvenanceResolver {
  /// Resolve ARIA `role`, `accessible_name`, and `states` via `Accessibility.getPartialAXTree`.
  pub async fn resolve_ax_info(&self, backend_node_id: i64) -> AxNodeInfo {
    let ask = GetPartialAXTree {
      backend_node_id: Some(backend_node_id),
      fetch_relatives: Some(true),
      ..GetPartialAXTree::default()
    };
    let Ok(reply) = self.send_bounded(&ask).await else {
      return AxNodeInfo::default();
    };

    parse_partial_ax_tree(&reply, backend_node_id)
  }
}

/// Roles the role selector engine accepts (`validRoles` in `injected/roleUtils.ts`).
const ARIA_ROLES: &[&str] = &[
  "alert",
  "alertdialog",
  "application",
  "article",
  "banner",
  "blockquote",
  "button",
  "caption",
  "cell",
  "checkbox",
  "code",
  "columnheader",
  "combobox",
  "complementary",
  "contentinfo",
  "definition",
  "deletion",
  "dialog",
  "directory",
  "document",
  "emphasis",
  "feed",
  "figure",
  "form",
  "generic",
  "grid",
  "gridcell",
  "group",
  "heading",
  "img",
  "insertion",
  "link",
  "list",
  "listbox",
  "listitem",
  "log",
  "main",
  "mark",
  "marquee",
  "math",
  "meter",
  "menu",
  "menubar",
  "menuitem",
  "menuitemcheckbox",
  "menuitemradio",
  "navigation",
  "none",
  "note",
  "option",
  "paragraph",
  "presentation",
  "progressbar",
  "radio",
  "radiogroup",
  "region",
  "row",
  "rowgroup",
  "rowheader",
  "scrollbar",
  "search",
  "searchbox",
  "separator",
  "slider",
  "spinbutton",
  "status",
  "strong",
  "subscript",
  "superscript",
  "switch",
  "tab",
  "table",
  "tablist",
  "tabpanel",
  "term",
  "textbox",
  "time",
  "timer",
  "toolbar",
  "tooltip",
  "tree",
  "treegrid",
  "treeitem",
];

/// Translate a role from Chromium's accessibility tree to the ARIA role locators use. `None` for
/// Chromium's internal roles (`StaticText`, `LabelText`), which no locator can match.
pub(crate) fn aria_role(raw: &str) -> Option<&'static str> {
  let raw = match raw.trim() {
    "image" => "img",
    other => other,
  };
  ARIA_ROLES.iter().copied().find(|role| *role == raw)
}

/// A page-supplied name made safe to print on one line of an agent's brief.
pub(super) fn page_name(raw: &str) -> String {
  let flat: String = raw
    .chars()
    .map(|ch| {
      if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
        ' '
      } else {
        ch
      }
    })
    .filter(|ch| *ch != '`')
    .take(MAX_PAGE_NAME_CHARS)
    .collect();
  flat.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn parse_partial_ax_tree(reply: &GetPartialAXTreeResponse, target_backend_node_id: i64) -> AxNodeInfo {
  let target = Some(target_backend_node_id);
  let nodes = &reply.nodes;
  let Some(node) = nodes
    .iter()
    .find(|node| node.backend_dom_node_id == target)
    .or_else(|| nodes.iter().find(|node| !node.ignored))
  else {
    return AxNodeInfo::default();
  };
  let role = node.role.as_ref().and_then(|role| role.value.as_ref()?.as_str());
  let role = role
    .and_then(aria_role)
    .filter(|r| !matches!(*r, "none" | "presentation" | "generic"))
    .map(str::to_owned);
  let name = node.name.as_ref().and_then(|name| name.value.as_ref()?.as_str());
  let accessible_name = name.map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned);

  let mut states = Vec::new();
  for property in node.properties.iter().flatten() {
    if property.name == AXPropertyName::Unknown {
      continue;
    }
    let name = name_of(property.name);
    match &property.value.value {
      Some(Value::Bool(true)) => states.push(name),
      Some(Value::String(told)) if !told.is_empty() && told != "false" => {
        states.push(format!("{name}={told}"));
      },
      Some(Value::Number(told))
        if matches!(
          property.name,
          AXPropertyName::Level | AXPropertyName::Valuemin | AXPropertyName::Valuemax
        ) =>
      {
        states.push(format!("{name}={told}"));
      },
      _ => {},
    }
  }

  AxNodeInfo {
    role,
    accessible_name,
    states,
  }
}

/// Role, accessible name and states by the engine locators use.
pub(super) async fn read_ax_info(page: &Page, element: &ElementHandle, frame: Option<&str>) -> AxNodeInfo {
  #[derive(Deserialize)]
  struct Read {
    role: Option<String>,
    name: Option<String>,
    states: Vec<String>,
  }
  const READ_JS: &str = "function() {
    const states = [];
    for (const name of ['expanded', 'selected', 'pressed', 'checked', 'current', 'invalid', 'busy']) {
      const value = this.getAttribute('aria-' + name);
      if (value === 'true') states.push(name);
      else if (value && value !== 'false') states.push(name + '=' + value);
    }
    if (this.checked === true && !states.includes('checked')) states.push('checked');
    if (window.__fd.getAriaDisabled(this)) states.push('disabled');
    if (this.required === true) states.push('required');
    if (this === document.activeElement) states.push('focused');
    return { role: window.__fd.getAriaRole(this), name: window.__fd.getAccessibleName(this, false), states };
  }";
  let engine = match frame {
    // Evaluating anything that names the engine puts it in the frame.
    Some(frame) => page
      .inner()
      .evaluate_in_frame("typeof window.__fd", frame)
      .await
      .map(|_| ()),
    None => page.inner().ensure_engine_injected().await,
  };
  let read = match engine {
    Ok(()) => element.any_element().call_js_fn_value(READ_JS).await,
    Err(error) => Err(error),
  };
  let read = read
    .map_err(|error| tracing::debug!(target: "ferridriver::annotate", %error, "cannot read the element's role"))
    .ok()
    .flatten()
    .and_then(|read| serde_json::from_value::<Read>(read).ok());
  let Some(read) = read else {
    return AxNodeInfo::default();
  };
  AxNodeInfo {
    role: read
      .role
      .as_deref()
      .and_then(aria_role)
      .filter(|role| !matches!(*role, "none" | "presentation" | "generic"))
      .map(str::to_owned),
    accessible_name: read
      .name
      .map(|name| name.trim().to_owned())
      .filter(|name| !name.is_empty()),
    states: read.states,
  }
}
