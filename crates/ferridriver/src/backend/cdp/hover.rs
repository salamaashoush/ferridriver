//! Keeps elements hovered after the pointer has left them.

use ferridriver_cdp_proto::css::{self, ForcePseudoState};
use ferridriver_cdp_proto::dom::{self, GetDocument, RequestNode};
use ferridriver_cdp_proto::runtime::{Evaluate, GetProperties, ObjectSubtype};

use super::CdpPage;
use crate::cdp_session::CdpSession;
use crate::error::Result;

/// Longest chain of hovered ancestors kept hovered.
const MAX_HOVERED: usize = 40;

/// Forced states last as long as the session that forced them.
pub(crate) struct HoverHold(CdpSession);

impl HoverHold {
  pub(crate) async fn release(self) {
    let _ = self.0.detach().await;
  }
}

impl CdpPage {
  /// Force `:hover` on what the pointer is over now.
  pub(crate) async fn hold_hover(&self) -> Result<HoverHold> {
    let (transport, target_id) = self.session_parts();
    let hold = HoverHold(CdpSession::attach_to_target(transport, target_id, None).await?);
    if let Err(error) = force_hover(&hold.0).await {
      hold.release().await;
      return Err(error);
    }
    Ok(hold)
  }
}

async fn force_hover(session: &CdpSession) -> Result<()> {
  session.execute(&dom::Enable::default()).await?;
  session.execute(&css::Enable {}).await?;
  let document = GetDocument {
    depth: Some(0),
    ..GetDocument::default()
  };
  session.execute(&document).await?;
  let hovered = Evaluate {
    expression: &format!("[...document.querySelectorAll(':hover')].slice(-{MAX_HOVERED})"),
    ..Evaluate::default()
  };
  let Some(list) = session.execute(&hovered).await?.result.object_id else {
    return Ok(());
  };
  let elements = GetProperties {
    object_id: &list,
    own_properties: Some(true),
    ..GetProperties::default()
  };
  for property in session.execute(&elements).await?.result {
    let Some(element) = property
      .value
      .filter(|value| value.subtype == Some(ObjectSubtype::Node))
    else {
      continue;
    };
    let Some(object_id) = &element.object_id else { continue };
    let node = session.execute(&RequestNode { object_id }).await?;
    let hover = ForcePseudoState {
      node_id: node.node_id,
      forced_pseudo_classes: &["hover".to_string()],
    };
    session.execute(&hover).await?;
  }
  Ok(())
}
