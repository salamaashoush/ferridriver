use crate::params::{ConnectParams, NavigateParams, PageAction, PageParams, SizeParams};
use crate::server::{McpServer, sess};
use ferridriver::options::{BrowserContextOptions, BrowserKind, ViewportOption};
use ferridriver::state::LaunchInstanceRequest;
use ferridriver_annotate::PageAnnotations as _;
use ferridriver_config::browser::{ViewportConfig, ViewportOverride};
use rmcp::{ErrorData, handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};
use rustc_hash::FxHashMap;
use std::fmt::Write;
use std::sync::Arc;

#[tool_router(router = navigation_router, vis = "pub")]
impl McpServer {
  #[tool(
    name = "connect",
    title = "Connect to Browser",
    description = "Attach to a running Chrome via debugger `url`/`auto_discover`, OR launch/switch any session's browser (`chromium`/`firefox`/`webkit`/`lightpanda`) and `headless` mode, optionally preserving state, opening `open_url`, and enabling live `annotate` HUD.",
    annotations(read_only_hint = false, open_world_hint = true)
  )]
  async fn connect(
    &self,
    Parameters(p): Parameters<ConnectParams>,
    peer: rmcp::service::Peer<rmcp::RoleServer>,
  ) -> Result<CallToolResult, ErrorData> {
    Box::pin(self.connect_impl(p, Some(&peer))).await
  }

  #[tool(
    name = "navigate",
    title = "Navigate",
    description = "Navigate to `url`, wait for `wait_until`, and return a fresh accessibility snapshot. Invalidates prior refs.",
    annotations(read_only_hint = false, open_world_hint = true)
  )]
  async fn navigate(
    &self,
    Parameters(p): Parameters<NavigateParams>,
    meta: rmcp::model::RequestMetaObject,
    peer: rmcp::service::Peer<rmcp::RoleServer>,
  ) -> Result<CallToolResult, ErrorData> {
    self.check_navigation_policy(&p.url).await?;
    let token = meta.get_progress_token();
    let redacted_url = self.redact_str(&p.url);
    McpServer::emit_progress(
      &peer,
      token.as_ref(),
      0.0,
      Some(2.0),
      &format!("navigating to {redacted_url}"),
    )
    .await;
    let out = self
      .on_opened_page(p.session.as_opt(), async |page, s| {
        let opts = ferridriver::options::GotoOptions {
          wait_until: Some(p.wait_until.unwrap_or_default().into()),
          timeout: None,
          referer: None,
        };
        page.goto(&p.url).options(opts).await.map_err(Self::err)?;
        McpServer::emit_progress(&peer, token.as_ref(), 1.0, Some(2.0), "loaded; capturing snapshot").await;
        Box::pin(self.action_ok(&page, &s, "Navigation complete.")).await
      })
      .await;
    McpServer::emit_progress(&peer, token.as_ref(), 2.0, Some(2.0), "done").await;
    out
  }

  #[tool(
    name = "page",
    title = "Manage Tabs",
    description = "Manage tabs, history, page size (`resize`), contexts, and browser instances. Popups stay unfocused until selected via `list` + `select` (invalidates old refs). Teardown scopes: `close_context` (one session), `close_instance` (one browser), `close_browser` (all).",
    annotations(read_only_hint = false, destructive_hint = true, open_world_hint = false)
  )]
  async fn page_manage(&self, Parameters(p): Parameters<PageParams>) -> Result<CallToolResult, ErrorData> {
    match p.action {
      PageAction::Back => {
        self
          .on_page(p.session.as_opt(), async |page, s| {
            page.go_back().await.map_err(Self::err)?;
            Box::pin(self.action_ok(&page, &s, "Navigated back.")).await
          })
          .await
      },
      PageAction::Forward => {
        self
          .on_page(p.session.as_opt(), async |page, s| {
            page.go_forward().await.map_err(Self::err)?;
            Box::pin(self.action_ok(&page, &s, "Navigated forward.")).await
          })
          .await
      },
      PageAction::Reload => {
        self
          .on_page(p.session.as_opt(), async |page, s| {
            page.reload().await.map_err(Self::err)?;
            Box::pin(self.action_ok(&page, &s, "Page reloaded.")).await
          })
          .await
      },
      PageAction::New => {
        if let Some(url) = p.url.as_deref() {
          self.check_navigation_policy(url).await?;
        }
        self
          .on_session(p.session.as_opt(), async |s| {
            let url = p.url.as_deref().unwrap_or("about:blank");
            let ctx_ref = ferridriver::context::ContextRef::new_async(self.state.state_arc(), s.clone()).await;
            let options = ferridriver::options::NewPageOptions {
              window: p.new_window,
              ..Default::default()
            };
            let page = Box::pin(ctx_ref.new_page_with_options(options))
              .await
              .map_err(Self::err)?;
            if !p.size.is_empty() {
              Self::apply_size(&page, &p.size, &self.sized_options(&s, &p.size).await?).await?;
            }
            if url != "about:blank" {
              page.goto(url).await.map_err(Self::err)?;
            }
            self.invalidate_context(&s);
            let (tabs, snap, tools) =
              tokio::join!(self.tabs_section(&s), self.snap(&page, &s), self.webmcp_section(&page));
            Ok(self.ok_text(format!("Opened new page in session '{s}'.\n\n{tabs}{snap}{tools}")))
          })
          .await
      },
      PageAction::Close => {
        self
          .on_session(p.session.as_opt(), async |s| {
            let idx = p
              .page_index
              .ok_or_else(|| Self::err("'page_index' required for close"))?;
            let mut state = self.state.write().await;
            Box::pin(state.close_page(&s, idx)).await.map_err(Self::err)?;
            drop(state);
            self.invalidate_context(&s);
            Ok(self.ok_text(format!("Closed page {idx} in session '{s}'.")))
          })
          .await
      },
      PageAction::Select => {
        self
          .on_session(p.session.as_opt(), async |s| {
            let idx = p
              .page_index
              .ok_or_else(|| Self::err("'page_index' required for select"))?;
            let mut state = self.state.write().await;
            state.select_page(&s, idx).map_err(Self::err)?;
            drop(state);
            // Route through `page()` so the switch lands on the context's
            // cached wrapper: minting a bare `Page` here dropped the
            // wrapper-level state (default timeouts, emulateMedia merge)
            // and left the cache pointing at the previous tab.
            self.invalidate_context(&s);
            let page = Box::pin(self.page(&s)).await?;
            // The selected tab is the one in front, as in the browser's own
            // tab strip: a tab left behind another renders on a throttled
            // clock, so every action that waits for a frame there waits on it.
            page.bring_to_front().await.map_err(Self::err)?;
            Box::pin(self.action_ok(&page, &s, &format!("Switched to page {idx}."))).await
          })
          .await
      },
      PageAction::List => {
        let instances = self.state.list_instances().await;
        let contexts = {
          let state = self.state.read().await;
          state.list_contexts().await
        };
        let inst_map: FxHashMap<&str, &ferridriver::state::InstanceInfo> =
          instances.iter().map(|info| (info.instance.as_str(), info)).collect();
        let mut out = String::from("### Sessions\n");
        for c in &contexts {
          let annotating = self.is_context_annotating(&c.name, &c.instance, &c.context).await;
          let meta = if let Some(inst) = inst_map.get(c.instance.as_str()) {
            let mode = if inst.headless { "headless" } else { "headed" };
            let ann = if annotating { ", annotating" } else { "" };
            format!(" [{}, {mode}{ann}]", inst.browser_kind.name())
          } else {
            String::new()
          };
          let _ = writeln!(out, "**{}**{meta}", c.name);
          for pg in &c.pages {
            let marker = if pg.active { " (active)" } else { "" };
            let _ = writeln!(out, "  Page {}{}: {} - {}", pg.index, marker, pg.url, pg.title);
          }
        }
        Ok(self.ok_text(out))
      },
      PageAction::Instances => Ok(self.ok_text(self.render_instances_inventory().await)),
      PageAction::Resize => {
        if p.size.is_empty() {
          return Err(Self::err("'viewport' or 'device' required for resize"));
        }
        self
          .on_page(p.session.as_opt(), async |page, s| {
            let options = self.sized_options(&s, &p.size).await?;
            Self::apply_size(&page, &p.size, &options).await?;
            self
              .state
              .read()
              .await
              .set_context_options(&self.state.session_key(&s).await.to_composite(), options);
            Box::pin(self.action_ok(&page, &s, "Page resized.")).await
          })
          .await
      },
      PageAction::CloseContext => {
        self
          .on_session(p.session.as_opt(), async |s| {
            let mut state = self.state.write().await;
            Box::pin(state.remove_context(&s)).await;
            drop(state);
            self.release_context(&s).await.map_err(Self::err)?;
            Ok(self.ok_text(format!(
              "Closed context '{s}'. Its pages, cookies and storage are gone; the browser stays up."
            )))
          })
          .await
      },
      PageAction::CloseInstance => {
        let s = sess(p.session.as_opt());
        let _guard = self.session_guard(s).await;
        let instance = self.state.session_key(s).await.instance.to_string();
        let closed = self.close_browser_instance(&instance).await?;
        let msg = if closed {
          format!(
            "Closed browser instance '{instance}'. Other instances keep running; \
             the next call on '{instance}' launches a fresh browser with current flags."
          )
        } else {
          format!("No live browser instance '{instance}'.")
        };
        Ok(self.ok_text(msg))
      },
      PageAction::CloseBrowser => {
        self.shutdown_browsers().await.map_err(Self::err)?;
        Ok(self.ok_text("Browser closed."))
      },
    }
  }
}

