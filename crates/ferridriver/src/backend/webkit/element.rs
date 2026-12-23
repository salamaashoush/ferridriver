//! Playwright `WebKit` element handle — DOM-node operations addressed
//! by a `Runtime.RemoteObject.objectId` on the page's target session.

use ferridriver_webkit_proto::dom::{DescribeNode, ResolveNode, SetInputFiles};
use ferridriver_webkit_proto::runtime::{CallFunctionOn, RemoteObject};
use serde_json::Value;

use super::connection::Session;
use super::remote;
use crate::error::{FerriError, Result};

/// Element handle for the PW `WebKit` backend.
#[derive(Clone)]
pub struct WebKitElement {
  target: Session,
  object_id: String,
}

impl WebKitElement {
  #[must_use]
  pub fn new(target: Session, object_id: String) -> Self {
    Self { target, object_id }
  }

  /// The backing `Runtime.RemoteObject.objectId`. Used by
  /// `element_handle_remote` when minting a `HandleRemote::WebKit`.
  #[must_use]
  pub fn object_id(&self) -> &str {
    &self.object_id
  }

  /// `Runtime.callFunctionOn` with this element bound as `this` and
  /// passed as the first argument. `return_by_value` controls whether
  /// the reply inlines the value.
  async fn call_fn(&self, function_declaration: &str, return_by_value: bool) -> Result<RemoteObject> {
    let arguments = [remote::by_id(&self.object_id)];
    let answer = self
      .target
      .send(&CallFunctionOn {
        object_id: &self.object_id,
        function_declaration,
        arguments: Some(&arguments),
        return_by_value: Some(return_by_value),
        await_promise: Some(true),
        emulate_user_gesture: Some(true),
        ..Default::default()
      })
      .await?;
    remote::outcome(answer.result, answer.was_thrown)
  }

  /// Run `function_declaration` and return the inlined JSON value.
  async fn call_fn_value(&self, function_declaration: &str) -> Result<Option<Value>> {
    Ok(self.call_fn(function_declaration, true).await?.value)
  }

  /// Element center in viewport coordinates after scrolling into view.
  async fn center(&self) -> Result<(f64, f64)> {
    let v = self
      .call_fn_value(
        "function(){this.scrollIntoViewIfNeeded();\
         const r=this.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};}",
      )
      .await?
      .ok_or_else(|| FerriError::backend("webkit: element bounding box null"))?;
    Ok((
      v.get("x").and_then(Value::as_f64).unwrap_or(0.0),
      v.get("y").and_then(Value::as_f64).unwrap_or(0.0),
    ))
  }

