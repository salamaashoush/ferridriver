//! Holds a page still while a person annotates it: timers, animation frames, animations,
//! media, and whatever is open only because the pointer is over it.

use std::sync::Arc;

use serde_json::json;

use ferridriver::backend::AnyPage;
use ferridriver::cdp_session::CdpSession;
use ferridriver::error::{FerriError, Result};
use ferridriver::page::Page;

use super::bridge::generate_nonce;

const FREEZE_JS: &str = include_str!("freeze.js");

/// Longest chain of hovered ancestors kept hovered.
const MAX_HOVERED: usize = 40;

/// Freezes one page. Installed as soon as somebody can annotate it, because timers the page
/// set before that cannot be held.
#[derive(Default)]
pub(crate) struct Freezer {
  installed: Option<Installed>,
  hover: Option<CdpSession>,
  frozen: bool,
}

struct Installed {
  /// Name of the switch on `window`. Random, so that a page neither meets it by accident
  /// nor finds it easily.
  key: String,
  init_script: String,
}

impl Freezer {
  pub(crate) const fn is_frozen(&self) -> bool {
    self.frozen
  }

  pub(crate) async fn install(&mut self, page: &Arc<Page>) -> Result<()> {
    if self.installed.is_some() {
      return Ok(());
    }
    let key = format!("__{}", generate_nonce()?);
    let source = format!("({})({});", FREEZE_JS.trim(), json!(key));
    let init_script = page.inner().add_init_script(&source).await?;
    page.evaluate_in_all_frames(&source).await;
    self.installed = Some(Installed { key, init_script });
    Ok(())
  }

  /// Freeze or thaw every frame. `guard_pointer` also keeps pointer and focus events from
  /// the page, for surfaces without an in-page HUD that would do so.
  pub(crate) async fn set(&mut self, page: &Arc<Page>, frozen: bool, guard_pointer: bool) -> Result<()> {
    self.install(page).await?;
    if frozen && self.hover.is_none() {
      match hold_hover(page).await {
        Ok(session) => self.hover = Some(session),
        Err(err) => tracing::debug!(%err, "cannot keep hovered elements hovered"),
      }
    }
    self.switch(page, frozen, guard_pointer).await;
    if !frozen {
      self.release_hover().await;
    }
    self.frozen = frozen;
    Ok(())
  }

  /// A document that loaded meanwhile starts out running: hold it too.
  pub(crate) async fn refresh(&self, page: &Arc<Page>, guard_pointer: bool) {
    if self.frozen {
      self.switch(page, true, guard_pointer).await;
    }
  }

  pub(crate) async fn uninstall(&mut self, page: &Page) {
    self.release_hover().await;
    let Some(installed) = self.installed.take() else { return };
    page
      .evaluate_in_all_frames(&switch_expr(&installed.key, false, false))
      .await;
    self.frozen = false;
    if let Err(err) = page.inner().remove_init_script(&installed.init_script).await {
      tracing::debug!(%err, "cannot remove the freeze script");
    }
  }

  async fn switch(&self, page: &Page, frozen: bool, guard_pointer: bool) {
    if let Some(ref installed) = self.installed {
      page
        .evaluate_in_all_frames(&switch_expr(&installed.key, frozen, guard_pointer))
        .await;
    }
  }

  async fn release_hover(&mut self) {
    // Forced states last as long as the session that forced them.
    if let Some(session) = self.hover.take() {
      let _ = session.detach().await;
    }
  }
}

fn switch_expr(key: &str, frozen: bool, guard_pointer: bool) -> String {
  let key = json!(key);
  format!("typeof window[{key}] === 'function' ? void window[{key}]({frozen}, {guard_pointer}) : undefined")
}

/// Force `:hover` on what the pointer is over now, so menus shown by CSS stay when it leaves.
async fn hold_hover(page: &Arc<Page>) -> Result<CdpSession> {
  let AnyPage::Cdp(cdp) = page.inner() else {
    return Err(FerriError::unsupported("only Chromium can keep an element hovered"));
  };
  let (transport, target_id) = cdp.session_parts();
  let session = CdpSession::attach_to_target(transport, target_id, None).await?;
  session.send("DOM.enable", json!({})).await?;
  session.send("CSS.enable", json!({})).await?;
  session.send("DOM.getDocument", json!({ "depth": 0 })).await?;
  let hovered = session
    .send(
      "Runtime.evaluate",
      json!({ "expression": format!("[...document.querySelectorAll(':hover')].slice(-{MAX_HOVERED})") }),
    )
    .await?;
  let Some(list) = hovered.pointer("/result/objectId").cloned() else {
    return Ok(session);
  };
  let elements = session
    .send(
      "Runtime.getProperties",
      json!({ "objectId": list, "ownProperties": true }),
    )
    .await?;
  for property in elements["result"].as_array().into_iter().flatten() {
    let Some(object_id) = property.pointer("/value/objectId") else {
      continue;
    };
    if property["value"]["subtype"] != "node" {
      continue;
    }
    let node = session
      .send("DOM.requestNode", json!({ "objectId": object_id }))
      .await?;
    session
      .send(
        "CSS.forcePseudoState",
        json!({ "nodeId": node["nodeId"], "forcedPseudoClasses": ["hover"] }),
      )
      .await?;
  }
  Ok(session)
}
