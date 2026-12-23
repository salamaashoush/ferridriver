//! The accessibility tree as `window.__fd.accessibilityTree(depth)` tells
//! it, for the protocols that have none of their own.

use serde::Deserialize;
use serde_json::Value;

use super::{AxNodeData, AxProperty};

/// A node of the tree. What does not hold of it is empty or `false`.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct AxTold {
  node_id: String,
  parent_id: Option<String>,
  backend_id: Option<i64>,
  ignored: bool,
  role: Option<String>,
  name: Option<String>,
  description: Option<String>,
  checked: Option<Value>,
  disabled: Option<Value>,
  readonly: Option<Value>,
  level: Option<Value>,
  expanded: Option<Value>,
  required: Option<Value>,
  url: Option<Value>,
}

impl From<AxTold> for AxNodeData {
  fn from(told: AxTold) -> Self {
    let holds = |value: &Value| !(value.is_null() || value == "" || value == false || value == 0);
    let properties = [
      ("checked", told.checked),
      ("disabled", told.disabled),
      ("readonly", told.readonly),
      ("level", told.level),
      ("expanded", told.expanded),
      ("required", told.required),
      ("url", told.url),
    ];
    Self {
      node_id: told.node_id,
      parent_id: told.parent_id,
      backend_dom_node_id: told.backend_id,
      ignored: told.ignored,
      role: told.role,
      name: told.name,
      description: told.description,
      properties: properties
        .into_iter()
        .filter_map(|(name, value)| {
          Some(AxProperty {
            name: name.to_owned(),
            value: Some(value.filter(holds)?),
          })
        })
        .collect(),
    }
  }
}

/// The nodes of a tree that crossed as JSON text.
pub(crate) fn nodes_of(tree: &str) -> serde_json::Result<Vec<AxNodeData>> {
  let told: Vec<AxTold> = serde_json::from_str(tree)?;
  Ok(told.into_iter().map(AxNodeData::from).collect())
}

#[cfg(test)]
mod tests {
  use super::nodes_of;

  #[test]
  fn a_node_has_the_properties_that_hold_of_it() {
    let nodes = nodes_of(
      r#"[{"nodeId":"1","role":"heading","name":"Hi","level":2,"checked":"","disabled":false,"url":"","backendId":7}]"#,
    )
    .unwrap();
    assert_eq!(nodes[0].node_id, "1");
    assert_eq!(nodes[0].backend_dom_node_id, Some(7));
    let names: Vec<&str> = nodes[0]
      .properties
      .iter()
      .map(|property| property.name.as_str())
      .collect();
    assert_eq!(names, ["level"]);
  }
}