impl SizeParams {
  fn is_empty(&self) -> bool {
    self.viewport.is_none() && self.device.is_none()
  }

  fn viewport(&self) -> Result<Option<ViewportOverride>, ErrorData> {
    self
      .viewport
      .as_deref()
      .map(|text| text.parse().map_err(McpServer::err))
      .transpose()
  }
}

impl McpServer {
  /// The context options of `session` with `size` in them.
  async fn sized_options(&self, session: &str, size: &SizeParams) -> Result<BrowserContextOptions, ErrorData> {
    let key = self.state.session_key(session).await.to_composite();
    let mut options = self.state.read().await.get_context_options(&key).unwrap_or_default();
    if let Some(name) = size.device.as_deref() {
      let device = ferridriver::devices::get(name).ok_or_else(|| {
        Self::err(format!(
          "unknown device '{name}': use a name from Playwright's devices, such as 'iPhone 15'"
        ))
      })?;
      options.viewport = ViewportOption::Size {
        width: device.viewport.width,
        height: device.viewport.height,
      };
      options.screen = device.screen.map(|screen| ferridriver::options::ScreenSize {
        width: screen.width,
        height: screen.height,
      });
      options.device_scale_factor = Some(device.device_scale_factor);
      options.is_mobile = Some(device.is_mobile);
      options.has_touch = Some(device.has_touch);
      options.user_agent = Some(device.user_agent.to_string());
    }
    if let Some(viewport) = size.viewport()? {
      options.viewport = viewport.option();
    }
    Ok(options)
  }

