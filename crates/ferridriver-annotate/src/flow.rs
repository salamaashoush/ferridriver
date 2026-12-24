//! What a person did on the page, step by step, and doing it again.
//!
//! A [`Flow`] belongs to an [`Annotation`](super::types::Annotation): it is what one of kind
//! `flow` is about, and how the person got to where a pin was dropped. Each step keeps what the
//! page was like after it, so doing the flow again can say which step first went differently.

use std::sync::Arc;
use std::time::Duration;

use ferridriver::Browser;
use ferridriver::error::{FerriError, Result};
use ferridriver::navigation_policy::is_private_ip;
use ferridriver::options::{
  BrowserContextOptions, LaunchOptions, Modifier, MouseButton, Point, SelectOptionValue, StorageState,
  StorageStateInput, ViewportOption,
};
use ferridriver::page::Page;
use ferridriver::private_world::PrivateWorld;
use ferridriver_codegen::emitter::TypeScriptTestEmitter;
use ferridriver_codegen::{Action, RecordedAction};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use super::types::CausalContext;

/// Steps one flow holds. Earlier ones are dropped and counted.
pub const MAX_STEPS: usize = 200;

/// Longest page text kept per step.
const MAX_TEXT: usize = 24 * 1024;

/// Changed lines a step reports.
const MAX_CHANGES: usize = 12;

/// Longest an action may take when a flow is done again.
const STEP_TIMEOUT_MS: u64 = 5_000;

/// Longest wait for a page to become what it was after a step.
const SETTLE: Duration = Duration::from_secs(3);

const SETTLE_POLL: Duration = Duration::from_millis(100);

/// A recorded sequence of actions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flow {
  /// Random. Names what is kept of the flow on this machine alone.
  #[serde(default)]
  pub id: String,
  /// Page the flow starts on.
  pub url: String,
  pub viewport_width: f64,
  pub viewport_height: f64,
  pub steps: Vec<FlowStep>,
  /// Steps before the first one that were not kept.
  #[serde(default, skip_serializing_if = "is_zero")]
  pub dropped_steps: usize,
  /// Names of the secrets typed. Their values are never part of a flow.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub secrets: Vec<String>,
  /// Whether cookies and storage of the start are kept on the machine it was recorded on.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub has_start_state: bool,
  /// The person lets it be done again beyond this machine and its network.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub may_replay: bool,
  /// What doing it again right after recording it showed.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proof: Option<FlowProof>,
}

/// Whether a flow goes wrong again by itself, and what it takes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowProof {
  pub happens_again: bool,
  /// Numbers of the steps that suffice, when not all are needed.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub enough: Vec<u32>,
  /// Where it went differently, if it did not happen again.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub first_difference: Option<StepDifference>,
}

/// One action and what the page was like after it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowStep {
  /// 1-based.
  pub number: u32,
  pub action: RecordedAction,
  /// Milliseconds since the first step.
  pub at_ms: u64,
  /// What the person wrote about this step.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub note: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub image_uri: Option<String>,
  /// `None` where the next action came before the page could be looked at.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub after: Option<StepOutcome>,
}

/// What the page was like once an action had taken effect.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepOutcome {
  pub url: String,
  /// Requests that failed and errors that were raised during the step.
  #[serde(default)]
  pub problems: CausalContext,
  /// Lines of the page's accessibility tree that appeared (`+`) or went away (`-`).
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub changes: Vec<String>,
  /// The whole tree, to compare against. Not part of what an agent is shown.
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub text: String,
}

/// A flow as the person sees it while editing or following it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowView {
  /// Every step as recorded, with the ones left out.
  pub steps: Vec<StepView>,
  /// Numbers of the steps the person left out.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub left_out: Vec<u32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub proof: Option<FlowProof>,
  /// Whether every page of it is on this machine or its network.
  pub local: bool,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub may_replay: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepView {
  pub number: u32,
  pub label: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub note: Option<String>,
  /// The first request that failed or error raised in it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub problem: Option<String>,
}

/// A person's changes to a recorded flow. Each replaces the ones before it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowEdit {
  /// Steps to leave out, by the number they were recorded with, as for the notes.
  #[serde(default)]
  pub left_out: Vec<u32>,
  /// Notes by the number a step was recorded with.
  #[serde(default)]
  pub notes: FxHashMap<u32, String>,
  #[serde(default)]
  pub may_replay: bool,
}

/// How doing a flow again went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowReplay {
  pub at_ms: u64,
  /// Steps that ran.
  pub steps_run: u32,
  /// The first step after which the page was not what it had been. `None` if all were alike.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub first_difference: Option<StepDifference>,
  /// Failed requests and errors that were not there when it was recorded.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub new_problems: Vec<String>,
  /// The recorded ones that are still there.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub same_problems: Vec<String>,
}

/// Where a repeated flow left the recorded one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepDifference {
  pub step: u32,
  pub kind: DifferenceKind,
  /// What it was when recorded, and what it is now.
  pub recorded: String,
  pub now: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DifferenceKind {
  /// The action could not be done.
  Action,
  Url,
  Requests,
  Errors,
  Content,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "the signature serde calls")]
