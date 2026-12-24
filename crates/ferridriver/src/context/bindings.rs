//! Context-level exposed bindings and functions (applied across all pages).

use std::sync::Arc;

use crate::error::Result;

use super::{BrowserContext, bind_source};

impl BrowserContext {
  // ── Exposed bindings / functions (apply to all pages) ───────────────────

  /// Playwright: `browserContext.exposeBinding(name, callback)`.
  /// [`Self::expose_function`] with a callback that is also told where the
  /// call came from.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// context
  ///   .expose_binding("save", |source, (name,): (String,)| async move {
  ///     let from = source.live_frame().map(|frame| frame.url());
  ///     Ok::<_, std::convert::Infallible>(format!("{name} from {from:?}"))
  ///   })
  ///   .await?;
  /// // in the page: await window.save("Ada")
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// As [`Self::add_binding`].
  pub async fn expose_binding<A, R, E, Fut>(
    &self,
    name: impl AsRef<str>,
    binding: impl Fn(crate::events::BindingSource, A) -> Fut + Send + Sync + 'static,
  ) -> Result<crate::disposable::Disposable>
  where
    A: serde::de::DeserializeOwned,
    R: serde::Serialize,
    E: std::fmt::Display,
    Fut: std::future::Future<Output = std::result::Result<R, E>> + Send + 'static,
  {
    let name = name.as_ref();
    let binding = crate::events::exposed_binding(binding);
    self.add_binding(name, binding).await
  }

  /// [`Self::expose_binding`] for a callback already shared that takes its
  /// arguments as JSON, as a binding layer holds one.
  ///
  /// Registers `window[name]` on every page in this context (current +
  /// future). The page-side call routes back into `callback`, which
  /// receives a [`crate::events::BindingSource`] as its first argument
  /// followed by the page-side call args. The callback's return value
  /// (after awaiting any returned promise in the binding layers) is
  /// delivered to the page-side caller.
  ///
  /// Returns a [`crate::disposable::Disposable`] whose `dispose()` removes the binding
  /// from the registry and from every page in the context.
  ///
  /// # Errors
  ///
  /// Returns an error if the context does not exist or injection fails
  /// on any page.
  pub async fn add_binding(
    &self,
    name: &str,
    callback: crate::events::ExposedBinding,
  ) -> Result<crate::disposable::Disposable> {
    self.ensure_open()?;
    {
      let bindings = self.state.read().await.context_bindings_handle();
      let mut guard = bindings.write().await;
      guard
        .entry(self.key.to_composite())
        .or_default()
        .insert(name.to_string(), Arc::clone(&callback));
    }
    // Apply to every page already open in this context.
    let pages = {
      let state = self.state.read().await;
      state.context(&self.name).map_or_default(|c| c.pages.clone())
    };
    let composite = self.key.to_composite();
    for page in &pages {
      let binding_for_page = bind_source(Arc::clone(&callback), composite.clone());
      page.expose_context_binding(name, binding_for_page).await?;
    }
    Ok(crate::disposable::Disposable::new({
      let this = self.clone();
      let name = name.to_string();
      move || async move {
        let _ = this.remove_exposed_binding(&name).await;
        Ok(())
      }
    }))
  }

  /// Playwright: `browserContext.exposeFunction(name, callback)`. The page calls
  /// `window[name]` with the arguments `function` takes, as a tuple, and
  /// gets a promise of what it answers.
  ///
  /// ```no_run
  /// # use ferridriver::prelude::*;
  /// # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
  /// context
  ///   .expose_function("add", |(a, b): (f64, f64)| async move { Ok::<_, std::convert::Infallible>(a + b) })
  ///   .await?;
  /// // in the page: await window.add(20, 22)
  /// # Ok(())
  /// # }
  /// ```
  ///
  /// # Errors
  ///
  /// Returns an error if the function cannot be exposed to the page.
  pub async fn expose_function<A, R, E, Fut>(
    &self,
    name: impl AsRef<str>,
    function: impl Fn(A) -> Fut + Send + Sync + 'static,
  ) -> Result<crate::disposable::Disposable>
  where
    A: serde::de::DeserializeOwned,
    R: serde::Serialize,
    E: std::fmt::Display,
    Fut: std::future::Future<Output = std::result::Result<R, E>> + Send + 'static,
  {
    let name = name.as_ref();
    self.expose_callback(name, crate::events::exposed(function)).await
  }

  /// Playwright: `browserContext.exposeFunction(name, callback)` from
  /// `/tmp/playwright/packages/playwright-core/src/client/browserContext.ts:370`.
  ///
  /// `exposeFunction` is `exposeBinding` minus the source argument:
  /// the supplied source-less [`crate::events::ExposedFn`] is wrapped
  /// into an [`crate::events::ExposedBinding`] that discards the
  /// [`crate::events::BindingSource`].
  ///
  /// # Errors
  ///
  /// Returns an error if the context does not exist or injection fails
  /// on any page.
  pub async fn expose_callback(
    &self,
    name: &str,
    callback: crate::events::ExposedFn,
  ) -> Result<crate::disposable::Disposable> {
    let binding: crate::events::ExposedBinding = Arc::new(move |_source, args| callback(args));
    self.add_binding(name, binding).await
  }

  /// Remove a previously exposed binding/function from the registry and
  /// from every page in this context. Mirrors Playwright's
  /// `BrowserContext.removeExposedBinding` (driven by `Disposable`).
  ///
  /// # Errors
  ///
  /// Returns an error if removal fails on any open page.
  pub async fn remove_exposed_binding(&self, name: &str) -> Result<()> {
    {
      let bindings = self.state.read().await.context_bindings_handle();
      let mut guard = bindings.write().await;
      if let Some(map) = guard.get_mut(&self.key.to_composite()) {
        map.remove(name);
      }
    }
    let pages = {
      let state = self.state.read().await;
      state.context(&self.name).map_or_default(|c| c.pages.clone())
    };
    for page in &pages {
      page.remove_exposed_function(name).await?;
    }
    Ok(())
  }
}