  /// Give an open page the size that `options` now have.
  async fn apply_size(
    page: &Arc<ferridriver::Page>,
    size: &SizeParams,
    options: &BrowserContextOptions,
  ) -> Result<(), ErrorData> {
    let emulates = size.device.is_some()
      || options.is_mobile.is_some()
      || options.has_touch.is_some()
      || options.device_scale_factor.is_some();
    match size.viewport()? {
      Some(ViewportOverride::Window) => {
        let window = ViewportConfig::default();
        page.set_window_size(window.width, window.height).await
      },
      Some(ViewportOverride::Maximized) => page.maximize_window().await,
      Some(ViewportOverride::Size(size)) if !emulates => page.set_viewport_size(size.width, size.height).await,
      _ => Box::pin(page.apply_context_options(options)).await,
    }
    .map_err(Self::err)
  }

  async fn connect_impl(
    &self,
    p: ConnectParams,
    peer: Option<&rmcp::service::Peer<rmcp::RoleServer>>,
  ) -> Result<CallToolResult, ErrorData> {
    self.validate_connect_params(&p).await?;
    let s = sess(p.session.as_opt());
    // Same serialization every other tool takes: without it a connect
    // racing a navigate on the same session has both sides cold-start
    // the context and open a page apiece.
    let _guard = self.session_guard(s).await;
    // Parse the composite session key to get the instance name.
    // "staging:admin" -> instance="staging", context="admin"
    // The connect operation targets the browser instance, not the context.
    let key = self.state.session_key(s).await;
    let instance = key.instance.to_string();

    if p.url.is_some() || p.auto_discover == Some(true) {
      Box::pin(self.connect_attach(&p, s, &instance, peer)).await
    } else {
      Box::pin(self.connect_launch_or_switch(&p, s, &instance, peer)).await
    }
  }