const fn is_zero(count: &usize) -> bool {
  *count == 0
}

impl FlowStep {
  /// Selector of the element acted on, empty for an action on the page itself.
  #[must_use]
  pub fn selector(&self) -> &str {
    self.action.action.selector().unwrap_or_default()
  }

  /// The step in words, as a person would list it.
  #[must_use]
  pub fn label(&self) -> String {
    describe(&self.action.action)
  }
}

/// An action in words: `Click "Pay now"`.
#[must_use]
pub fn describe(action: &Action) -> String {
  let on = |locator: &str| {
    // A role or text locator names what the person saw.
    let quoted = locator.split_once("name: '").or_else(|| locator.split_once("('"));
    match quoted.and_then(|(_, rest)| rest.split_once('\'')) {
      Some((name, _)) if !name.is_empty() => format!("\"{name}\""),
      _ => locator.to_owned(),
    }
  };
  match action {
    Action::Navigate { url } => format!("Open {url}"),
    Action::Click { locator, .. } => format!("Click {}", on(locator)),
    Action::Dblclick { locator, .. } => format!("Double-click {}", on(locator)),
    Action::Hover { locator, .. } => format!("Hover {}", on(locator)),
    Action::Fill {
      locator, value, secret, ..
    } => match (value, secret) {
      (_, Some(name)) => format!("Type the secret {name} into {}", on(locator)),
      (Some(value), None) => format!("Type \"{value}\" into {}", on(locator)),
      (None, None) => format!("Type into {}", on(locator)),
    },
    Action::Press { locator, key, .. } => format!("Press {key} in {}", on(locator)),
    Action::Select { locator, values, .. } => format!("Choose {} in {}", values.join(", "), on(locator)),
    Action::Check { locator, .. } => format!("Check {}", on(locator)),
    Action::Uncheck { locator, .. } => format!("Uncheck {}", on(locator)),
    Action::Upload { locator, files, .. } => format!("Upload {} to {}", files.join(", "), on(locator)),
    Action::AssertVisible { locator, .. } => format!("Expect {} to be visible", on(locator)),
    Action::AssertText { locator, text, .. } => format!("Expect {} to say \"{text}\"", on(locator)),
    Action::AssertValue { locator, value, .. } => {
      format!(
        "Expect {} to hold {}",
        on(locator),
        value.as_deref().unwrap_or("the secret")
      )
    },
    Action::AssertChecked { locator, checked, .. } => {
      format!(
        "Expect {} to be {}",
        on(locator),
        if *checked { "checked" } else { "unchecked" }
      )
    },
    Action::AssertUrl { url } => format!("Expect the address {url}"),
    Action::AssertTitle { title } => format!("Expect the title \"{title}\""),
  }
}

/// Whether doing something again at `url` can only reach the machine or network at hand, where it
/// may be done without asking the person.
#[must_use]
pub fn is_local(url: &str) -> bool {
  let Ok(url) = url::Url::parse(url) else {
    return false;
  };
  if matches!(url.scheme(), "file" | "data" | "about") {
    return true;
  }
  match url.host() {
    Some(url::Host::Ipv4(ip)) => is_private_ip(ip.into()),
    Some(url::Host::Ipv6(ip)) => is_private_ip(ip.into()),
    Some(url::Host::Domain(name)) => {
      let name = name.trim_end_matches('.').to_ascii_lowercase();
      name == "localhost" || name.ends_with(".localhost")
    },
    None => false,
  }
}

impl Flow {
  /// Whether it may be done again without asking the person.
  #[must_use]
  pub fn replays_freely(&self) -> bool {
    self.may_replay || self.stays_local()
  }

  /// Whether every page of the flow is local, see [`is_local`].
  #[must_use]
  pub fn stays_local(&self) -> bool {
    is_local(&self.url)
      && self
        .steps
        .iter()
        .filter_map(|step| step.after.as_ref())
        .all(|after| is_local(&after.url))
  }

  /// The flow as the person left it after editing.
  #[must_use]
  pub fn edited(&self, edit: &FlowEdit) -> Self {
    let mut flow = self.clone();
    flow.may_replay = edit.may_replay;
    for step in &mut flow.steps {
      step.note = edit
        .notes
        .get(&step.number)
        .filter(|note| !note.trim().is_empty())
        .cloned();
    }
    let left_out = |step: &FlowStep| edit.left_out.contains(&step.number);
    let first = flow.steps.iter().position(|step| !left_out(step)).unwrap_or(0);
    let led_to = flow.steps[..first].iter().rev().find_map(|step| step.after.as_ref());
    if let Some(after) = led_to
      && address(&after.url) != address(&flow.url)
    {
      // It starts where the steps before it had led, which the saved state is not of.
      flow.url.clone_from(&after.url);
      flow.has_start_state = false;
    }
    flow.steps.retain(|step| !left_out(step));
    if !edit.left_out.is_empty()
      && let Some(ref mut proof) = flow.proof
    {
      // Numbers of steps as recorded mean nothing any more.
      proof.enough.clear();
    }
    for (index, step) in flow.steps.iter_mut().enumerate() {
      step.number = u32::try_from(index + 1).unwrap_or(u32::MAX);
    }
    flow
  }

