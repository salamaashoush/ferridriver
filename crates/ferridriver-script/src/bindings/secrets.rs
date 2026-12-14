//! `SecretsJs`: blind origin-scoped secret injection global (`secrets`).
//!
//! Exposes `secrets.fill(selector, name)`, `secrets.fillTotp(selector, name)`,
//! and `secrets.list()` inside scripts. Plaintext secret values and generated
//! TOTP codes never enter the JavaScript realm.

use std::sync::Arc;

use ferridriver::Page;
use ferridriver::secret_fill::{ScopedSecretStore, fill_secret, fill_totp};
use rquickjs::class::Trace;
use rquickjs::{Array, Ctx, JsLifetime, Object};

use crate::bindings::convert::throw_named;

#[derive(JsLifetime, Trace)]
#[rquickjs::class(rename = "Secrets")]
pub struct SecretsJs {
  #[qjs(skip_trace)]
  store: Arc<ScopedSecretStore>,
  #[qjs(skip_trace)]
  page: Option<Arc<Page>>,
}

impl SecretsJs {
  #[must_use]
  pub fn new(store: Arc<ScopedSecretStore>, page: Option<Arc<Page>>) -> Self {
    Self { store, page }
  }
}

#[rquickjs::methods]
impl SecretsJs {
  /// Blindly inject the configured secret `name` into the element matched by
  /// `selector` on the active page, enforcing both page-origin and
  /// same-origin frame checks. Never returns the plaintext secret value.
  ///
  /// # Errors
  ///
  /// Throws a JS `Error` when no page is bound, the secret is unknown, the
  /// current page or target frame origin is not permitted, or filling fails.
  #[qjs(rename = "fill")]
  pub async fn fill(&self, ctx: Ctx<'_>, selector: String, name: String) -> rquickjs::Result<()> {
    let Some(page) = self.page.as_ref() else {
      return Err(throw_named(
        &ctx,
        "Error",
        "secrets.fill requires an active page in the current session",
      ));
    };
    fill_secret(page, &selector, &name, &self.store)
      .await
      .map_err(|err| throw_named(&ctx, "Error", err.to_string()))
  }

  /// Blindly generate an RFC 6238 TOTP code from the secret named `name` and
  /// inject it into the element matched by `selector` on the active page,
  /// enforcing the exact same origin, same-origin frame, and input-type guards
  /// as `secrets.fill`, and auto-registering the generated code in the output
  /// redactor. Never returns the generated code to JavaScript.
  ///
  /// # Errors
  ///
  /// Throws a JS `Error` when no page is bound, the secret is missing or not a
  /// valid TOTP seed/`otpauth://totp/` URI, the origin/frame/input check fails,
  /// or filling fails.
  #[qjs(rename = "fillTotp")]
  pub async fn fill_totp(&self, ctx: Ctx<'_>, selector: String, name: String) -> rquickjs::Result<()> {
    let Some(page) = self.page.as_ref() else {
      return Err(throw_named(
        &ctx,
        "Error",
        "secrets.fillTotp requires an active page in the current session",
      ));
    };
    fill_totp(page, &selector, &name, &self.store)
      .await
      .map_err(|err| throw_named(&ctx, "Error", err.to_string()))
  }

  /// Return `{ name, origins }[]` for every configured scoped secret.
  /// Secret values are NEVER exposed.
  ///
  /// # Errors
  ///
  /// Fails only if `QuickJS` cannot allocate the returned array or objects.
  #[qjs(rename = "list")]
  pub fn list<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs extracts Ctx by value in #[methods] handlers"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Array<'js>> {
    let entries = self.store.list();
    let arr = Array::new(ctx.clone())?;
    for (idx, meta) in entries.into_iter().enumerate() {
      let obj = Object::new(ctx.clone())?;
      obj.set("name", meta.name)?;
      let origins = Array::new(ctx.clone())?;
      for (oi, origin) in meta.origins.into_iter().enumerate() {
        origins.set(oi, origin)?;
      }
      obj.set("origins", origins)?;
      arr.set(idx, obj)?;
    }
    Ok(arr)
  }
}

#[cfg(test)]
mod tests {
  use std::sync::Arc;

  use ferridriver::secret_fill::ScopedSecretStore;
  use serde_json::json;