  pub(crate) async fn check_navigation_policy(&self, url: &str) -> Result<(), ErrorData> {
    if let Some(policy) = self.config.navigation_policy() {
      policy.check_url_async(url).await.map_err(Self::err)?;
    }
    Ok(())
  }

  async fn validate_connect_params(&self, p: &ConnectParams) -> Result<(), ErrorData> {
    if self.config.strict_sandbox() {
      if p.url.is_some() {
        return Err(Self::err(
          "connect(url=...) is disabled under strict sandbox mode to prevent SSRF and arbitrary debugger attachment.",
        ));
      }
      if p.user_data_dir.is_some() {
        return Err(Self::err(
          "connect(user_data_dir=...) is disabled under strict sandbox mode to prevent arbitrary filesystem reads.",
        ));
      }
      if p.auto_discover == Some(true) {
        return Err(Self::err(
          "connect(auto_discover=true) is disabled under strict sandbox mode to prevent attaching to host browsers.",
        ));
      }
      if p.headless == Some(false) {
        return Err(Self::err(
          "connect(headless=false) is disabled under strict sandbox mode; headed browser windows are not allowed.",
        ));
      }
      if p.annotate == Some(true) && !self.annotation_mode().allows_remote() {
        return Err(Self::err(
          "connect(annotate=true) is disabled under strict sandbox mode.",
        ));
      }
    }

    if let Some(ref open_url) = p.open_url {
      self.check_navigation_policy(open_url).await?;
    }

    if p.url.is_some() && (p.browser.is_some() || p.headless.is_some()) {
      return Err(Self::err(
        "`url` is for attaching to an external Chrome DevTools debugger and cannot be combined with `browser` or `headless`. \
         Use `open_url` to launch or switch a browser and open a web page.",
      ));
    }

    if p.headless == Some(true) && p.annotate == Some(true) && !self.annotation_mode().allows_remote() {
      return Err(Self::err("annotate: true requires a headed browser (headless: false)."));
    }

    Ok(())
  }

  async fn apply_connect_post_actions(
    &self,
    page: &Arc<ferridriver::Page>,
    session: &str,
    instance: &str,
    open_url: Option<&str>,
    annotate: Option<bool>,
    peer: Option<&rmcp::service::Peer<rmcp::RoleServer>>,
  ) -> Result<Option<String>, ErrorData> {
    if let Some(target_url) = open_url {
      page.goto(target_url).await.map_err(Self::err)?;
    }
    match annotate {
      Some(true) => {
        let is_headless = self.state.instance_is_headless(instance).await.unwrap_or(false);
        let use_remote = self.annotation_mode() == crate::server::AnnotationMode::Remote
          || (self.annotation_mode().allows_remote()
            && (self.config.strict_sandbox() || is_headless || page.annotation_hub().await.has_external_surface()));
        if use_remote {
          let hub = page.annotation_hub().await;
          hub.set_store(self.annotation_store(session));
          let guidance = self.notification_guidance(session, peer);
          Ok(Some(format!(
            "Remote visual annotation enabled (external viewer surface; no in-page HUD injected).\n{guidance}"
          )))
        } else {
          self.enable_annotate_mode_b(page, session, None).await?;
          let guidance = self.notification_guidance(session, peer);
          Ok(Some(format!("Annotation HUD enabled (Alt+Shift+A).\n{guidance}")))
        }
      },
      Some(false) => {
        page.disable_annotations().await;
        Ok(Some("Annotation HUD disabled.".to_string()))
      },
      None => Ok(None),
    }
  }

