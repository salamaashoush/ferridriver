//! Scripts that run ahead of a page's own, functions exposed to it, the
//! files it is given, and its end.

use super::context::ScriptKey;
use super::page::{JugglerPage, Remote};
use super::protocol::page::{
  AddBinding, BindingCalledEvent, Close, InitScript, SetFileInputFiles, SetInitScripts, SetInterceptFileChooserDialog,
};
use crate::backend::PageBinding;
use crate::backend::common::BINDING_CONTROLLER_JS;
use crate::error::Result;
use crate::events::BindingSource;

/// The scripts of a page, by the id each was added under.
#[derive(Default)]
pub struct InitScripts {
  next: u64,
  scripts: Vec<(String, InitScript)>,
}

const BINDING: &str = "__fd_binding__";

/// How the id of a script starts that belongs to the whole context.
const CONTEXT_SCRIPT: &str = "context-";

/// Puts the exposed function `name` on the page.
fn register(name: &str) -> String {
  format!("globalThis.__fd_bc.add('{}')", crate::backend::js_escape(name))
}

impl JugglerPage {
  /// The browser takes the whole list each time. The list is held until
  /// the answer, so that two cannot arrive the other way round.
  async fn send_init_scripts(&self, scripts: &InitScripts) -> Result<()> {
    let scripts: Vec<InitScript> = scripts.scripts.iter().map(|(_, script)| script.clone()).collect();
    self.send(&SetInitScripts { scripts: &scripts }).await?;
    Ok(())
  }

  /// Run `source` ahead of every document's own scripts, in the page's own
  /// world or in one named `world`, which it brings into being.
  pub(super) async fn add_script_to(&self, world: Option<&str>, source: &str) -> Result<String> {
    let mut scripts = self.init_scripts.lock().await;
    scripts.next += 1;
    let id = scripts.next.to_string();
    let script = InitScript {
      script: source.to_string(),
      world_name: world.map(str::to_string),
    };
    scripts.scripts.push((id.clone(), script));
    self.send_init_scripts(&scripts).await?;
    Ok(id)
  }

