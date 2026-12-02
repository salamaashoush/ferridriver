//! Built-in step definitions for browser automation.
//!
//! All steps use cucumber expressions and operate on `BrowserWorld`.
//! They are registered via `#[given]`, `#[when]`, `#[then]` proc macros.

pub mod api;
pub mod assertion;
pub mod cookie;
pub mod dialog;
pub mod emulation;
pub mod file;
pub mod frame;
pub mod interaction;
pub mod javascript;
pub mod keyboard;
pub mod mouse;
pub mod navigation;
pub mod network;
pub mod screenshot;
pub mod storage;
pub mod variable;
pub mod wait;
pub mod window;

/// Stored in `BrowserWorld` typed state to track the currently active frame.
#[derive(Clone)]
pub(crate) struct ActiveFrame(pub(crate) ferridriver::frame::Frame);

/// The active frame for element targeting: the frame selected by
/// `I switch to frame "..."` when it belongs to the current page and is not
/// the main frame, otherwise the current page's live main frame.
pub(crate) fn target_frame(
  world: &crate::world::BrowserWorld,
) -> Result<ferridriver::frame::Frame, crate::step::StepError> {
  let page = world.page()?;
  if let Some(active) = world.get_state::<ActiveFrame>()
    && std::sync::Arc::ptr_eq(active.0.page_arc(), page)
    && !active.0.is_main_frame()
  {
    return Ok(active.0.clone());
  }
  Ok(page.main_frame())
}

/// The locator a step built from a SELECTOR resolves through.
///
/// Scopes to the active iframe when one was selected via `I switch to frame`,
/// and takes its strictness from the context's `strictSelectors` the same way
/// `page.click(sel)` does — false unless the context asked for it. Building a
/// plain `page.locator(sel)` would make every step strict instead, and a
/// feature saying `"p" should contain text ...` on a page with two paragraphs
/// would fail where Playwright passes.
pub(crate) fn selector_locator(
  world: &crate::world::BrowserWorld,
  selector: &str,
) -> Result<ferridriver::locator::Locator, crate::step::StepError> {
  let strict = world.page()?.strict_selectors();
  Ok(target_frame(world)?.locator(selector).strict(strict))
}

/// Resolve relative URLs against the run's base URL (published by the
/// test runner when a `webServer` fixture is configured). Absolute `http(s)`
/// and `data:` URLs pass through untouched. Shared by navigation and API
/// request steps so both address the same fixture server.
pub(crate) fn resolve_url(url: &str) -> String {
  if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("data:") {
    return url.to_string();
  }
  if let Some(base) = ferridriver_test::config::run_base_url() {
    let base = base.trim_end_matches('/');
    let path = url.strip_prefix('/').unwrap_or(url);
    return format!("{base}/{path}");
  }
  url.to_string()
}

/// An `{int}` a step uses as a count or an index. Cucumber's `{int}`
/// matches negative numbers, which would otherwise wrap to a huge count.
pub(crate) fn non_negative(n: i64, what: &str) -> Result<usize, crate::step::StepError> {
  usize::try_from(n).map_err(|_| crate::step::StepError::from(format!("{what} must be zero or more, got {n}")))
}