  /// The recorded flow with a person's changes beside it, for going on editing.
  #[must_use]
  pub fn view_with(&self, edit: &FlowEdit) -> FlowView {
    let mut view = self.view();
    view.left_out.clone_from(&edit.left_out);
    view.may_replay = edit.may_replay;
    for step in &mut view.steps {
      step.note = edit.notes.get(&step.number).cloned();
    }
    view
  }

  #[must_use]
  pub fn view(&self) -> FlowView {
    FlowView {
      left_out: Vec::new(),
      proof: self.proof.clone(),
      may_replay: self.may_replay,
      local: self.stays_local(),
      steps: self
        .steps
        .iter()
        .map(|step| StepView {
          number: step.number,
          label: step.label(),
          note: step.note.clone(),
          problem: step.after.as_ref().and_then(|after| problems(after).into_iter().next()),
        })
        .collect(),
    }
  }

  /// The step the flow is about: the last one with a note, else the first where something failed,
  /// else the last.
  #[must_use]
  pub fn subject(&self) -> u32 {
    let noted = self.steps.iter().rev().find(|step| step.note.is_some());
    let failed = || {
      let mut steps = self.steps.iter();
      steps.find(|step| step.after.as_ref().is_some_and(|after| !problems(after).is_empty()))
    };
    noted
      .or_else(failed)
      .or_else(|| self.steps.last())
      .map_or(0, |step| step.number)
  }

  /// A test that does the flow. Secrets are read from the environment.
  #[must_use]
  pub fn code(&self, title: &str) -> String {
    let opening = RecordedAction::on_first_page(Action::Navigate { url: self.url.clone() });
    let opens = matches!(
      self.steps.first().map(|step| &step.action.action),
      Some(Action::Navigate { .. })
    );
    let actions: Vec<RecordedAction> = (!opens)
      .then_some(opening)
      .into_iter()
      .chain(self.steps.iter().map(|step| step.action.clone()))
      .collect();
    ferridriver_codegen::emitter::render(&TypeScriptTestEmitter::new(title), &actions)
  }
}

/// Failed requests and errors of a step, a line each.
pub(crate) fn problems(outcome: &StepOutcome) -> Vec<String> {
  let failed = outcome.problems.failed_requests.iter().map(|request| {
    let status = if request.status == 0 {
      request.failure_text.clone().unwrap_or_else(|| "failed".to_owned())
    } else {
      request.status.to_string()
    };
    format!("{} {}: {status}", request.method, address(&request.url))
  });
  let raised = outcome.problems.console_errors.iter().map(|error| error.text.clone());
  failed.chain(raised).collect()
}

/// Stands in a page's text for what a secret field holds.
const HIDDEN: &str = "<secret>";

/// What the secret fields of a frame hold, complete or still being typed.
const SECRETS_JS: &str = "(() => {
  const held = [];
  const visit = root => {
    for (const el of root.querySelectorAll('*')) {
      if (el.shadowRoot) visit(el.shadowRoot);
      if (el.localName !== 'input' && el.localName !== 'textarea') continue;
      const asked = (el.getAttribute('autocomplete') ?? '').toLowerCase().split(/\\s+/);
      const secret = el.type === 'password' || asked.some(token =>
        ['current-password', 'new-password', 'one-time-code', 'cc-number', 'cc-csc'].includes(token));
      if (secret && el.value) held.push(el.value);
    }
  };
  visit(document);
  return held;
})()";

/// The text of a page a step is compared by: its accessibility tree, without what its secret
/// fields hold. Empty if that cannot be told, rather than risk showing it.
pub(crate) async fn page_text(page: &Arc<Page>) -> String {
  let Ok(before) = held_secrets(page).await else {
    return String::new();
  };
  let Ok(mut text) = page.aria_snapshot().timeout(STEP_TIMEOUT_MS).await else {
    return String::new();
  };
  // The person may have typed on while the page was read.
  let Ok(after) = held_secrets(page).await else {
    return String::new();
  };
  let mut secrets: Vec<String> = before.into_iter().chain(after).collect();
  secrets.sort_unstable_by_key(|secret| std::cmp::Reverse(secret.len()));
  for secret in secrets {
    text = hide(&text, &secret);
  }
  if text.len() > MAX_TEXT {
    let end = (0..=MAX_TEXT).rev().find(|&at| text.is_char_boundary(at)).unwrap_or(0);
    text.truncate(end);
  }
  text
}

async fn held_secrets(page: &Arc<Page>) -> Result<Vec<String>> {
  let world = PrivateWorld::of(page).await?;
  let main = page.main_frame();
  let mut held = Vec::new();
  for frame in page.frames() {
    let id = (frame.id() != main.id()).then(|| &**frame.id());
    if let Some(values) = world.evaluate(id, SECRETS_JS).await? {
      held.extend(serde_json::from_value::<Vec<String>>(values)?);
    }
  }
  Ok(held)
}

