//! A context's action gate is asked before a page's developer tool runs, on
//! every engine, and the tool runs only when the gate allows it.

use std::sync::{Arc, Mutex, PoisonError};

use anyhow::ensure;
use ferridriver::action_gate::{ActionGate, ActionGateDecision, ActionGateFuture, ActionGateRequest, ActionKind};
use ferridriver::{Browser, FerriError, Page};
use serde_json::{Value, json};

const TOOLS: &str = "data:text/html,<!doctype html><script>window.ran = 0;\
  window.addEventListener('devtoolstooldiscovery', event => event.respondWith({ name: 'shop', tools: [{\
    name: 'buy', description: 'Buys', inputSchema: {}, annotations: { consequential: true },\
    execute: input => { window.ran += 1; return { bought: input && input.sku }; } }] }));</script>";

#[derive(Debug)]
struct Recording {
  decision: Mutex<ActionGateDecision>,
  asked: Mutex<Vec<ActionGateRequest>>,
}

impl Recording {
  fn decide(&self, decision: ActionGateDecision) {
    *self.decision.lock().unwrap_or_else(PoisonError::into_inner) = decision;
  }

  fn asked(&self) -> Vec<ActionGateRequest> {
    std::mem::take(&mut *self.asked.lock().unwrap_or_else(PoisonError::into_inner))
  }
}

impl ActionGate for Recording {
  fn evaluate(&self, request: ActionGateRequest) -> ActionGateFuture<'_> {
    self.asked.lock().unwrap_or_else(PoisonError::into_inner).push(request);
    let decision = self.decision.lock().unwrap_or_else(PoisonError::into_inner).clone();
    Box::pin(async move { decision })
  }
}

async fn ran(page: &Arc<Page>) -> anyhow::Result<i64> {
  Ok(page.eval("() => window.ran").await?)
}

async fn check(browser: Browser) -> anyhow::Result<()> {
  let gate = Arc::new(Recording {
    decision: Mutex::new(ActionGateDecision::Deny("not today".into())),
    asked: Mutex::default(),
  });
  let context = browser
    .new_context()
    .action_gate(Arc::clone(&gate) as Arc<dyn ActionGate>)
    .await?;
  let page = context.new_page().await?;
  page.goto(TOOLS).await?;
  let input = json!({ "sku": "A-1" });

  // Nothing listed the tools first, which leaves a gated call no less gated.
  let denied = page.execute_developer_tool("buy", Some(input.clone())).await;
  ensure!(
    matches!(&denied, Err(FerriError::ActionDenied { reason, .. }) if reason == "not today"),
    "{denied:?}"
  );
  let asked = gate.asked();
  ensure!(asked.len() == 1, "asked once: {asked:?}");
  ensure!(asked[0].kind == ActionKind::WebMcpCall, "{asked:?}");
  ensure!(asked[0].method.as_deref() == Some("buy"), "{asked:?}");
  ensure!(asked[0].summary.contains("consequential=true"), "{asked:?}");
  ensure!(
    asked[0].input_hash == Some(ferridriver::action_gate::canonical_input_hash(&input)),
    "{asked:?}"
  );

  gate.decide(ActionGateDecision::RequireOutOfBandApproval {
    approval_id: "approval-7".into(),
    reason: "ask first".into(),
  });
  let held = page.execute_developer_tool("buy", Some(input.clone())).await;
  ensure!(
    matches!(&held, Err(FerriError::ApprovalRequired(held)) if held.approval_id == "approval-7"),
    "{held:?}"
  );
  ensure!(gate.asked().len() == 1);

  gate.decide(ActionGateDecision::Allow);
  let unknown = page.execute_developer_tool("sell", None).await;
  ensure!(unknown.is_err() && gate.asked().is_empty(), "{unknown:?}");
  ensure!(ran(&page).await? == 0, "no refused call reached the page");

  let bought: Value = page.execute_developer_tool("buy", Some(input)).await?;
  ensure!(bought == json!({ "bought": "A-1" }), "{bought}");
  ensure!(gate.asked().len() == 1 && ran(&page).await? == 1);
  browser.close().await?;
  Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn chromium() -> anyhow::Result<()> {
  check(ferridriver::chromium().launch().headless(true).await?).await
}

#[tokio::test(flavor = "multi_thread")]
async fn firefox() -> anyhow::Result<()> {
  check(ferridriver::firefox().launch().headless(true).await?).await
}

#[tokio::test(flavor = "multi_thread")]
async fn stock_firefox() -> anyhow::Result<()> {
  let browser = ferridriver::firefox().launch().channel("moz-firefox").headless(true);
  check(browser.await?).await
}

#[tokio::test(flavor = "multi_thread")]
async fn webkit() -> anyhow::Result<()> {
  check(ferridriver::webkit().launch().headless(true).await?).await
}
