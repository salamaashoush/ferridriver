//! An element of a page, and what can be done to it directly.

use serde_json::Value;

use super::documents::UTILITY;
use super::page::{CONTEXT_WAIT, JugglerPage, Remote};
use crate::backend::BackendHoverArgs;
use crate::error::{FerriError, Result};

#[derive(Clone)]
pub struct JugglerElement {
  page: JugglerPage,
  remote: Remote,
}

impl JugglerElement {
  #[must_use]
  pub fn new(page: JugglerPage, remote: Remote) -> Self {
    Self { page, remote }
  }

  #[must_use]
  pub fn remote(&self) -> &Remote {
    &self.remote
  }

  async fn center(&self) -> Result<(f64, f64)> {
    let center = self
      .page
      .call_on(
        &self.remote,
        "function() { this.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' }); \
         const r = this.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; }",
      )
      .await?;
    match (center[0].as_f64(), center[1].as_f64()) {
      (Some(x), Some(y)) => Ok((x, y)),
      _ => Err(FerriError::backend("the element has no place on the page")),
    }
  }

  /// # Errors
  /// When the element is gone.
  pub async fn click(&self) -> Result<()> {
    self.call_js_fn("function() { this.click(); }").await
  }

  /// # Errors
  /// When the element is gone.
  pub async fn dblclick(&self) -> Result<()> {
    let double = "function() { this.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true })); }";
    self.call_js_fn(double).await
  }

  /// # Errors
  /// When the element is gone.
  pub async fn hover(&self) -> Result<()> {
    let (x, y) = self.center().await?;
    self.page.hover_at_with(x, y, &BackendHoverArgs { steps: 1 }).await
  }

  /// # Errors
  /// When the element is gone.
  pub async fn type_str(&self, text: &str) -> Result<()> {
    self.call_js_fn("function() { this.focus(); }").await?;
    self.page.insert_text(text).await
  }

  /// # Errors
  /// When the element is gone or the function throws.
  pub async fn call_js_fn(&self, function: &str) -> Result<()> {
    self.page.call_on(&self.remote, function).await.map(|_| ())
  }

  /// # Errors
  /// When the element is gone or the function throws.
  pub async fn call_js_fn_value(&self, function: &str) -> Result<Option<Value>> {
    self.page.call_on(&self.remote, function).await.map(Some)
  }

  /// [`Self::call_js_fn_value`] where nothing the page put on the element
  /// is seen.
  ///
  /// # Errors
  /// When the element is gone or the function throws.
  pub async fn call_js_fn_value_in_utility(&self, function: &str) -> Result<Option<Value>> {
    let frame = self.page.frame_of(&self.remote)?;
    let utility = self.page.documents.context(Some(&frame), UTILITY, CONTEXT_WAIT).await?;
    let there = self.page.adopt(&self.remote, &utility).await?;
    let result = self.page.call_on(&there, function).await;
    self.page.release(&there).await?;
    result.map(Some)
  }

  /// # Errors
  /// When the element is gone.
  pub async fn scroll_into_view(&self) -> Result<()> {
    self.call_js_fn(crate::backend::SCROLL_INTO_VIEW_IF_NEEDED).await
  }
}