/// `text` without `secret`, as it stands or as the tree quotes it.
fn hide(text: &str, secret: &str) -> String {
  let quoted = serde_json::to_string(secret).unwrap_or_default();
  let inner = quoted.trim_matches('"');
  text.replace(secret, HIDDEN).replace(inner, HIDDEN)
}

/// Take every trace of the secrets typed out of what is kept of a step.
pub(crate) fn hide_secrets(outcome: &mut StepOutcome, secrets: &FxHashMap<String, String>) {
  for secret in secrets.values().filter(|secret| !secret.is_empty()) {
    let texts = outcome
      .changes
      .iter_mut()
      .chain([&mut outcome.text, &mut outcome.url])
      .chain(
        outcome
          .problems
          .failed_requests
          .iter_mut()
          .map(|request| &mut request.url),
      )
      .chain(outcome.problems.console_errors.iter_mut().map(|error| &mut error.text));
    for text in texts {
      if text.contains(secret.as_str()) {
        *text = hide(text, secret);
      }
    }
  }
}

/// Lines that are in one text and not in the other, in order.
pub(crate) fn changed_lines(before: &str, after: &str) -> Vec<String> {
  let count = |text: &str| {
    let mut lines: FxHashMap<String, i64> = FxHashMap::default();
    for line in text.lines() {
      *lines.entry(line.trim().to_owned()).or_default() += 1;
    }
    lines
  };
  let (mut had, mut has) = (count(before), count(after));
  let only = |text: &str, other: &mut FxHashMap<String, i64>, sign: char| {
    let mut found = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
      match other.get_mut(line) {
        Some(left) if *left > 0 => *left -= 1,
        _ => found.push(format!("{sign} {}", line.strip_prefix("- ").unwrap_or(line))),
      }
    }
    found
  };
  let mut changes = only(before, &mut has, '-');
  changes.extend(only(after, &mut had, '+'));
  changes.truncate(MAX_CHANGES);
  changes
}

/// What tells a repeated step from the recorded one, `None` if they are alike.
pub(crate) fn difference(step: u32, recorded: &StepOutcome, now: &StepOutcome) -> Option<StepDifference> {
  let differs = |kind, recorded: String, now: String| {
    (recorded != now).then_some(StepDifference {
      step,
      kind,
      recorded,
      now,
    })
  };
  differs(DifferenceKind::Url, address(&recorded.url), address(&now.url))
    .or_else(|| differs(DifferenceKind::Requests, requests(recorded), requests(now)))
    .or_else(|| differs(DifferenceKind::Errors, errors(recorded), errors(now)))
    .or_else(|| {
      let changes = changed_lines(&recorded.text, &now.text);
      if changes.is_empty() {
        return None;
      }
      let part = |sign: &str| {
        let lines = changes.iter().filter_map(|line| line.strip_prefix(sign));
        lines.map(str::trim).collect::<Vec<_>>().join("\n")
      };
      Some(StepDifference {
        step,
        kind: DifferenceKind::Content,
        recorded: part("-"),
        now: part("+"),
      })
    })
}

/// An address without what differs from one visit to the next.
fn address(url: &str) -> String {
  url::Url::parse(url).map_or_else(
    |_| url.to_owned(),
    |mut url| {
      url.set_query(None);
      url.set_fragment(None);
      url.to_string()
    },
  )
}

fn requests(outcome: &StepOutcome) -> String {
  let failed = &outcome.problems.failed_requests;
  let lines = failed
    .iter()
    .map(|request| format!("{} {} {}", request.method, address(&request.url), request.status));
  lines.collect::<Vec<_>>().join("\n")
}

fn errors(outcome: &StepOutcome) -> String {
  let raised = &outcome.problems.console_errors;
  raised
    .iter()
    .map(|error| error.text.clone())
    .collect::<Vec<_>>()
    .join("\n")
}

/// The pages of a flow being done again, by the names the recording gave them.
struct Pages(FxHashMap<String, Arc<Page>>);

/// Do the steps of a flow in the document `page` shows, as far as they go.
pub(crate) async fn redo(page: &Arc<Page>, flow: &Flow, secrets: &FxHashMap<String, String>) -> Result<()> {
  let mut pages = Pages(FxHashMap::default());
  if let Some(first) = flow.steps.first() {
    pages.0.insert(first.action.page.clone(), Arc::clone(page));
  }
  for step in &flow.steps {
    if !matches!(step.action.action, Action::Navigate { .. }) {
      pages.act(&step.action, secrets).await?;
    }
  }
  Ok(())
}

/// A browser to do flows again in without touching what the person sees or their session.
pub(crate) struct Ground {
  browser: Browser,
  own: bool,
  state: Arc<StorageState>,
  secrets: FxHashMap<String, String>,
  viewport: ViewportOption,
}