  /// # Errors
  ///
  /// Returns an error when the `Runtime.callFunctionOn` call fails, or `FerriError::Evaluation`
  /// when the element's `click()` throws.
  pub async fn click(&self) -> Result<()> {
    self.call_fn("function(){this.click();}", true).await?;
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error when the `Runtime.callFunctionOn` call fails, or `FerriError::Evaluation`
  /// when dispatching the `dblclick` event throws.
  pub async fn dblclick(&self) -> Result<()> {
    self
      .call_fn(
        "function(){this.dispatchEvent(new MouseEvent('dblclick',{bubbles:true,cancelable:true}));}",
        true,
      )
      .await?;
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error when a `Runtime.callFunctionOn` call that scrolls the element into view and
  /// reads its center, or that dispatches the mouse events, fails, or `FerriError::Evaluation` when
  /// either function throws.
  pub async fn hover(&self) -> Result<()> {
    let (x, y) = self.center().await?;
    self
      .call_fn(
        &format!(
          "function(){{for(const t of ['mouseover','mouseenter','mousemove'])\
           this.dispatchEvent(new MouseEvent(t,{{bubbles:true,clientX:{x},clientY:{y}}}));}}"
        ),
        true,
      )
      .await?;
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error when focusing the element with `Runtime.callFunctionOn` fails or throws, or
  /// when the `Page.insertText` command fails.
  pub async fn type_str(&self, text: &str) -> Result<()> {
    // Focus, then insert through the real input path (`Page.insertText`
    // — the same command the page-level keyboard uses). Unlike a JS
    // `value +=` dispatch, this replaces an active selection and fires
    // trusted input events, so framework-controlled inputs behave
    // exactly as with a physical keyboard.
    self.call_fn("function(){this.focus();}", true).await?;
    self
      .target
      .send(&ferridriver_webkit_proto::page::InsertText { text })
      .await?;
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error when the `Runtime.callFunctionOn` call fails, or `FerriError::Evaluation`
  /// when `function` throws.
  pub async fn call_js_fn(&self, function: &str) -> Result<()> {
    self.call_fn(function, true).await?;
    Ok(())
  }

  /// # Errors
  ///
  /// Returns an error when the `Runtime.callFunctionOn` call fails, or `FerriError::Evaluation`
  /// when `function` throws.
  pub async fn call_js_fn_value(&self, function: &str) -> Result<Option<Value>> {
    self.call_fn_value(function).await
  }

  /// [`Self::call_js_fn_value`] on this element's node seen from the
  /// utility world execution context `utility`, where nothing the page put
  /// on the element (a framework's own `value` property) is seen.
  pub(crate) async fn call_js_fn_value_in(
    &self,
    utility: &tokio::sync::RwLock<rustc_hash::FxHashMap<String, i64>>,
    function: &str,
  ) -> Result<Option<Value>> {
    let node = self
      .target
      .send(&DescribeNode {
        object_id: &self.object_id,
      })
      .await?;
    let frame_id = node
      .owner_frame_id
      .ok_or_else(|| FerriError::protocol("DOM.describeNode", "the element has no frame"))?;
    let context = utility
      .read()
      .await
      .get(&frame_id)
      .copied()
      .ok_or_else(|| FerriError::protocol("DOM.resolveNode", "the frame has no utility world yet"))?;
    let adopted = self
      .target
      .send(&ResolveNode {
        object_id: Some(&self.object_id),
        execution_context_id: Some(context),
        ..Default::default()
      })
      .await?;
    let adopted = adopted
      .object
      .object_id
      .ok_or_else(|| FerriError::protocol("DOM.resolveNode", "the element is not in the utility world"))?;
    let adopted = Self::new(self.target.clone(), adopted);
    let result = Box::pin(adopted.call_fn_value(function)).await;
    let _ = adopted.release().await;
    result
  }

  /// # Errors
  ///
  /// Returns an error when the `Runtime.callFunctionOn` call fails, or `FerriError::Evaluation`
  /// when `scrollIntoViewIfNeeded` throws.
  pub async fn scroll_into_view(&self) -> Result<()> {
    self.call_fn("function(){this.scrollIntoViewIfNeeded();}", true).await?;
    Ok(())
  }

  /// Set the file list on this `<input type=file>` element via the
  /// `WebKit` Inspector protocol's `DOM.setInputFiles` (the method
  /// Playwright's `wkPage.ts::setInputFilePaths` uses), addressed by
  /// this handle's `objectId`.
  ///
  /// # Errors
  ///
  /// Returns an error when the `DOM.setInputFiles` command fails.
  pub async fn set_input_files(&self, paths: &[String]) -> Result<()> {
    self
      .target
      .send(&SetInputFiles {
        object_id: &self.object_id,
        paths,
      })
      .await?;
    Ok(())
  }

  /// Release the backing remote object (`Runtime.releaseObject`).
  ///
  /// # Errors
  ///
  /// Never fails; a failed `Runtime.releaseObject` is ignored and the `Result` matches the other
  /// backends' signature.
  pub async fn release(&self) -> Result<()> {
    let _ = self
      .target
      .send(&ferridriver_webkit_proto::runtime::ReleaseObject {
        object_id: &self.object_id,
      })
      .await;
    Ok(())
  }
}