  use crate::{
    ExtensionHost, InMemoryVars, Outcome, RunContext, RunOptions, ScriptCaps, ScriptEngine, ScriptEngineConfig,
  };

  #[tokio::test]
  async fn script_secrets_list_returns_metadata_only_and_redacts_values() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut store = ScopedSecretStore::new();
    store.insert(
      "APP_PASSWORD",
      "super-secret-value-42",
      vec!["https://app.example.com".to_owned(), "https://*.example.com".to_owned()],
    );
    let cfg = ScriptEngineConfig {
      scoped_secrets: Arc::new(store),
      ..ScriptEngineConfig::default()
    };
    let engine = ScriptEngine::new(cfg);
    let ctx = RunContext {
      vars: Arc::new(InMemoryVars::new()),
      script_root: tmp.path().to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: None,
      request: None,
      browser: None,
      extensions: Vec::new(),
      host: ExtensionHost::Mcp,
      caps: ScriptCaps::default(),
      session: Some("default:default".to_owned()),
    };

    let res = engine
      .run(
        r#"
          const items = secrets.list();
          console.log("echo super-secret-value-42");
          return { items, keys: Object.keys(items[0]) };
        "#,
        &[],
        RunOptions::default(),
        ctx,
      )
      .await;

    let Outcome::Ok { success } = res.outcome else {
      panic!("expected Ok outcome, got: {:?}", res.outcome);
    };
    assert_eq!(
      success.value,
      json!({
        "items": [{
          "name": "APP_PASSWORD",
          "origins": ["https://app.example.com", "https://*.example.com"]
        }],
        "keys": ["name", "origins"]
      })
    );
    let console_text: String = res.console.iter().map(|c| c.message.as_str()).collect();
    assert!(
      !console_text.contains("super-secret-value-42"),
      "scoped secret value must be redacted in console: {console_text}"
    );
    assert!(
      console_text.contains("<secret>APP_PASSWORD</secret>"),
      "expected redaction marker in console: {console_text}"
    );
  }

  #[tokio::test]
  async fn script_secrets_exposes_fill_totp_and_redacts_ephemeral_totp_codes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut store = ScopedSecretStore::new();
    store.insert(
      "MFA_SEED",
      "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
      vec!["https://auth.example.com".to_owned()],
    );
    let store = Arc::new(store);
    let cfg = ScriptEngineConfig {
      scoped_secrets: Arc::clone(&store),
      ..ScriptEngineConfig::default()
    };
    let engine = ScriptEngine::new(cfg);
    let ctx = RunContext {
      vars: Arc::new(InMemoryVars::new()),
      script_root: tmp.path().to_path_buf(),
      artifacts: None,
      page: None,
      browser_context: None,
      request: None,
      browser: None,
      extensions: Vec::new(),
      host: ExtensionHost::Mcp,
      caps: ScriptCaps::default(),
      session: Some("default:default".to_owned()),
    };

    // Simulate runtime TOTP code registration after engine creation.
    store.register_ephemeral_redaction("MFA_SEED_TOTP", "482910");

    let res = engine
      .run(
        r"
          const hasFillTotp = typeof secrets.fillTotp === 'function';
          let noPageErr = '';
          try {
            await secrets.fillTotp('#otp', 'MFA_SEED');
          } catch (e) {
            noPageErr = String(e.message || e);
          }
          console.log('leaked 482910');
          return { hasFillTotp, noPageErr };
        ",
        &[],
        RunOptions::default(),
        ctx,
      )
      .await;

    let Outcome::Ok { success } = res.outcome else {
      panic!("expected Ok outcome, got: {:?}", res.outcome);
    };
    assert_eq!(success.value["hasFillTotp"], json!(true));
    assert!(
      success.value["noPageErr"]
        .as_str()
        .is_some_and(|m| m.contains("active page")),
      "got: {:?}",
      success.value["noPageErr"]
    );
    let console_text: String = res.console.iter().map(|c| c.message.as_str()).collect();
    assert!(
      !console_text.contains("482910"),
      "ephemeral TOTP code must be dynamically redacted: {console_text}"
    );
    assert!(
      console_text.contains("<secret>MFA_SEED_TOTP</secret>"),
      "{console_text}"
    );
  }
}