impl Ground {
  /// Prepare for `flow`, recorded on `page`. A visible browser is given a hidden one of its kind,
  /// so that no window opens over what the person is doing.
  pub(crate) async fn prepare(page: &Arc<Page>, flow: &Flow) -> Result<Self> {
    let context = page
      .context()
      .ok_or_else(|| FerriError::backend("the page has no browser context"))?;
    let shown = context
      .browser()
      .ok_or_else(|| FerriError::backend("the page's browser is gone"))?;
    let kit = super::recording::kit(&flow.id);
    let state = match kit.start_state.filter(|_| flow.has_start_state) {
      Some(state) => state,
      // Recorded after the fact: the session as it is now is the closest there is.
      None => Arc::new(context.storage_state().indexed_db(true).await?),
    };
    let hidden = if shown.is_headless() {
      None
    } else {
      let launched = shown
        .browser_type()
        .launch()
        .options(LaunchOptions {
          headless: Some(true),
          ..LaunchOptions::default()
        })
        .await;
      launched
        .map_err(|error| tracing::debug!(%error, "no hidden browser of this kind; using the visible one"))
        .ok()
    };
    #[expect(clippy::cast_possible_truncation, reason = "pixels of a screen")]
    let (width, height) = (flow.viewport_width as i64, flow.viewport_height as i64);
    Ok(Self {
      own: hidden.is_some(),
      browser: hidden.unwrap_or_else(|| shown.clone()),
      state,
      secrets: kit.secrets,
      viewport: if width > 0 && height > 0 {
        ViewportOption::Size { width, height }
      } else {
        ViewportOption::Default
      },
    })
  }

  /// Run `act` on a page of a fresh session that starts as the flow did.
  async fn on_fresh_page<T>(
    &self,
    act: impl AsyncFnOnce(&Arc<Page>, &FxHashMap<String, String>) -> Result<T>,
  ) -> Result<T> {
    let options = BrowserContextOptions {
      storage_state: Some(StorageStateInput::Inline(serde_json::to_value(&*self.state)?)),
      viewport: self.viewport.clone(),
      ..BrowserContextOptions::default()
    };
    let page = self.browser.new_page_in_own_context(options).await?;
    let done = act(&page, &self.secrets).await;
    if let Some(context) = page.context()
      && let Err(error) = context.close().await
    {
      tracing::debug!(%error, "cannot close the page a flow was done again in");
    }
    done
  }

  /// Do the whole flow again.
  pub(crate) async fn replay(&self, flow: &Flow) -> Result<FlowReplay> {
    self
      .on_fresh_page(async |page, secrets| replay(page, flow, usize::MAX, secrets, true).await)
      .await
  }

  /// Find out whether the flow goes wrong again by itself, and with how few of its steps.
  pub(crate) async fn prove(&self, flow: &Flow) -> Result<FlowProof> {
    let replayed = self.replay(flow).await?;
    let Some(symptom) = Symptom::of(flow) else {
      return Ok(FlowProof {
        happens_again: replayed.first_difference.is_none(),
        first_difference: replayed.first_difference,
        ..FlowProof::default()
      });
    };
    let all: Vec<u32> = flow.steps.iter().map(|step| step.number).collect();
    let until = tokio::time::Instant::now() + SHRINK;
    if !self.shows(flow, &all, &symptom).await {
      return Ok(FlowProof {
        first_difference: replayed.first_difference,
        ..FlowProof::default()
      });
    }
    let mut needed: Vec<u32> = all.iter().copied().filter(|number| *number <= symptom.step).collect();
    let mut size = needed.len() / 2;
    while size > 0 {
      // From the end: later steps depend on earlier ones more often than the other way round.
      let mut end = needed.len().saturating_sub(1);
      while end > 0 && tokio::time::Instant::now() < until {
        let start = end.saturating_sub(size);
        let without: Vec<u32> = [&needed[..start], &needed[end..]].concat();
        if self.shows(flow, &without, &symptom).await {
          needed = without;
        }
        end = start;
      }
      size /= 2;
    }
    Ok(FlowProof {
      happens_again: true,
      enough: if needed.len() < all.len() { needed } else { Vec::new() },
      first_difference: None,
    })
  }

  /// Whether doing only `steps` shows the symptom.
  async fn shows(&self, flow: &Flow, steps: &[u32], symptom: &Symptom) -> bool {
    let shown = self.on_fresh_page(async |page, secrets| {
      let some = Flow {
        url: flow.url.clone(),
        steps: flow
          .steps
          .iter()
          .filter(|step| steps.contains(&step.number))
          .cloned()
          .collect(),
        ..Flow::default()
      };
      symptom.appears(page, &some, secrets).await
    });
    Box::pin(shown).await.unwrap_or(false)
  }

  pub(crate) async fn leave(self) {
    if self.own
      && let Err(error) = self.browser.close().await
    {
      tracing::debug!(%error, "the hidden browser did not close");
    }
  }
}

/// Longest the search for fewer steps goes on.
const SHRINK: Duration = Duration::from_secs(25);

/// Longest wait for a symptom that may not come.
const SYMPTOM: Duration = Duration::from_millis(1500);

/// What went wrong in a flow, as far as the page shows it.
struct Symptom {
  step: u32,
  /// Lines the page got with the step.
  lines: Vec<String>,
  /// Requests that failed and errors raised in it.
  problems: Vec<String>,
}

