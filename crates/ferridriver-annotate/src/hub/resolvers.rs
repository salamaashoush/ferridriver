//! One provenance resolver per renderer of a page.

use std::path::PathBuf;

use ferridriver::cdp_session::CdpSession;
use ferridriver::page::Page;
use ferridriver::private_world::PrivateWorld;
use rustc_hash::FxHashMap;

use crate::location::PinNode;
use crate::resolver::{LayoutFacts, PageSourceMaps, ProvenanceResolver, ResolvedElementProvenance};

/// Pool of [`ProvenanceResolver`] instances keyed by CDP renderer session ID,
/// supporting both the main page and out-of-process iframe (`OOPIF`) targets.
pub(crate) struct ResolverPool {
  resolvers: FxHashMap<Option<String>, ProvenanceResolver>,
  /// For browsers whose scripts are read through the page instead.
  page_maps: Option<PageSourceMaps>,
  workspace_root: Option<PathBuf>,
}

impl ResolverPool {
  #[must_use]
  pub(crate) fn new(workspace_root: Option<PathBuf>) -> Self {
    Self {
      resolvers: FxHashMap::default(),
      page_maps: None,
      workspace_root,
    }
  }

  /// Record a workspace root if none has been configured yet.
  pub(crate) fn set_workspace_root(&mut self, workspace_root: Option<PathBuf>) {
    if self.workspace_root.is_none() && workspace_root.is_some() {
      self.workspace_root = workspace_root;
    }
  }

  /// Resolve 3-tier provenance for `node` using the resolver attached to `node.page`'s
  /// renderer session (lazily attaching a dedicated CDP session for `OOPIF` targets, or
  /// falling back gracefully to the main page's resolver).
  pub(crate) async fn resolve_for_node(
    &mut self,
    main_page: &Page,
    node: &PinNode,
    resolve_sources: bool,
  ) -> Option<ResolvedElementProvenance> {
    let world = PrivateWorld::of(main_page).await.ok()?;
    let Some(cdp) = main_page.inner().as_cdp() else {
      let maps = self.page_maps.get_or_insert_with(PageSourceMaps::default);
      maps.set_policy(main_page.navigation_policy().await);
      return maps
        .resolve(
          main_page,
          &world,
          &node.node,
          self.workspace_root.as_deref(),
          resolve_sources,
        )
        .await;
    };
    let backend_node_id = world.backend_node_id(&node.node).await.ok()??;
    let layout = LayoutFacts::read(&world, &node.node).await;
    let renderer = match node.node.frame() {
      Some(frame) => cdp.renderer_for_frame(frame).await.ok()?,
      None => None,
    };
    let page = renderer.as_deref().unwrap_or(cdp);
    let main_sid = cdp.primary_session_id().map(str::to_owned);
    let target_sid = page.primary_session_id().map(str::to_owned);

    if !self.resolvers.contains_key(&target_sid) {
      if target_sid == main_sid {
        if let Ok(res) = ProvenanceResolver::for_page(main_page, self.workspace_root.clone()).await {
          self.resolvers.insert(target_sid.clone(), res);
        }
      } else {
        // Lazily attach a dedicated CDP session directly to the OOPIF renderer target.
        // Not `session_parts`' target id: for an iframe's process that is the main page's.
        let (transport, _) = page.session_parts();
        let cdp_target_id = page.main_frame_id_or_target();
        let policy = main_page.navigation_policy().await;
        match CdpSession::attach_to_target(transport, cdp_target_id, None).await {
          Ok(session) => {
            let res = ProvenanceResolver::new(session, self.workspace_root.clone(), policy);
            self.resolvers.insert(target_sid.clone(), res);
          },
          Err(err) => {
            tracing::debug!(
              %err,
              session_id = ?target_sid,
              "OOPIF provenance session attach failed; falling back to main page resolver"
            );
            if !self.resolvers.contains_key(&main_sid)
              && let Ok(res) = ProvenanceResolver::for_page(main_page, self.workspace_root.clone()).await
            {
              self.resolvers.insert(main_sid.clone(), res);
            }
          },
        }
      }
    }

    let resolver = if self.resolvers.contains_key(&target_sid) {
      self.resolvers.get_mut(&target_sid)
    } else {
      self.resolvers.get_mut(&main_sid)
    }?;

    Some(resolver.resolve_element(backend_node_id, layout, resolve_sources).await)
  }

  /// Ephemerally disable the `Debugger` domain across all pooled resolvers.
  pub(crate) async fn disable_debuggers(&mut self) {
    for resolver in self.resolvers.values_mut() {
      resolver.disable_debugger().await;
    }
  }

  /// Disable domains and detach every pooled [`CdpSession`].
  pub(crate) async fn close(&mut self) {
    let drained = std::mem::take(&mut self.resolvers);
    for (_, resolver) in drained {
      resolver.close().await;
    }
  }
}
