//! Conditions such as `skip = "webkit"` accepts.

use super::args::lit_str_spanned;

/// When a `skip` / `slow` / `fixme` / `fail` annotation applies: a bare
/// `skip` always, `skip = "firefox"` (or `"firefox | reason"`) only under
/// that condition.
pub(super) enum Condition {
  Always,
  When { condition: String, reason: Option<String> },
}

/// Every condition the runner evaluates (`evaluate_condition` in
/// `ferridriver-test`), besides `env:NAME`. One it does not know never
/// holds, so the annotation would silently do nothing.
const CONDITIONS: &[&str] = &[
  "chromium",
  "chrome",
  "firefox",
  "webkit",
  "safari",
  "ladybird",
  "lightpanda",
  "msedge",
  "chrome-beta",
  "chrome-canary",
  "linux",
  "macos",
  "darwin",
  "windows",
  "win32",
  "headed",
  "headless",
  "mobile",
  "touch",
  "dark",
  "light",
  "offline",
  "bypass-csp",
  "ci",
  "debug",
];

impl Condition {
  /// `attribute = "condition"` or `attribute = "condition | reason"`.
  pub(super) fn parse(nv: &syn::MetaNameValue, attribute: &str) -> syn::Result<Self> {
    let (text, span) = lit_str_spanned(nv)?;
    let (condition, reason) = match text.split_once('|') {
      Some((condition, reason)) => (condition.trim(), Some(reason.trim().to_string())),
      None => (text.trim(), None),
    };
    let unknown = condition
      .split('+')
      .map(|part| part.trim().trim_start_matches('!').trim_start())
      .find(|part| {
        let variable = part.strip_prefix("env:").is_some_and(|name| !name.is_empty());
        !variable && !CONDITIONS.contains(part)
      });
    let Some(unknown) = unknown else {
      return Ok(Self::When {
        condition: condition.to_string(),
        reason,
      });
    };
    let reason = reason.as_deref().unwrap_or(condition);
    let always = if attribute == "skip" {
      format!("`#[ignore = \"{reason}\"]`")
    } else {
      format!("a bare `{attribute}`")
    };
    Err(syn::Error::new(
      span,
      format!(
        "unknown condition `{unknown}`: this `{attribute}` would never apply\n\
         help: put the condition first and the reason after it, `{attribute} = \"ci | {reason}\"`, \
         or use {always} to apply it always\n\
         conditions: {}, env:NAME; `!` negates and `+` joins",
        CONDITIONS.join(", "),
      ),
    ))
  }
}