impl Symptom {
  fn of(flow: &Flow) -> Option<Self> {
    let mut symptom = Self {
      step: 0,
      lines: Vec::new(),
      problems: Vec::new(),
    };
    for step in &flow.steps {
      let failed = step.after.as_ref().map_or_default(problems);
      if !failed.is_empty() {
        symptom.step = step.number;
      }
      symptom.problems.extend(failed);
    }
    // Without a failure, or a note that says otherwise, it is what the page made of the last step.
    let subject = flow.steps.iter().find(|step| step.number == flow.subject())?;
    if (symptom.problems.is_empty() || subject.note.is_some())
      && let Some(ref after) = subject.after
    {
      let added = after.changes.iter().filter_map(|line| line.strip_prefix("+ "));
      symptom.lines = added.map(str::to_owned).collect();
      symptom.step = symptom.step.max(subject.number);
    }
    (symptom.step > 0 && !(symptom.lines.is_empty() && symptom.problems.is_empty())).then_some(symptom)
  }

  async fn appears(&self, page: &Arc<Page>, flow: &Flow, secrets: &FxHashMap<String, String>) -> Result<bool> {
    let since = super::now_ms();
    page.goto(&flow.url).await?;
    redo(page, flow, secrets).await?;
    let until = tokio::time::Instant::now() + SYMPTOM;
    loop {
      let mut now = look(page, since).await;
      hide_secrets(&mut now, secrets);
      let failing = problems(&now);
      let text = now.text.as_str();
      let there = self.problems.iter().all(|problem| failing.contains(problem))
        && self.lines.iter().all(|line| {
          let mut lines = text.lines().map(str::trim);
          lines.any(|own| own.strip_prefix("- ").unwrap_or(own) == line)
        });
      if there || tokio::time::Instant::now() >= until {
        return Ok(there);
      }
      tokio::time::sleep(SETTLE_POLL).await;
    }
  }
}

/// Do a flow on `page`, up to and including step `last`, and compare as it goes. Stops at the
/// first step that goes differently, unless `to_the_end`.
///
/// `secrets` are the values of the names in [`Flow::secrets`].
///
/// # Errors
///
/// Returns an error if the start page cannot be opened. An action that fails is a difference.
pub(crate) async fn replay(
  page: &Arc<Page>,
  flow: &Flow,
  last: usize,
  secrets: &FxHashMap<String, String>,
  to_the_end: bool,
) -> Result<FlowReplay> {
  let mut pages = Pages(FxHashMap::default());
  pages
    .0
    .insert(ferridriver_codegen::FIRST_PAGE.to_owned(), Arc::clone(page));
  let opens = matches!(
    flow.steps.first().map(|step| &step.action.action),
    Some(Action::Navigate { .. })
  );
  if !opens {
    page.goto(&flow.url).await?;
  }
  let mut report = FlowReplay {
    at_ms: super::now_ms(),
    ..FlowReplay::default()
  };
  let recorded: Vec<String> = flow
    .steps
    .iter()
    .filter_map(|step| step.after.as_ref())
    .flat_map(problems)
    .collect();
  for step in flow.steps.iter().take(last) {
    let since = super::now_ms();
    let outcome = match pages.act(&step.action, secrets).await {
      Ok(acted) => {
        let mut now = match step.after {
          Some(ref after) => settle(&acted, after, since, secrets).await,
          None => look(&acted, since).await,
        };
        hide_secrets(&mut now, secrets);
        Some(now)
      },
      Err(error) => {
        report.first_difference.get_or_insert_with(|| StepDifference {
          step: step.number,
          kind: DifferenceKind::Action,
          recorded: step.label(),
          now: error.to_string(),
        });
        break;
      },
    };
    report.steps_run = step.number;
    for problem in outcome.iter().flat_map(problems) {
      let seen = if recorded.contains(&problem) {
        &mut report.same_problems
      } else {
        &mut report.new_problems
      };
      if !seen.contains(&problem) {
        seen.push(problem);
      }
    }
    if report.first_difference.is_none()
      && let (Some(after), Some(now)) = (&step.after, &outcome)
    {
      report.first_difference = difference(step.number, after, now);
    }
    if report.first_difference.is_some() && !to_the_end {
      break;
    }
  }
  Ok(report)
}

/// Wait for the page to become what it was after the step, and answer what it did become.
async fn settle(
  page: &Arc<Page>,
  recorded: &StepOutcome,
  since: u64,
  secrets: &FxHashMap<String, String>,
) -> StepOutcome {
  let deadline = tokio::time::Instant::now() + SETTLE;
  loop {
    let mut now = look(page, since).await;
    hide_secrets(&mut now, secrets);
    if difference(0, recorded, &now).is_none() || tokio::time::Instant::now() >= deadline {
      return now;
    }
    tokio::time::sleep(SETTLE_POLL).await;
  }
}

/// What the page is like now, with the problems since `since`.
pub(crate) async fn look(page: &Arc<Page>, since: u64) -> StepOutcome {
  let window = super::now_ms().saturating_sub(since).max(1);
  StepOutcome {
    problems: super::resolver::collect_causal_context(page, window).await,
    text: page_text(page).await,
    url: page.url(),
    changes: Vec::new(),
  }
}

