use crate::params::{ConnectParams, NavigateParams, PageAction, PageParams};
use crate::server::{McpServer, sess};
use rmcp::{ErrorData, handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router};
use std::fmt::Write;

#[tool_router(router = navigation_router, vis = "pub")]
impl McpServer {
  #[tool(
    name = "connect",
    title = "Connect to Browser",
    description = "Attach to a running Chrome instance via debugger `url` or `auto_discover` (DevToolsActivePort).",
    annotations(read_only_hint = false, open_world_hint = true)
  )]
  async fn connect(&self, Parameters(p): Parameters<ConnectParams>) -> Result<CallToolResult, ErrorData> {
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
    }
    let s = sess(p.session.as_opt());
    // Same serialization every other tool takes: without it a connect
    // racing a navigate on the same session has both sides cold-start
    // the context and open a page apiece.
    let _guard = self.session_guard(s).await;
    // Parse the composite session key to get the instance name.
    // "staging:admin" -> instance="staging", context="admin"
    // The connect operation targets the browser instance, not the context.
    let key = self.state.session_key(s).await;
    let instance = &*key.instance;

    if let Some(url) = &p.url {
      let page_count = {
        let mut state = self.state.write().await;
        let count = Box::pin(state.connect_to_url(instance, url)).await.map_err(Self::err)?;
        drop(state);
        self.invalidate_context(s);
        self.state.clear_diagnostics(s);
        count
      };
      let page = Box::pin(self.page(s)).await?;
      let (tabs, snap) = tokio::join!(self.tabs_section(s), self.snap(&page, s));
      Ok(self.ok_text(format!(
        "Connected to browser at {url}. Found {page_count} existing page(s) in session '{s}'.\n\n{tabs}{snap}"
      )))
    } else if p.auto_discover.unwrap_or(false) {
      let channel = p.channel.unwrap_or_default().as_str();
      let page_count = {
        let mut state = self.state.write().await;
        let count = Box::pin(state.connect_auto(instance, channel, p.user_data_dir.as_deref()))
          .await
          .map_err(Self::err)?;
        drop(state);
        self.invalidate_context(s);
        self.state.clear_diagnostics(s);
        count
      };
      let page = Box::pin(self.page(s)).await?;
      let (tabs, snap) = tokio::join!(self.tabs_section(s), self.snap(&page, s));
      Ok(self.ok_text(format!(
        "Auto-connected to the {channel} browser. Found {page_count} existing page(s) in session '{s}'.\n\n{tabs}{snap}"
      )))
    } else {
      Err(Self::err(
        "Provide 'url' (WebSocket/HTTP debugger URL) or set 'auto_discover: true' to find a running Chrome.",
      ))
    }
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
      .on_page(p.session.as_opt(), async |page, s| {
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
    description = "Manage tabs, history, contexts, and browser instances. Popups stay unfocused until selected via `list` + `select` (invalidates old refs). Teardown scopes: `close_context` (one session), `close_instance` (one browser), `close_browser` (all).",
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
            let page = Box::pin(ctx_ref.new_page()).await.map_err(Self::err)?;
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
        let state = self.state.read().await;
        let contexts = state.list_contexts().await;
        drop(state);
        let mut out = String::from("### Sessions\n");
        for c in &contexts {
          let _ = writeln!(out, "**{}**", c.name);
          for pg in &c.pages {
            let marker = if pg.active { " (active)" } else { "" };
            let _ = writeln!(out, "  Page {}{}: {} - {}", pg.index, marker, pg.url, pg.title);
          }
        }
        Ok(self.ok_text(out))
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
        let known = self.state.known_instances().await;
        let instance = ferridriver::state::SessionKey::parse_with(s, &known).instance;
        let closed = self
          .state
          .write()
          .await
          .close_instance(&instance)
          .await
          .map_err(Self::err)?;
        self.invalidate_all_caches();
        // Session names are free-form, so match the way they are routed:
        // everything before ':' (or the whole name for the default
        // instance) selects the browser that just went away. Resolved
        // against the same vocabulary, or a bare key naming an instance
        // would keep a VM bound to the browser that just died.
        self
          .sessions
          .remove_matching(|name| *ferridriver::state::SessionKey::parse_with(name, &known).instance == *instance)
          .await
          .map_err(Self::err)?;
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

impl McpServer {
  async fn check_navigation_policy(&self, url: &str) -> Result<(), ErrorData> {
    if let Some(policy) = self.config.navigation_policy() {
      policy.check_url_async(url).await.map_err(Self::err)?;
    }
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use ferridriver::backend::BackendKind;
  use ferridriver::navigation_policy::NavigationPolicy;
  use ferridriver::state::ConnectMode;
  use rmcp::handler::server::wrapper::Parameters;

  use crate::params::{ConnectParams, PageAction, PageParams, SessionParam};
  use crate::server::{McpServer, McpServerConfig};

  struct StrictSandboxConfig;

  impl McpServerConfig for StrictSandboxConfig {
    fn strict_sandbox(&self) -> bool {
      true
    }
  }

  #[tokio::test]
  async fn connect_rejects_arbitrary_url_and_user_data_dir_under_strict_sandbox() {
    let server = McpServer::with_config(ConnectMode::Launch, BackendKind::CdpPipe, Arc::new(StrictSandboxConfig));

    let err_url = server
      .connect(Parameters(ConnectParams {
        url: Some("http://127.0.0.1:9222".to_owned()),
        auto_discover: None,
        channel: None,
        user_data_dir: None,
        session: SessionParam::default(),
      }))
      .await
      .expect_err("connect(url) must fail under strict sandbox");
    assert!(err_url.message.contains("strict sandbox"), "{}", err_url.message);

    let err_dir = server
      .connect(Parameters(ConnectParams {
        url: None,
        auto_discover: Some(true),
        channel: None,
        user_data_dir: Some("/etc".to_owned()),
        session: SessionParam::default(),
      }))
      .await
      .expect_err("connect(user_data_dir) must fail under strict sandbox");
    assert!(err_dir.message.contains("strict sandbox"), "{}", err_dir.message);

    let router = McpServer::tool_router();
    let connect_tool = router.get("connect").expect("connect tool registered");
    assert_eq!(
      connect_tool.annotations.as_ref().and_then(|a| a.idempotent_hint),
      None,
      "connect must not claim idempotent_hint"
    );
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
        session: SessionParam::default(),
      }))
      .await
      .expect_err("cloud metadata IP must be blocked before browser launch");
    assert!(
      err_private.message.contains("blocked by policy"),
      "{}",
      err_private.message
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
