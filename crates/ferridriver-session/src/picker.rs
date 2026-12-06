//! Native `<select>` picker verbs (`picker.hit_test`, `picker.select`) and
//! browser chrome navigation/tab verbs (`chrome`).

use std::sync::Arc;

use ferridriver::{Browser, Page};

use crate::browser_dispatch::page_with_target_id;
use crate::drive::{Outcome, Selections, entries, key, open_pages, page, parse};
use crate::protocol::{
  ChromeAction, ChromeResult, NativePicker, PickerHitTestRequest, PickerSelectRequest, PickerSelectResult,
};

async fn resolve_target_page(browser: &Browser, context: &str, target: Option<&str>) -> Outcome<Arc<Page>> {
  match target {
    Some(id) => page_with_target_id(browser, context, id)
      .await
      .map_err(|e| e.to_string()),
    None => page(browser, context).await,
  }
}

/// Inspect a native single-select `<select>` element at viewport coordinates
/// `(x, y)` (traversing up to 8 nested iframes).
pub(crate) async fn hit_test(
  browser: &Browser,
  context: &str,
  args: serde_json::Value,
) -> Outcome<Option<NativePicker>> {
  let req: PickerHitTestRequest = parse("picker.hit_test", args)?;
  let target = resolve_target_page(browser, context, req.page.as_deref()).await?;
  ferridriver::picker::hit_test(&target, req.x, req.y)
    .await
    .map_err(|e| e.to_string())
}

/// Select the option at `index` on the native `<select>` element at viewport
/// coordinates `(x, y)` and dispatch DOM `input` and `change` events.
pub(crate) async fn select(browser: &Browser, context: &str, args: serde_json::Value) -> Outcome<PickerSelectResult> {
  let req: PickerSelectRequest = parse("picker.select", args)?;
  let target = resolve_target_page(browser, context, req.page.as_deref()).await?;
  let selected = ferridriver::picker::select_option(&target, req.x, req.y, req.index)
    .await
    .map_err(|e| e.to_string())?;
  Ok(PickerSelectResult { selected })
}

/// Validate a `close_tab` request against the safe last-tab close guard.
///
/// Closing the sole remaining page would tear down the context and end the
/// live session, so `close_tab` refuses when `open_count <= 1`.
pub(crate) fn check_close_tab_guard(open_count: usize, target_index: Option<usize>) -> Outcome<usize> {
  if open_count <= 1 {
    return Err("cannot close the last open tab in the context".to_owned());
  }
  target_index.ok_or_else(|| "no matching tab to close".to_owned())
}

/// Execute a browser chrome navigation or tab management action (`navigate`,
/// `back`, `forward`, `reload`, `new_tab`, `close_tab`).
pub(crate) async fn chrome(
  browser: &Browser,
  context: &str,
  args: serde_json::Value,
  selections: &Selections,
) -> Outcome<ChromeResult> {
  let action: ChromeAction = parse("chrome", args)?;
  let composite_key = key(browser, context)?;

  let affected_page: Option<Arc<Page>> = match action {
    ChromeAction::Navigate { url, page: target } => {
      if url.trim().is_empty() {
        return Err("chrome navigate requires a non-empty url".to_owned());
      }
      let p = resolve_target_page(browser, context, target.as_deref()).await?;
      p.goto(&url).await.map_err(|e| format!("navigating to '{url}': {e}"))?;
      Some(p)
    },
    ChromeAction::Back { page: target } => {
      let p = resolve_target_page(browser, context, target.as_deref()).await?;
      p.go_back().await.map_err(|e| format!("navigating back: {e}"))?;
      Some(p)
    },
    ChromeAction::Forward { page: target } => {
      let p = resolve_target_page(browser, context, target.as_deref()).await?;
      p.go_forward().await.map_err(|e| format!("navigating forward: {e}"))?;
      Some(p)
    },
    ChromeAction::Reload { page: target } => {
      let p = resolve_target_page(browser, context, target.as_deref()).await?;
      p.reload().await.map_err(|e| format!("reloading page: {e}"))?;
      Some(p)
    },
    ChromeAction::NewTab { url } => {
      let ctx_ref = ferridriver::context::ContextRef::new_async(Arc::clone(browser.state()), composite_key.clone())
        .await
        .with_browser(browser.clone());
      let new_page = Box::pin(ctx_ref.new_page())
        .await
        .map_err(|e| format!("opening new tab: {e}"))?;
      browser
        .state()
        .write()
        .await
        .select_open_page(&composite_key, new_page.inner())
        .map_err(|e| e.to_string())?;
      selections.moved(&composite_key);
      let _ = new_page.inner().bring_to_front().await;
      if let Some(url) = url.as_deref().filter(|u| !u.trim().is_empty()) {
        new_page
          .goto(url)
          .await
          .map_err(|e| format!("navigating new tab to '{url}': {e}"))?;
      }
      Some(new_page)
    },
    ChromeAction::CloseTab { page: target } => {
      let (pages, selected) = open_pages(browser, &composite_key).await?;
      let target_index = match target.as_deref() {
        Some(target_id) => pages.iter().position(|p| &**p.main_frame().id() == target_id),
        None => selected.or_else(|| (!pages.is_empty()).then_some(0)),
      };
      let idx = check_close_tab_guard(pages.len(), target_index)?;
      let to_close = Arc::clone(&pages[idx]);
      to_close.close().await.map_err(|e| format!("closing tab: {e}"))?;
      selections.moved(&composite_key);
      None
    },
  };

  let (pages, selected) = open_pages(browser, &composite_key).await?;
  let listed = entries(&pages, selected).await;
  let active = affected_page.or_else(|| selected.and_then(|i| pages.get(i).cloned()));
  let (page_id, url) = match active {
    Some(p) => (Some(p.main_frame().id().to_string()), Some(p.url())),
    None => (None, None),
  };

  Ok(ChromeResult {
    pages: listed,
    page: page_id,
    url,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn close_tab_guard_blocks_closing_the_last_tab() {
    assert!(check_close_tab_guard(0, None).is_err());
    let err = check_close_tab_guard(1, Some(0)).unwrap_err();
    assert!(err.contains("last open tab"), "{err}");
    assert_eq!(check_close_tab_guard(2, Some(1)).unwrap(), 1);
    assert_eq!(check_close_tab_guard(3, Some(0)).unwrap(), 0);
    assert!(check_close_tab_guard(2, None).is_err());
  }
}
