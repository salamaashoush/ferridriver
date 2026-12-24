//! Runs code in the script VM of a session, within the operator's grants.

use std::sync::Arc;

use rmcp::ErrorData;

use crate::server::McpServer;

impl McpServer {
  /// Strict-mode permission ceiling: read `[script_root, artifacts_root]`,
  /// write `[artifacts_root]`, `run: false`, `ffi: false`, `sys: false`,
  /// `env: []`, while allowing `net` to stay as narrow as the operator
  /// configured it.
  ///
  /// Uses the configured root paths (rather than already-canonicalized paths)
  /// so `ferrijs::permissions::PathRule` records both the lexical prefix (e.g.
  /// `/var/folders/...` on macOS) and its canonical target (`/private/var/...`),
  /// allowing both spellings while still rejecting symlink escapes.
  fn strict_permissions_ceiling(&self) -> ferridriver_script::ferrijs::Permissions {
    let mut perms = ferridriver_script::ferrijs::Permissions::none().allow_all_net();
    let mut read_roots = Vec::new();
    if self.script_root.is_some() {
      read_roots.push(self.config.script_root());
    }
    if self.artifacts_dir.is_some() {
      read_roots.push(self.config.artifacts_root());
    }
    if !read_roots.is_empty() {
      perms = perms.allow_read(read_roots);
    }
    if self.artifacts_dir.is_some() {
      perms = perms.allow_write([self.config.artifacts_root()]);
    }
    perms
  }

  /// Effective scripting capabilities for this server, applying strict-sandbox
  /// attenuation when `--sandbox strict` (or `[mcp] sandbox = "strict"`) is
  /// active.
  #[must_use]
  pub(crate) fn effective_script_caps(&self) -> ferridriver_script::ScriptCaps {
    let mut caps = self.script_caps.clone();
    if self.config.strict_sandbox() {
      let ceiling = self.strict_permissions_ceiling();
      caps.permissions = caps.permissions.intersect(&ceiling);
      caps.allow_env.clear();
      caps.env.clear();
    }
    caps
  }

  /// Build a [`ferridriver::Browser`] handle backed by this server's shared
  /// state, propagating operator security/policy options (`navigation_policy`,
  /// `action_gate`, `scoped_secrets`, `auto_mask_secrets`, `web_bot_auth`,
  /// `heal_hook`) so inner `browser.newContext(...)` calls inside scripts or
  /// BDD steps cannot bypass or weaken them.
  pub(crate) async fn inherited_browser(
    &self,
    ctx_ref: &ferridriver::context::BrowserContext,
  ) -> Arc<ferridriver::Browser> {
    let mut browser = ferridriver::Browser::from_shared_state(self.state.state_arc());
    let default_opts = self.config.default_context_options();
    let inherited_policy = self
      .config
      .navigation_policy()
      .or_else(|| default_opts.as_ref().and_then(|o| o.navigation_policy.clone()));
    let inherited_action_gate = ctx_ref
      .action_gate()
      .await
      .or_else(|| default_opts.as_ref().and_then(|o| o.action_gate.clone()));
    let auto_mask_secrets = default_opts.as_ref().and_then(|o| o.auto_mask_secrets);
    let web_bot_auth = default_opts.as_ref().and_then(|o| o.web_bot_auth.clone());
    let heal_hook = ctx_ref
      .heal_hook()
      .await
      .or_else(|| default_opts.as_ref().and_then(|o| o.heal_hook.clone()));
    let has_scoped = self.scoped_secrets.has_redactions()
      || !self.scoped_secrets.is_empty()
      || !self.scoped_secrets.header_bindings().is_empty();
    if inherited_policy.is_some()
      || inherited_action_gate.is_some()
      || has_scoped
      || auto_mask_secrets.is_some()
      || web_bot_auth.is_some()
      || heal_hook.is_some()
    {
      browser = browser.inheriting_context_options(ferridriver::options::BrowserContextOptions {
        navigation_policy: inherited_policy,
        action_gate: inherited_action_gate,
        scoped_secrets: has_scoped.then(|| Arc::clone(&self.scoped_secrets)),
        auto_mask_secrets,
        web_bot_auth,
        heal_hook,
        ..Default::default()
      });
    }
    Arc::new(browser)
  }

  /// Assemble the `RunContext` an MCP script/extension call needs: live
  /// page/context/request/browser handles for `session`, the script root
  /// and artifacts directory, and the loaded extension bytecode. Shared by
  /// `run_script` and `invoke_extension_tool` so the wiring lives in one place.
  ///
  /// `vars` is a throwaway here: a session's `vars` is the durable tier
  /// owned by the [`ferridriver_script::SessionTable`] entry (survives
  /// VM rebuild + cap eviction for the session's lifetime), so
  /// `run_on_session_vm` swaps in that store. The field stays required
  /// because the one-shot/CLI/BDD constructors legitimately supply their
  /// own; making it optional is a wider ripple, deliberately not done.
  pub(crate) async fn mcp_run_context(&self, session: &str) -> Result<ferridriver_script::RunContext, ErrorData> {
    let Some(script_root) = self.script_root.clone() else {
      return Err(Self::err(
        "scripting is disabled: the configured script_root could not be prepared at server startup.",
      ));
    };
    let (page, ctx_ref) = Box::pin(self.page_and_context(session)).await?;
    let browser = self.inherited_browser(&ctx_ref).await;
    Ok(ferridriver_script::RunContext {
      vars: Arc::new(ferridriver_script::InMemoryVars::new()),
      script_root,
      artifacts: self.artifacts_dir.clone(),
      page: Some(page),
      browser_context: Some(Arc::new(ctx_ref)),
      // Placeholder like `vars`: the run_*_on_session_vm entry points
      // swap in the session slot's durable client (cookie jar +
      // connection pool live for the logical session, not one call).
      request: None,
      browser: Some(browser),
      extensions: self.extension_bindings(),
      host: ferridriver_script::ExtensionHost::Mcp,
      caps: self.effective_script_caps(),
      // Already resolved to `<instance>:<context>`, so the script host
      // never has to know this server's instance vocabulary to split it.
      session: Some(self.state.session_key(session).await.to_composite()),
    })
  }