  /// # Errors
  /// When the page goes away.
  pub async fn add_init_script(&self, source: &str) -> Result<String> {
    self.add_script_to(None, source).await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn add_context_init_script(&self, key: u64, source: &str) -> Result<String> {
    self.context.add_script(ScriptKey::Registered(key), source).await?;
    Ok(format!("{CONTEXT_SCRIPT}{key}"))
  }

  /// # Errors
  /// When the page goes away.
  pub async fn remove_init_script(&self, id: &str) -> Result<()> {
    if let Some(key) = id.strip_prefix(CONTEXT_SCRIPT).and_then(|key| key.parse().ok()) {
      return self.context.remove_script(&ScriptKey::Registered(key)).await;
    }
    let mut scripts = self.init_scripts.lock().await;
    scripts.scripts.retain(|(known, _)| known != id);
    self.send_init_scripts(&scripts).await
  }

  /// The browser puts the binding, and the script that goes with it, into
  /// every document there is and every one to come.
  async fn install_bindings(&self) -> Result<()> {
    let mut installed = self.bindings_installed.lock().await;
    if !*installed && !self.context.has_binding().await {
      self
        .send(&AddBinding {
          world_name: None,
          name: BINDING,
          script: BINDING_CONTROLLER_JS,
        })
        .await?;
      *installed = true;
    }
    Ok(())
  }

  /// Run `script` in the page's own world of every frame there is.
  async fn run_in_frames(&self, script: &str) {
    let contexts = self.documents.main_worlds();
    let runs = contexts.iter().map(|context| self.evaluate_in(context, script, true));
    for ran in futures::future::join_all(runs).await {
      if let Err(error) = ran {
        tracing::debug!(%error, "a frame went away before a script ran in it");
      }
    }
  }

  /// # Errors
  /// When the page goes away.
  pub async fn expose_binding(&self, name: &str, binding: PageBinding) -> Result<()> {
    self.expose_callback(name, binding).await?;
    let register = register(name);
    let script = self.add_init_script(&register).await?;
    if let Some(earlier) = self.exposed_by_script(name, script) {
      self.remove_init_script(&earlier).await?;
    }
    self.run_in_frames(&register).await;
    Ok(())
  }

  /// A binding the page reaches only through the controller, never as a
  /// global.
  ///
  /// # Errors
  /// When the page goes away.
  pub async fn expose_callback(&self, name: &str, binding: PageBinding) -> Result<()> {
    self.install_bindings().await?;
    self.inherit_binding(name, binding).await;
    Ok(())
  }

  /// [`Self::expose_binding`] for a function the whole context has.
  ///
  /// # Errors
  /// When the page goes away.
  pub async fn expose_context_binding(&self, name: &str, binding: PageBinding) -> Result<()> {
    self.expose_context_callback(name, binding).await?;
    let register = register(name);
    let key = ScriptKey::Exposed(name.to_string());
    self.context.add_script(key, &register).await?;
    self.run_in_frames(&register).await;
    Ok(())
  }

  /// [`Self::expose_callback`] for a callback the whole context has.
  ///
  /// # Errors
  /// When the page goes away.
  pub async fn expose_context_callback(&self, name: &str, binding: PageBinding) -> Result<()> {
    self.context.install_binding(BINDING, BINDING_CONTROLLER_JS).await?;
    self.inherit_binding(name, binding).await;
    Ok(())
  }

  /// Answer calls of `name`, which the documents of a popup have from its
  /// context. The page is told nothing: with a dialog open it would not
  /// answer.
  pub async fn inherit_binding(&self, name: &str, binding: PageBinding) {
    self.bindings.write().await.insert(name.to_string(), binding);
  }

  pub async fn remove_callback(&self, name: &str) {
    self.bindings.write().await.remove(name);
  }

  /// # Errors
  /// When the context is gone.
  pub async fn remove_exposed_function(&self, name: &str) -> Result<()> {
    self.remove_callback(name).await;
    if let Some(script) = self.take_exposed_script(name) {
      self.remove_init_script(&script).await?;
    }
    self
      .context
      .remove_script(&ScriptKey::Exposed(name.to_string()))
      .await?;
    let remove = format!(
      "if(globalThis.__fd_bc)globalThis.__fd_bc.del('{}')",
      crate::backend::js_escape(name)
    );
    self.run_in_frames(&remove).await;
    Ok(())
  }

  /// A page called an exposed function. Calls are answered in the order
  /// they were made in.
  pub(super) async fn binding_called(&self, event: BindingCalledEvent) {
    let (true, Some(payload)) = (event.name == BINDING, event.payload.as_str()) else {
      return;
    };
    let main = self.documents.main_frame().to_string();
    let source = BindingSource {
      context: String::new(),
      frame: self
        .documents
        .frame_of(&event.execution_context_id)
        .unwrap_or_else(|| main.clone()),
      page: main,
      live: None,
    };
    let Some(settle) = crate::backend::answer_binding(&self.bindings, source, payload).await else {
      return;
    };
    if let Err(error) = self.evaluate_in(&event.execution_context_id, &settle, true).await {
      tracing::debug!(%error, "the caller of an exposed function is gone");
    }
  }

  /// # Errors
  /// When the element is gone or takes no files.
  pub async fn set_input_files(&self, element: &Remote, files: &[String]) -> Result<()> {
    let frame = self.frame_of(element)?;
    self
      .send(&SetFileInputFiles {
        frame_id: &frame,
        object_id: &element.object,
        files,
      })
      .await?;
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn enable_file_chooser_intercept(&self) -> Result<()> {
    self.send(&SetInterceptFileChooserDialog { enabled: true }).await?;
    Ok(())
  }

  /// # Errors
  /// Never: a page that is gone already is closed.
  pub async fn close_page(&self, options: crate::options::PageCloseOptions) -> Result<()> {
    let run_before_unload = options.run_before_unload.unwrap_or(false);
    let close = self.session.send(&Close {
      run_before_unload: Some(run_before_unload),
    });
    if let Err(error) = close.await {
      tracing::debug!(%error, "the page was closed already");
    }
    // One that asks the user first may well stay.
    if !run_before_unload {
      self.dispose_local();
    }
    Ok(())
  }
}