/// An `{int}` a step uses as a pixel coordinate or a wheel delta.
pub(crate) fn pixels(n: i64) -> Result<f64, crate::step::StepError> {
  i32::try_from(n)
    .map(f64::from)
    .map_err(|_| crate::step::StepError::from(format!("{n} is out of range for a pixel value")))
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;
  use std::sync::atomic::{AtomicUsize, Ordering};

  use crate::registry::StepRegistry;
  use crate::step::{DataTable, StepKind, StepLocation, StepRegistration};
  use crate::world::BrowserWorld;

  /// Synthesize concrete sample step strings (both optional-expanded and
  /// optional-omitted variants) from a built-in Cucumber expression.
  fn synthesize_samples(expr: &str) -> Vec<String> {
    let base = expr
      .replace("{string}", "\"sample\"")
      .replace("{int}", "2")
      .replace("{float}", "1.5")
      .replace("{word}", "sample");

    if base.contains("(s)") {
      vec![base.replace("(s)", "s"), base.replace("(s)", "")]
    } else {
      vec![base]
    }
  }

  fn is_builtin_step_file(file: &str) -> bool {
    file.contains("steps/") || file.contains("steps\\")
  }

  #[test]
  fn builtin_steps_compile_without_errors() {
    let total_inventory = inventory::iter::<StepRegistration>.into_iter().count();
    let builtin_inventory = inventory::iter::<StepRegistration>
      .into_iter()
      .filter(|r| is_builtin_step_file(r.file))
      .count();

    let registry = StepRegistry::build();
    assert_eq!(
      registry.steps().len(),
      total_inventory,
      "one or more registered steps failed to compile into StepRegistry"
    );
    assert!(
      builtin_inventory >= 120,
      "expected at least 120 built-in steps, found {builtin_inventory}"
    );
  }

  #[test]
  fn builtin_steps_have_zero_internal_ambiguity() {
    let registry = StepRegistry::build();

    let mut checked = 0_usize;
    for def in registry.steps() {
      if !is_builtin_step_file(&def.location.file) {
        continue;
      }
      // The `within N seconds, <inner step>` wrapper is a raw regex tested separately.
      if def.expression.starts_with("^within ") {
        continue;
      }

      for sample in synthesize_samples(&def.expression) {
        match registry.find_match(&sample) {
          Ok(matched) => {
            assert_eq!(
              matched.def.expression, def.expression,
              "sample {sample:?} synthesized from {:?} unexpectedly matched {:?}",
              def.expression, matched.def.expression
            );
          },
          Err(err) => {
            panic!(
              "built-in step {:?} ({}) failed single-match check with sample {sample:?}: {err}",
              def.expression, def.location
            );
          },
        }
        checked += 1;
      }
    }

    assert!(checked >= 120, "expected >= 120 synthesized samples, checked {checked}");

    // Test the `within` wrapper separately with real inner steps (singular and plural).
    for sample in [
      r#"within 1 second, variable "x" should equal "y""#,
      r#"within 5 seconds, "h1" should have text "Hello""#,
    ] {
      let matched = registry.find_match(sample).unwrap_or_else(|e| panic!("{sample}: {e}"));
      assert!(
        matched.def.expression.starts_with("^within "),
        "expected within wrapper for {sample:?}, got {:?}",
        matched.def.expression
      );
    }

    // Explicitly verify every new declarative Playwright step matches unambiguously.
    let declarative_samples = [
      r#"I should see "Welcome back""#,
      r#"I should not see "Loading...""#,
      r#"I click the "Submit" button"#,
      r#"I click the "Sign in" link"#,
      r#"I fill the "Email" field with "alice@example.com""#,
      "I wait for the page to load",
      r#"I wait for load state "networkidle""#,
      r#"I wait for URL to contain "/dashboard""#,
      r#"cookie "session" should exist"#,
      r#"cookie "session" should have value "abc123""#,
      r#"local storage "theme" should equal "dark""#,
      r#"session storage "token" should equal "xyz""#,
      r#"variable "username" should equal "Alice""#,
      r#"the URL should not be "https://example.com/login""#,
      r#"the URL should not contain "/login""#,
      r#"the page title should not be "Error""#,
      r#"the page title should not contain "404""#,
      r#"1 request to "/api/users" should have been made"#,
      r#"3 requests to "**/api/users" should have been made"#,
    ];
    for sample in declarative_samples {
      assert!(
        registry.find_match(sample).is_ok(),
        "declarative step failed to match uniquely: {sample:?} -> {:?}",
        registry.find_match(sample).err()
      );
    }
  }

  #[test]
  fn cookie_extract_domain_handles_ipv4_ipv6_and_rejects_invalid() {
    assert_eq!(
      super::cookie::extract_cookie_domain("http://127.0.0.1:47831/example.html").unwrap(),
      "127.0.0.1"
    );
    assert_eq!(
      super::cookie::extract_cookie_domain("https://user:pass@example.com:8443/path?a=1#frag").unwrap(),
      "example.com"
    );
    assert_eq!(
      super::cookie::extract_cookie_domain("http://[::1]:8080/path").unwrap(),
      "[::1]"
    );
    assert_eq!(
      super::cookie::extract_cookie_domain("https://[2001:db8::1]/").unwrap(),
      "[2001:db8::1]"
    );

    for bad in [
      "about:blank",
      "data:text/html,<h1>Hi</h1>",
      "file:///tmp/index.html",
      "",
      "http://",
      "http://:8080/path",
      "http://[::1",
      "http://[]/path",
      "http://[::1]extra/path",
    ] {
      assert!(
        super::cookie::extract_cookie_domain(bad).is_err(),
        "expected error for URL {bad:?}"
      );
    }
  }

  #[test]
  fn network_request_matcher_supports_substring_and_glob() {
    let sub = super::network::RequestMatcher::parse("/api/users").unwrap();
    assert!(sub.matches("http://127.0.0.1:47831/api/users"));
    assert!(sub.matches("https://app.test/v1/api/users?page=2"));
    assert!(!sub.matches("http://127.0.0.1:47831/api/posts"));

    let query_sub = super::network::RequestMatcher::parse("/api/users?page=1").unwrap();
    assert!(query_sub.matches("http://127.0.0.1:47831/api/users?page=1"));
    assert!(!query_sub.matches("http://127.0.0.1:47831/api/users?page=2"));

    let glob = super::network::RequestMatcher::parse("**/api/users").unwrap();
    assert!(glob.matches("http://127.0.0.1:47831/api/users"));
    assert!(glob.matches("https://app.test/v2/api/users"));
    assert!(!glob.matches("http://127.0.0.1:47831/api/users/123"));

    let single_star = super::network::RequestMatcher::parse("https://example.com/api/*").unwrap();
    assert!(single_star.matches("https://example.com/api/users"));
    assert!(!single_star.matches("https://example.com/api/users/1"));

    let brace = super::network::RequestMatcher::parse("**/api/{users,posts}").unwrap();
    assert!(brace.matches("https://example.com/api/users"));
    assert!(brace.matches("https://example.com/api/posts"));
    assert!(!brace.matches("https://example.com/api/comments"));
  }

  #[test]
  fn api_build_body_options_parses_json_once_or_falls_back_to_raw_bytes() {
    let json_opts = super::api::build_body_options(r#"{"name":"Alice"}"#);
    assert_eq!(json_opts.json_data, Some(serde_json::json!({"name": "Alice"})));
    assert!(json_opts.data.is_none());

    let raw_opts = super::api::build_body_options("plain text body");
    assert!(raw_opts.json_data.is_none());
    assert_eq!(raw_opts.data.as_deref(), Some(b"plain text body".as_slice()));
  }

  #[tokio::test]
  async fn within_seconds_preserves_world_vars_state_table_and_docstring() {
    #[derive(Clone)]
    struct CounterState(Arc<AtomicUsize>);

    let mut registry = StepRegistry::build();
    registry
      .register(
        StepKind::Then,
        "__test_within_stateful_check",
        Arc::new(|world, _params, table, docstring| {
          Box::pin(async move {
            let counter = world
              .get_state::<CounterState>()
              .ok_or_else(|| crate::step::StepError::from("typed state was wiped"))?
              .0
              .fetch_add(1, Ordering::SeqCst)
              + 1;
            if world.var("token") != Some("secret") {
              return Err(crate::step::StepError::from("world var was wiped"));
            }
            if table.map(DataTable::len) != Some(2) {
              return Err(crate::step::StepError::from("data table was lost"));
            }
            if docstring != Some("payload") {
              return Err(crate::step::StepError::from("docstring was lost"));
            }
            if counter < 2 {
              return Err(crate::step::StepError::from("not ready yet"));
            }
            world.set_var("done", "yes");
            Ok(())
          })
        }),
        StepLocation::new("steps/mod.rs", 1),
      )
      .unwrap();

    let registry = Arc::new(registry);
    let test_info = Arc::new(ferridriver_test::model::TestInfo::new_anonymous());
    let request = Arc::new(ferridriver::http_client::HttpClient::new(
      ferridriver::http_client::HttpClientOptions::default(),
    ));
    let mut world =
      BrowserWorld::without_browser(test_info, request, ferridriver_test::config::BrowserConfig::default());
    world.set_registry(Arc::clone(&registry));
    world.set_var("token", "secret");
    world.set_state(CounterState(Arc::new(AtomicUsize::new(0))));

    let matched = registry
      .find_match("within 2 seconds, __test_within_stateful_check")
      .unwrap();
    let table = DataTable::new(vec![vec!["a".into()], vec!["b".into()]]);
    (matched.def.handler)(&mut world, matched.params, Some(&table), Some("payload"))
      .await
      .unwrap();

    assert_eq!(world.var("done"), Some("yes"));
    assert_eq!(world.get_state::<CounterState>().unwrap().0.load(Ordering::SeqCst), 2);
  }

  #[tokio::test]
  async fn variable_should_equal_checks_match_mismatch_and_missing() {
    let registry = Arc::new(StepRegistry::build());
    let test_info = Arc::new(ferridriver_test::model::TestInfo::new_anonymous());
    let request = Arc::new(ferridriver::http_client::HttpClient::new(
      ferridriver::http_client::HttpClientOptions::default(),
    ));
    let mut world =
      BrowserWorld::without_browser(test_info, request, ferridriver_test::config::BrowserConfig::default());
    world.set_registry(Arc::clone(&registry));

    world.run_step(r#"I set variable "user" to "Alice""#).await.unwrap();
    world.run_step(r#"variable "user" should equal "Alice""#).await.unwrap();

    let mismatch = world
      .run_step(r#"variable "user" should equal "Bob""#)
      .await
      .unwrap_err();
    assert_eq!(mismatch.diff, Some(("Bob".to_string(), "Alice".to_string())));

    let missing = world.run_step(r#"variable "nope" should equal "x""#).await.unwrap_err();
    assert!(missing.message.contains("not set"), "got: {}", missing.message);
  }
}