  /// Assemble a lightweight `RunContext` for pure-compute scripts that do not
  /// touch browser globals (`page`, `context`, `browser`, `secrets`) when no
  /// browser page is open yet. Preserves sandboxes, durable `vars`, lazy
  /// session `request`, `artifacts`, `extensions`, and effective `caps`
  /// without cold-starting Chrome.
  pub(crate) async fn mcp_compute_run_context(
    &self,
    session: &str,
  ) -> Result<ferridriver_script::RunContext, ErrorData> {
    let Some(script_root) = self.script_root.clone() else {
      return Err(Self::err(
        "scripting is disabled: the configured script_root could not be prepared at server startup.",
      ));
    };
    Ok(ferridriver_script::RunContext {
      vars: Arc::new(ferridriver_script::InMemoryVars::new()),
      script_root,
      artifacts: self.artifacts_dir.clone(),
      page: None,
      browser_context: None,
      // Swapped in by run_*_on_session_vm with the session's durable HttpClient.
      request: None,
      browser: None,
      extensions: self.extension_bindings(),
      host: ferridriver_script::ExtensionHost::Mcp,
      caps: self.effective_script_caps(),
      session: Some(self.state.session_key(session).await.to_composite()),
    })
  }

  /// Run `source` on `session`'s persistent VM via the
  /// [`ferridriver_script::SessionTable`], which owns VM creation,
  /// warm-VM cap + idle-TTL reaping, browser-swap and poison rebuild.
  ///
  /// `_guard` is the per-context serialization lock, taken by reference
  /// purely to make "the caller already holds the context guard" a
  /// compile-time requirement instead of a comment.
  ///
  /// `context.vars` is replaced with the session's own durable store
  /// (vars belong to the session, not the call), and the browser
  /// instance generation is read so a relaunch under the same session
  /// name rebuilds the VM (its `globalThis` may hold dead page handles)
  /// while `vars` survive.
  pub(crate) async fn run_on_session_vm(
    &self,
    session: &str,
    _guard: &tokio::sync::OwnedMutexGuard<()>,
    source: &str,
    args: &[serde_json::Value],
    options: ferridriver_script::RunOptions,
    mut context: ferridriver_script::RunContext,
  ) -> ferridriver_script::ScriptResult {
    let slot = match self.sessions.acquire(session).await {
      Ok(slot) => slot,
      Err(error) => return ferridriver_script::ScriptResult::err(error, 0, Vec::new()),
    };
    let mut bs = slot.lock().await;
    context.vars = bs.vars();
    context.request = Some(bs.request());
    let epoch = self.state.instance_generation(session).await;
    bs.run(
      self.script_engine.config().clone(),
      source,
      args,
      options,
      context,
      epoch,
    )
    .await
  }

  /// Like [`Self::run_on_session_vm`], but runs a precompiled bundled ES module
  /// (the TypeScript / `import` path) on the session VM. The run's result
  /// is the module's `default` export.
  pub(crate) async fn run_module_on_session_vm(
    &self,
    session: &str,
    _guard: &tokio::sync::OwnedMutexGuard<()>,
    bundle: &ferridriver_script::CompiledBundle,
    args: &[serde_json::Value],
    options: ferridriver_script::RunOptions,
    mut context: ferridriver_script::RunContext,
  ) -> ferridriver_script::ScriptResult {
    let slot = match self.sessions.acquire(session).await {
      Ok(slot) => slot,
      Err(error) => return ferridriver_script::ScriptResult::err(error, 0, Vec::new()),
    };
    let mut bs = slot.lock().await;
    context.vars = bs.vars();
    context.request = Some(bs.request());
    let epoch = self.state.instance_generation(session).await;
    bs.run_module(
      self.script_engine.config().clone(),
      bundle,
      args,
      options,
      context,
      epoch,
    )
    .await
  }

  /// Like [`Self::run_on_session_vm`], but natively invokes a registered
  /// extension tool by manifest name — no synthesized one-liner, no
  /// per-call compile. Backs `invoke_extension_tool` and the promoted-tool
  /// routes.
  pub(crate) async fn run_tool_on_session_vm(
    &self,
    session: &str,
    _guard: &tokio::sync::OwnedMutexGuard<()>,
    name: &str,
    tool_args: serde_json::Value,
    options: ferridriver_script::RunOptions,
    mut context: ferridriver_script::RunContext,
  ) -> ferridriver_script::ScriptResult {
    let slot = match self.sessions.acquire(session).await {
      Ok(slot) => slot,
      Err(error) => return ferridriver_script::ScriptResult::err(error, 0, Vec::new()),
    };
    let mut bs = slot.lock().await;
    context.vars = bs.vars();
    context.request = Some(bs.request());
    let epoch = self.state.instance_generation(session).await;
    bs.run_tool(
      self.script_engine.config().clone(),
      name,
      tool_args,
      options,
      context,
      epoch,
    )
    .await
  }
}