impl Pages {
  /// Do one action and answer the page it was done on.
  async fn act(&mut self, recorded: &RecordedAction, secrets: &FxHashMap<String, String>) -> Result<Arc<Page>> {
    let page = self
      .0
      .get(&recorded.page)
      .cloned()
      .ok_or_else(|| FerriError::backend(format!("the window `{}` did not open", recorded.page)))?;
    let acted = Box::pin(perform(&page, &recorded.action, secrets));
    if let Some(ref alias) = recorded.popup {
      let (popup, ()) = page.expect_popup(|| acted).await?;
      self.0.insert(alias.clone(), popup);
    } else {
      acted.await?;
    }
    // A page that never finishes loading may still show what the step led to.
    let _ = page.wait_for_load_state(None).timeout(STEP_TIMEOUT_MS).await;
    Ok(page)
  }
}

async fn perform(page: &Arc<Page>, action: &Action, secrets: &FxHashMap<String, String>) -> Result<()> {
  let at = |selector: &str| page.locator(selector);
  let value_of = |value: &Option<String>, secret: &Option<String>| match secret {
    Some(name) => secrets
      .get(name)
      .cloned()
      .ok_or_else(|| FerriError::invalid_argument("secrets", format!("the value of {name} is not known here"))),
    None => Ok(value.clone().unwrap_or_default()),
  };
  match action {
    Action::Navigate { url } => page.goto(url).await.map(|_| ()),
    Action::Click { selector, options, .. } => {
      let mut click = at(selector).click().timeout(STEP_TIMEOUT_MS);
      click = match options.button.as_deref() {
        Some("middle") => click.button(MouseButton::Middle),
        Some("right") => click.button(MouseButton::Right),
        _ => click,
      };
      if !options.modifiers.is_empty() {
        let held = options.modifiers.iter().filter_map(|name| Modifier::parse(name));
        click = click.modifiers(held.collect::<Vec<_>>());
      }
      if let Some(at) = options.position {
        #[expect(clippy::cast_precision_loss, reason = "pixels of a screen")]
        let point = Point {
          x: at.x as f64,
          y: at.y as f64,
        };
        click = click.position(point);
      }
      if let Some(count) = options.click_count {
        click = click.click_count(count);
      }
      click.await
    },
    Action::Dblclick { selector, .. } => at(selector).dblclick().timeout(STEP_TIMEOUT_MS).await,
    Action::Hover { selector, .. } => at(selector).hover().timeout(STEP_TIMEOUT_MS).await,
    Action::Fill {
      selector,
      value,
      secret,
      ..
    } => {
      at(selector)
        .fill(&value_of(value, secret)?)
        .timeout(STEP_TIMEOUT_MS)
        .await
    },
    Action::Press { selector, key, .. } => at(selector).press(key).timeout(STEP_TIMEOUT_MS).await,
    Action::Select { selector, values, .. } => {
      let values = values.iter().map(SelectOptionValue::by_value).collect::<Vec<_>>();
      at(selector)
        .select_option(values)
        .timeout(STEP_TIMEOUT_MS)
        .await
        .map(|_| ())
    },
    Action::Check { selector, .. } => at(selector).check().timeout(STEP_TIMEOUT_MS).await,
    Action::Uncheck { selector, .. } => at(selector).uncheck().timeout(STEP_TIMEOUT_MS).await,
    Action::Upload { files, .. } => Err(FerriError::unsupported(format!(
      "the page only tells the names of uploaded files ({}), so the upload cannot be repeated",
      files.join(", ")
    ))),
    // What a step left behind is compared as a whole, which covers the assertions.
    Action::AssertVisible { .. }
    | Action::AssertText { .. }
    | Action::AssertValue { .. }
    | Action::AssertChecked { .. }
    | Action::AssertUrl { .. }
    | Action::AssertTitle { .. } => Ok(()),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::types::CausalConsoleError;

  fn outcome(url: &str, text: &str) -> StepOutcome {
    StepOutcome {
      url: url.to_owned(),
      text: text.to_owned(),
      ..StepOutcome::default()
    }
  }

  fn step(number: u32, url: &str) -> FlowStep {
    FlowStep {
      number,
      action: RecordedAction::on_first_page(Action::Navigate { url: url.to_owned() }),
      at_ms: 0,
      note: None,
      image_uri: None,
      after: Some(outcome(url, "")),
    }
  }

  #[test]
  fn only_this_machine_and_its_network_are_local() {
    for url in [
      "http://localhost:3000/a",
      "http://app.localhost/",
      "http://127.0.0.1:8080",
      "http://192.168.1.20/",
      "http://[::1]:3000/",
      "about:blank",
    ] {
      assert!(is_local(url), "{url}");
    }
    for url in [
      "https://example.com/",
      "http://localhost.example.com/",
      "http://8.8.8.8/",
      "http://notlocalhost/",
      "not a url",
    ] {
      assert!(!is_local(url), "{url}");
    }
  }

  #[test]
  fn a_flow_that_leaves_the_machine_once_is_not_local() {
    let flow = |second: &str| Flow {
      url: "http://localhost:3000/".into(),
      steps: vec![step(1, "http://localhost:3000/cart"), step(2, second)],
      ..Flow::default()
    };
    assert!(flow("http://localhost:3000/done").stays_local());
    assert!(!flow("https://pay.example.com/").stays_local());
  }

  #[test]
  fn the_first_thing_that_differs_is_told() {
    let recorded = outcome("http://localhost/cart?id=1", "- heading \"Cart\"\n- button \"Pay\"");
    assert_eq!(difference(1, &recorded, &recorded), None);
    let other_visit = outcome("http://localhost/cart?id=2#top", &recorded.text);
    assert_eq!(
      difference(1, &recorded, &other_visit),
      None,
      "an id in the query is not a difference"
    );
    let elsewhere = outcome("http://localhost/login", "- heading \"Sign in\"");
    assert_eq!(difference(3, &recorded, &elsewhere).unwrap().kind, DifferenceKind::Url);
    let changed = outcome(&recorded.url, "- heading \"Cart\"\n- button \"Pay now\"");
    let found = difference(2, &recorded, &changed).unwrap();
    assert_eq!((found.step, found.kind), (2, DifferenceKind::Content));
    assert_eq!(
      (found.recorded.as_str(), found.now.as_str()),
      ("button \"Pay\"", "button \"Pay now\"")
    );
  }

  #[test]
  fn a_secret_is_nowhere_in_what_is_kept() {
    let mut kept = outcome(
      "http://localhost/?token=pa%22ss\"w",
      "- textbox: \"pa\\\"ss\"\n- text: pa\"ss",
    );
    kept.changes = vec!["+ text: pa\"ss".into()];
    let secrets = [("PASSWORD".to_owned(), "pa\"ss".to_owned())].into_iter().collect();
    hide_secrets(&mut kept, &secrets);
    let kept = format!("{} {:?}", kept.text, kept.changes);
    assert!(!kept.contains("ss\""), "{kept}");
    assert_eq!(kept.matches(HIDDEN).count(), 3, "{kept}");
  }

  #[test]
  fn every_failure_of_a_flow_is_part_of_what_went_wrong() {
    let mut flow = Flow {
      steps: (1..=3).map(|n| step(n, "http://localhost/")).collect(),
      ..Flow::default()
    };
    let error = |text: &str| CausalConsoleError {
      kind: "pageerror".into(),
      text: text.into(),
      url: None,
      line: None,
    };
    for (index, text) in [(0, "no price"), (1, "not paid")] {
      let after = flow.steps[index].after.as_mut().unwrap();
      after.problems.console_errors.push(error(text));
    }
    flow.steps[2].after.as_mut().unwrap().changes = vec!["+ paragraph: Thanks".into(), "- paragraph: Paying".into()];
    let symptom = Symptom::of(&flow).unwrap();
    assert_eq!((symptom.step, symptom.lines.len()), (2, 0));
    assert_eq!(symptom.problems, ["no price", "not paid"]);
    flow.steps[2].note = Some("It was not paid".into());
    let symptom = Symptom::of(&flow).unwrap();
    assert_eq!((symptom.step, symptom.lines), (3, vec!["paragraph: Thanks".to_owned()]));
  }

  #[test]
  fn changed_lines_count_repeats() {
    assert_eq!(changed_lines("- a\n- a", "- a"), ["- a"]);
    assert_eq!(changed_lines("- a", "- a\n- b"), ["+ b"]);
    assert_eq!(changed_lines("- a\n- b", "- b\n- a"), [] as [&str; 0]);
  }

  #[test]
  fn a_trimmed_flow_starts_where_the_steps_left_out_led() {
    let mut flow = Flow {
      url: "http://localhost/a".into(),
      steps: (1..=4).map(|n| step(n, &format!("http://localhost/{n}"))).collect(),
      has_start_state: true,
      ..Flow::default()
    };
    let edit = FlowEdit {
      left_out: vec![1, 4],
      may_replay: false,
      notes: [(3, "wrong total".to_owned()), (4, "gone".to_owned())]
        .into_iter()
        .collect(),
    };
    flow = flow.edited(&edit);
    assert_eq!(flow.subject(), 2, "the step with the note, by its new number");
    assert_eq!(flow.steps[1].note.as_deref(), Some("wrong total"));
    assert_eq!(flow.url, "http://localhost/1");
    assert!(!flow.has_start_state, "the saved state is of the old start");
    assert_eq!(flow.steps.iter().map(|step| step.number).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(flow.steps[0].after.as_ref().unwrap().url, "http://localhost/2");
  }

  #[test]
  fn steps_read_as_a_person_would_say_them() {
    let click = Action::Click {
      selector: "internal:role=button".into(),
      locator: "getByRole('button', { name: 'Pay now' })".into(),
      options: ferridriver_codegen::ClickOptions::default(),
    };
    assert_eq!(describe(&click), "Click \"Pay now\"");
    let secret = Action::Fill {
      selector: "x".into(),
      locator: "getByLabel('Password')".into(),
      value: None,
      secret: Some("PASSWORD".into()),
    };
    assert_eq!(describe(&secret), "Type the secret PASSWORD into \"Password\"");
  }
}