  async fn connect_attach(
    &self,
    p: &ConnectParams,
    session: &str,
    instance: &str,
    peer: Option<&rmcp::service::Peer<rmcp::RoleServer>>,
  ) -> Result<CallToolResult, ErrorData> {
    let header = if let Some(url) = p.url.as_deref() {
      let page_count = {
        let mut state = self.state.write().await;
        let count = Box::pin(state.connect_to_url(instance, url)).await.map_err(|err| {
          let lower = url.trim().to_ascii_lowercase();
          if lower.starts_with("http://") || lower.starts_with("https://") {
            Self::err(format!(
              "{err}. Hint: `connect(url=...)` expects a Chrome DevTools debugger URL \
               (ws://... or http://host:port/json/version). To open a web page, use \
               `connect(open_url=...)` or `navigate(url=...)`."
            ))
          } else {
            Self::err(err)
          }
        })?;
        drop(state);
        count
      };
      self.invalidate_instance(instance).await;
      format!("Connected to browser at {url}. Found {page_count} existing page(s) in session '{session}'.")
    } else {
      let channel = p.channel.unwrap_or_default().as_str();
      let page_count = {
        let mut state = self.state.write().await;
        let count = Box::pin(state.connect_auto(instance, channel, p.user_data_dir.as_deref()))
          .await
          .map_err(Self::err)?;
        drop(state);
        count
      };
      self.invalidate_instance(instance).await;
      format!("Auto-connected to the {channel} browser. Found {page_count} existing page(s) in session '{session}'.")
    };

    let page = Box::pin(self.page(session)).await?;
    if !p.size.is_empty() {
      let options = self.sized_options(session, &p.size).await?;
      Self::apply_size(&page, &p.size, &options).await?;
    }
    let hud_note = self
      .apply_connect_post_actions(&page, session, instance, p.open_url.as_deref(), p.annotate, peer)
      .await?;
    let (tabs, snap) = tokio::join!(self.tabs_section(session), self.snap(&page, session));
    let hint = self.pending_annotations_hint(session);
    let mut summary = header;
    if let Some(note) = hud_note {
      let _ = write!(summary, " {note}");
    }
    Ok(self.ok_text(format!("{summary}\n\n{tabs}{snap}{hint}")))
  }

  async fn connect_launch_or_switch(
    &self,
    p: &ConnectParams,
    session: &str,
    instance: &str,
    peer: Option<&rmcp::service::Peer<rmcp::RoleServer>>,
  ) -> Result<CallToolResult, ErrorData> {
    if p.browser.is_none() && p.headless.is_none() && p.open_url.is_none() && p.annotate.is_none() && p.size.is_empty()
    {
      return Err(Self::err(
        "Provide debugger `url` or `auto_discover: true` to attach, or at least one of \
         `browser`, `headless`, `viewport`, `device`, `open_url`, or `annotate` to launch or switch a browser session.",
      ));
    }

    let live_headless = self.state.instance_is_headless(instance).await;
    let live_kind = self.state.instance_browser_kind(instance).await;
    let config_overrides = self.config.instance_overrides(instance).ok();

    let headless = if let Some(explicit) = p.headless {
      explicit
    } else if p.annotate == Some(true) && !self.annotation_mode().allows_remote() {
      false
    } else if let Some(h) = live_headless {
      h
    } else {
      let default_headless = self.state.default_is_headless().await;
      config_overrides
        .as_ref()
        .and_then(|ov| ov.headless)
        .unwrap_or(default_headless)
    };

    let browser_kind = if let Some(choice) = p.browser {
      BrowserKind::from(choice)
    } else if let Some(kind) = live_kind {
      kind
    } else {
      let default_kind = self.state.default_browser_kind().await;
      config_overrides.as_ref().and_then(|ov| ov.kind).unwrap_or(default_kind)
    };

    if browser_kind == BrowserKind::Lightpanda && !headless {
      return Err(Self::err("Lightpanda only supports headless mode (headless: true)."));
    }
    if p.annotate == Some(true) && browser_kind == BrowserKind::Lightpanda {
      return Err(Self::err(
        "annotate: true needs a browser that draws pages, which Lightpanda does not.",
      ));
    }
    if p.annotate == Some(true) && headless && !self.annotation_mode().allows_remote() {
      return Err(Self::err("annotate: true requires a headed browser (headless: false)."));
    }

    let had_live = live_headless.is_some();
    let req = LaunchInstanceRequest {
      browser_kind: Some(browser_kind),
      headless: Some(headless),
      channel: p.channel.map(|c| c.as_str().to_string()),
      user_data_dir: p.user_data_dir.clone(),
      preserve_state: p.preserve_state.unwrap_or(true),
      ..Default::default()
    };
    let had_page = self.existing_page(session).await.is_some();
    let sized = if p.size.is_empty() {
      None
    } else {
      let options = self.sized_options(session, &p.size).await?;
      let key = self.state.session_key(session).await.to_composite();
      self.state.read().await.set_context_options(&key, options.clone());
      Some(options)
    };
    let outcome = self.launch_or_switch_browser(session, req).await?;

    let page = Box::pin(self.page(session)).await?;
    // A page opened just now has the size from its context.
    if let Some(options) = sized.filter(|_| had_page && !outcome.relaunched) {
      Self::apply_size(&page, &p.size, &options).await?;
    }
    let hud_note = self
      .apply_connect_post_actions(&page, session, instance, p.open_url.as_deref(), p.annotate, peer)
      .await?;

    let verb = if outcome.relaunched {
      if had_live { "Switched" } else { "Launched" }
    } else {
      "Reused"
    };
    let mode = if outcome.info.headless { "headless" } else { "headed" };
    let mut summary = format!(
      "{verb} {} ({}, {mode}, gen={}) for session '{session}'.",
      outcome.info.browser_kind.name(),
      outcome.info.backend_kind.name(),
      outcome.info.generation,
    );
    if outcome.storage_restored {
      summary.push_str(" Storage state restored.");
    }
    if let Some(ref restored) = outcome.restored_url {
      let _ = write!(summary, " Restored URL: {restored}.");
    }
    if let Some(note) = hud_note {
      let _ = write!(summary, " {note}");
    }
    for warning in &outcome.warnings {
      let _ = write!(summary, "\nWarning: {warning}");
    }

    let (tabs, snap) = tokio::join!(self.tabs_section(session), self.snap(&page, session));
    let hint = self.pending_annotations_hint(session);
    Ok(self.ok_text(format!("{summary}\n\n{tabs}{snap}{hint}")))
  }

