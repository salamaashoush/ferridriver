//! Scripts that run ahead of a page's own, functions exposed to it, the
//! files it is given, and its end.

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
  scripts: Vec<(String, String)>,
}

const BINDING: &str = "__fd_binding__";

impl JugglerPage {
  /// The browser takes the whole list each time.
  async fn send_init_scripts(&self) -> Result<()> {
    // Held until the answer, so that two lists cannot arrive the other way
    // round.
    let scripts = self.init_scripts.lock().await;
    let scripts: Vec<InitScript> = scripts
      .scripts
      .iter()
      .map(|(_, script)| InitScript {
        script: script.clone(),
        world_name: None,
      })
      .collect();
    self.send(&SetInitScripts { scripts: &scripts }).await?;
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn add_init_script(&self, source: &str) -> Result<String> {
    let id = {
      let mut scripts = self.init_scripts.lock().await;
      scripts.next += 1;
      let id = scripts.next.to_string();
      scripts.scripts.push((id.clone(), source.to_string()));
      id
    };
    self.send_init_scripts().await?;
    Ok(id)
  }

  /// # Errors
  /// When the page goes away.
  pub async fn remove_init_script(&self, id: &str) -> Result<()> {
    self.init_scripts.lock().await.scripts.retain(|(known, _)| known != id);
    self.send_init_scripts().await
  }

  /// The browser puts the binding, and the script that goes with it, into
  /// every document there is and every one to come.
  async fn install_bindings(&self) -> Result<()> {
    let mut installed = self.bindings_installed.lock().await;
    if !*installed {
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
    let register = format!("globalThis.__fd_bc.add('{}')", crate::backend::js_escape(name));
    self.add_init_script(&register).await?;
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
    self.bindings.write().await.insert(name.to_string(), binding);
    Ok(())
  }

  pub async fn remove_callback(&self, name: &str) {
    self.bindings.write().await.remove(name);
  }

  /// # Errors
  /// Never; the signature is that of the other backends.
  pub async fn remove_exposed_function(&self, name: &str) -> Result<()> {
    self.remove_callback(name).await;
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