  /// Zero-browser-launch inventory of all live browser instances, their engines,
  /// headed/headless modes, active contexts/tabs, annotation HUD state, and
  /// pending annotation counts.
  async fn render_instances_inventory(&self) -> String {
    let instances = self.state.list_instances().await;
    let default_kind = self.state.default_browser_kind().await;
    let default_headless = self.state.default_is_headless().await;
    let contexts = {
      let state = self.state.read().await;
      state.list_contexts().await
    };

    let mut out = String::from("### Browser Instances\n");
    if instances.is_empty() {
      let mode = if default_headless { "headless" } else { "headed" };
      let _ = writeln!(out, "No live browser instances.");
      let _ = writeln!(out, "Default launch config: {} ({mode})", default_kind.name());
      return out;
    }

    for inst in &instances {
      let mode = if inst.headless { "headless" } else { "headed" };
      let annotating = self.is_instance_annotating(&inst.instance).await;
      let matching_contexts: Vec<_> = contexts.iter().filter(|c| c.instance == inst.instance).collect();
      let pending_annotations: usize = matching_contexts
        .iter()
        .map(|c| self.state.pending_annotations_count(&c.name))
        .sum();
      let _ = writeln!(
        out,
        "- **{}** [browser={}, backend={}, mode={mode}, gen={}, alive={}, annotating={annotating}, pending_annotations={pending_annotations}]",
        inst.instance,
        inst.browser_kind.name(),
        inst.backend_kind.name(),
        inst.generation,
        inst.alive,
      );
      for ctx in matching_contexts {
        let _ = writeln!(out, "  - Context `{}` ({} tab(s)):", ctx.name, ctx.pages.len());
        for pg in &ctx.pages {
          let marker = if pg.active { " (active)" } else { "" };
          let _ = writeln!(out, "    - Page {}{}: {} - {}", pg.index, marker, pg.url, pg.title);
        }
      }
    }
    out
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use ferridriver::backend::BackendKind;
  use ferridriver::navigation_policy::NavigationPolicy;
  use ferridriver::state::ConnectMode;
  use rmcp::handler::server::wrapper::Parameters;

  use crate::params::{BrowserChoice, ConnectParams, PageAction, PageParams, SessionParam, SizeParams};
  use crate::server::{McpServer, McpServerConfig};

  struct StrictSandboxConfig;

  impl McpServerConfig for StrictSandboxConfig {
    fn strict_sandbox(&self) -> bool {
      true
    }
  }

  #[tokio::test]
  async fn connect_rejects_disallowed_options_under_strict_sandbox() {
    let server = McpServer::with_config(ConnectMode::Launch, BackendKind::CdpPipe, Arc::new(StrictSandboxConfig));

    let err_url = server
      .connect_impl(
        ConnectParams {
          url: Some("http://127.0.0.1:9222".to_owned()),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(url) must fail under strict sandbox");
    assert!(err_url.message.contains("strict sandbox"), "{}", err_url.message);

    let err_dir = server
      .connect_impl(
        ConnectParams {
          auto_discover: Some(true),
          user_data_dir: Some("/etc".to_owned()),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(user_data_dir) must fail under strict sandbox");
    assert!(err_dir.message.contains("strict sandbox"), "{}", err_dir.message);

    let err_discover = server
      .connect_impl(
        ConnectParams {
          auto_discover: Some(true),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(auto_discover=true) must fail under strict sandbox");
    assert!(
      err_discover.message.contains("strict sandbox"),
      "{}",
      err_discover.message
    );

    let err_headed = server
      .connect_impl(
        ConnectParams {
          headless: Some(false),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(headless=false) must fail under strict sandbox");
    assert!(err_headed.message.contains("strict sandbox"), "{}", err_headed.message);

    let err_annotate = server
      .connect_impl(
        ConnectParams {
          annotate: Some(true),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(annotate=true) must fail under strict sandbox");
    assert!(
      err_annotate.message.contains("strict sandbox"),
      "{}",
      err_annotate.message
    );

    let router = McpServer::tool_router();
    let connect_tool = router.get("connect").expect("connect tool registered");
    assert_eq!(
      connect_tool.annotations.as_ref().and_then(|a| a.idempotent_hint),
      None,
      "connect must not claim idempotent_hint"
    );
  }

  #[tokio::test]
  async fn connect_rejects_ambiguous_and_contradictory_combinations_fast() {
    let server = McpServer::new_headless(ConnectMode::Launch, BackendKind::CdpPipe, true);

    let err_disambig = server
      .connect_impl(
        ConnectParams {
          url: Some("ws://127.0.0.1:9222/devtools/browser/abc".to_owned()),
          headless: Some(false),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(url + headless) must fail with disambiguation error");
    assert!(
      err_disambig.message.contains("open_url"),
      "expected open_url hint in disambiguation error: {}",
      err_disambig.message
    );

    let err_headless_annotate = server
      .connect_impl(
        ConnectParams {
          headless: Some(true),
          annotate: Some(true),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(headless=true, annotate=true) must fail fast");
    assert!(
      err_headless_annotate.message.contains("headed"),
      "{}",
      err_headless_annotate.message
    );

    let err_lightpanda_headed = server
      .connect_impl(
        ConnectParams {
          browser: Some(BrowserChoice::Lightpanda),
          headless: Some(false),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(lightpanda, headless=false) must fail fast");
    assert!(
      err_lightpanda_headed.message.contains("Lightpanda"),
      "{}",
      err_lightpanda_headed.message
    );

    let err_lightpanda_annotate = server
      .connect_impl(
        ConnectParams {
          browser: Some(BrowserChoice::Lightpanda),
          annotate: Some(true),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(lightpanda, annotate=true) must fail fast");
    assert!(
      err_lightpanda_annotate.message.contains("Lightpanda"),
      "{}",
      err_lightpanda_annotate.message
    );

    let err_empty = server
      .connect_impl(ConnectParams::default(), None)
      .await
      .expect_err("connect with no fields must fail with usage error");
    assert!(err_empty.message.contains("open_url"), "{}", err_empty.message);
  }

  #[tokio::test]
  async fn page_instances_succeeds_browserlessly_with_default_launch_config() {
    let server = McpServer::new_headless(ConnectMode::Launch, BackendKind::CdpPipe, true);
    let res = server
      .page_manage(Parameters(PageParams {
        action: PageAction::Instances,
        url: None,
        page_index: None,
        new_window: false,
        size: SizeParams::default(),
        session: SessionParam::default(),
      }))
      .await
      .expect("page(instances) must succeed without launching Chrome");
    assert_eq!(res.is_error, Some(false));
    let rendered = format!("{res:?}");
    assert!(rendered.contains("No live browser instances"), "{rendered}");
    assert!(rendered.contains("chromium (headless)"), "{rendered}");
  }

  #[test]
  fn connect_params_deserialize_legacy_and_runtime_switch_fields() -> Result<(), serde_json::Error> {
    let legacy: ConnectParams = serde_json::from_value(serde_json::json!({
      "url": "ws://127.0.0.1:9222/devtools/browser/1"
    }))?;
    assert_eq!(legacy.url.as_deref(), Some("ws://127.0.0.1:9222/devtools/browser/1"));
    assert!(legacy.browser.is_none());
    assert!(legacy.headless.is_none());
    assert!(legacy.open_url.is_none());
    assert!(legacy.preserve_state.is_none());
    assert!(legacy.annotate.is_none());

    let switch: ConnectParams = serde_json::from_value(serde_json::json!({
      "browser": "firefox",
      "headless": false,
      "open_url": "https://example.com",
      "preserve_state": false,
      "annotate": true,
      "session": "staging:admin"
    }))?;
    assert_eq!(switch.browser, Some(BrowserChoice::Firefox));
    assert_eq!(switch.headless, Some(false));
    assert_eq!(switch.open_url.as_deref(), Some("https://example.com"));
    assert_eq!(switch.preserve_state, Some(false));
    assert_eq!(switch.annotate, Some(true));
    assert_eq!(switch.session.session.as_deref(), Some("staging:admin"));
    Ok(())
  }

  struct PolicyConfig {
    policy: NavigationPolicy,
  }

  impl McpServerConfig for PolicyConfig {
    fn navigation_policy(&self) -> Option<NavigationPolicy> {
      Some(self.policy.clone())
    }
  }

  #[tokio::test]
  async fn page_new_and_policy_check_reject_blocked_urls_before_launching_browser() {
    let config = Arc::new(PolicyConfig {
      policy: NavigationPolicy {
        allow_navigate: vec!["example.com".to_owned(), "*.example.com".to_owned()],
        deny_navigate: vec!["admin.example.com".to_owned()],
        block_private_networks: true,
        allow_schemes: vec!["http".to_owned(), "https".to_owned()],
      },
    });
    let server = McpServer::with_config(ConnectMode::Launch, BackendKind::CdpPipe, config);

    let err_private = server
      .page_manage(Parameters(PageParams {
        action: PageAction::New,
        url: Some("http://169.254.169.254/latest/meta-data/".to_owned()),
        page_index: None,
        new_window: false,
        size: SizeParams::default(),
        session: SessionParam::default(),
      }))
      .await
      .expect_err("cloud metadata IP must be blocked before browser launch");
    assert!(
      err_private.message.contains("blocked by policy"),
      "{}",
      err_private.message
    );

    let err_connect_open_url = server
      .connect_impl(
        ConnectParams {
          open_url: Some("http://169.254.169.254/latest/meta-data/".to_owned()),
          ..Default::default()
        },
        None,
      )
      .await
      .expect_err("connect(open_url) blocked by navigation_policy must fail before browser launch");
    assert!(
      err_connect_open_url.message.contains("blocked by policy"),
      "{}",
      err_connect_open_url.message
    );

    let err_denied = server
      .check_navigation_policy("https://admin.example.com/panel")
      .await
      .expect_err("denied host must be rejected");
    assert!(err_denied.message.contains("denyNavigate"), "{}", err_denied.message);

    let err_scheme = server
      .check_navigation_policy("file:///etc/passwd")
      .await
      .expect_err("file scheme must be rejected");
    assert!(err_scheme.message.contains("scheme"), "{}", err_scheme.message);

    // `about:blank` stays permitted for initial tab creation.
    assert!(server.check_navigation_policy("about:blank").await.is_ok());

    // Policy MUST ALSO be wired into BrowserState's context defaults so
    // `run_script`, clicks, redirects, iframes, and subresources obey it.
    let ctx_opts = server
      .state
      .read()
      .await
      .get_context_options("default:default")
      .expect("context defaults populated with navigation_policy");
    let attached = ctx_opts
      .navigation_policy
      .expect("navigation_policy attached to BrowserContextOptions");
    assert!(attached.block_private_networks);
    assert!(attached.check_url("https://admin.example.com/").is_err());
    assert!(attached.check_url("http://169.254.169.254/latest/meta-data/").is_err());
    assert!(attached.check_url("https://app.example.com/").is_ok());
  }

  #[test]
  fn mcp_config_browser_policy_populates_context_options() {
    let mut cfg = ferridriver_config::mcp::McpConfig::default();
    cfg.browser.policy = Some(ferridriver_config::NavigationPolicyConfig {
      allow_navigate: vec!["example.com".to_owned()],
      deny_navigate: Vec::new(),
      block_private_networks: true,
      allow_schemes: vec!["http".to_owned(), "https".to_owned()],
    });
    let opts = cfg
      .context_options()
      .expect("context_options ok")
      .expect("BrowserContextOptions populated when [mcp.browser.policy] is set");
    let policy = opts.navigation_policy.expect("navigation_policy set");
    assert!(policy.block_private_networks);
    assert!(policy.check_url("https://example.com/").is_ok());
    assert!(policy.check_url("http://127.0.0.1/").is_err());
  }
}
