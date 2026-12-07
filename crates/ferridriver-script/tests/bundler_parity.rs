//! Bundler regression tests for Playwright 1.64–1.65 parity:
//! - Existing `.css`, `.less`, and `.scss` imports compile as empty modules,
//!   while importing a missing `.css` file fails cleanly (Playwright 1.65).
//! - ES2022 `useDefineForClassFields` class field initialization semantics
//!   (Playwright 1.65).
//! - Automatic JSX (`react/jsx-runtime`) compiles and runs cleanly in `.tsx`
//!   and `.jsx` files without requiring `import React` (Playwright 1.64).

use std::path::Path;
use std::sync::Arc;

use ferridriver_script::{
  ExtensionHost, InMemoryVars, RunContext, RunOptions, ScriptCaps, ScriptEngineConfig, Session,
  bundle_and_compile_named, eval_bundle,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn create_session(root: &Path) -> Result<(Session, RunContext), Box<dyn std::error::Error>> {
  let run_ctx = RunContext {
    vars: Arc::new(InMemoryVars::new()),
    script_root: root.to_path_buf(),
    artifacts: None,
    page: None,
    browser_context: None,
    request: None,
    browser: None,
    extensions: Vec::new(),
    host: ExtensionHost::Test,
    caps: ScriptCaps::default(),
    session: None,
  };
  let session = Session::create(ScriptEngineConfig::default(), &run_ctx).await?;
  Ok((session, run_ctx))
}

async fn read_global(
  session: &Session,
  run_ctx: &RunContext,
  name: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
  let run = session
    .execute(
      &format!("return globalThis.{name};"),
      &[],
      RunOptions::default(),
      run_ctx,
    )
    .await;
  match run.result.outcome {
    ferridriver_script::Outcome::Ok { success } => Ok(success.value),
    ferridriver_script::Outcome::Error { error } => Err(format!("reading global {name} failed: {error}").into()),
  }
}

#[tokio::test]
async fn stylesheet_imports_succeed_as_empty_modules_and_missing_css_fails_cleanly() -> TestResult {
  let dir = tempfile::tempdir()?;
  std::fs::write(dir.path().join("theme.css"), "body { color: rebeccapurple; }")?;
  std::fs::write(
    dir.path().join("vars.less"),
    "@accent: #123456; .btn { color: @accent; }",
  )?;
  std::fs::write(dir.path().join("layout.scss"), "$gap: 8px; .grid { gap: $gap; }")?;

  let entry = dir.path().join("styles.spec.ts");
  std::fs::write(
    &entry,
    r"
import './theme.css';
import './vars.less';
import './layout.scss';
import cssMod from './theme.css';
import * as lessNs from './vars.less';
import scssMod from './layout.scss';

(globalThis as any).__styleResult = {
  loaded: true,
  cssKeys: typeof cssMod === 'object' && cssMod !== null ? Object.keys(cssMod) : [],
  lessKeys: Object.keys(lessNs).filter((k) => k !== 'default'),
  scssKeys: typeof scssMod === 'object' && scssMod !== null ? Object.keys(scssMod) : [],
};
",
  )?;

  let bundle = bundle_and_compile_named(std::slice::from_ref(&entry), dir.path(), "styles.spec.ts").await?;

  let (session, run_ctx) = create_session(dir.path()).await?;
  eval_bundle(&session.vm_handle(), &bundle).await?;

  let result = read_global(&session, &run_ctx, "__styleResult").await?;
  assert_eq!(result["loaded"], true);
  assert_eq!(result["cssKeys"], serde_json::json!([]));
  assert_eq!(result["lessKeys"], serde_json::json!([]));
  assert_eq!(result["scssKeys"], serde_json::json!([]));

  // Missing CSS import must fail cleanly rather than silently succeeding.
  let missing_entry = dir.path().join("missing-style.spec.ts");
  std::fs::write(
    &missing_entry,
    "import './does-not-exist.css';\nexport const ok = true;\n",
  )?;
  let err = bundle_and_compile_named(
    std::slice::from_ref(&missing_entry),
    dir.path(),
    "missing-style.spec.ts",
  )
  .await
  .err()
  .ok_or("missing .css import must fail")?;
  assert!(
    err.message.contains("does-not-exist.css"),
    "expected error mentioning missing stylesheet, got: {}",
    err.message
  );
  Ok(())
}

#[tokio::test]
async fn es2022_use_define_for_class_fields_semantics_hold() -> TestResult {
  let dir = tempfile::tempdir()?;
  let entry = dir.path().join("class-fields.spec.ts");
  std::fs::write(
    &entry,
    r"
class Base {
  setterCalled = false;
  fromBaseCtor: string;

  constructor() {
    this.fromBaseCtor = 'base';
  }

  set field(v: string) {
    this.setterCalled = true;
    void v;
  }
}

class Derived extends Base {
  // Under ES2022 useDefineForClassFields: true, subclass fields use
  // [[DefineOwnProperty]], so they define own data properties instead of
  // invoking Base's setter, and uninitialized fields are defined as `undefined`.
  field = 'derived-own';
  fromBaseCtor: string | undefined;
  uninitialized: number | undefined;
}

const d = new Derived();
(globalThis as any).__classFieldsResult = {
  setterCalled: d.setterCalled,
  fieldValue: d.field,
  fieldOwn: Object.prototype.hasOwnProperty.call(d, 'field'),
  fromBaseCtorValue: d.fromBaseCtor,
  fromBaseCtorOwn: Object.prototype.hasOwnProperty.call(d, 'fromBaseCtor'),
  uninitializedOwn: Object.prototype.hasOwnProperty.call(d, 'uninitialized'),
  uninitializedValueIsUndefined: d.uninitialized === undefined,
};
",
  )?;

  let bundle = bundle_and_compile_named(std::slice::from_ref(&entry), dir.path(), "class-fields.spec.ts").await?;

  let (session, run_ctx) = create_session(dir.path()).await?;
  eval_bundle(&session.vm_handle(), &bundle).await?;

  let result = read_global(&session, &run_ctx, "__classFieldsResult").await?;
  assert_eq!(
    result["setterCalled"], false,
    "ES2022 [[DefineOwnProperty]] must not invoke base setter"
  );
  assert_eq!(result["fieldValue"], "derived-own");
  assert_eq!(result["fieldOwn"], true);
  assert!(
    result["fromBaseCtorValue"].is_null(),
    "uninitialized subclass field overwrites base property with undefined"
  );
  assert_eq!(result["fromBaseCtorOwn"], true);
  assert_eq!(result["uninitializedOwn"], true);
  assert_eq!(result["uninitializedValueIsUndefined"], true);
  Ok(())
}

#[tokio::test]
async fn automatic_jsx_runtime_compiles_tsx_and_jsx_without_react_import() -> TestResult {
  let dir = tempfile::tempdir()?;

  // Provide a minimal `react/jsx-runtime` in `node_modules` so automatic JSX
  // imports resolve and execute inside QuickJS.
  let react_dir = dir.path().join("node_modules").join("react");
  std::fs::create_dir_all(&react_dir)?;
  std::fs::write(
    react_dir.join("package.json"),
    r#"{"name":"react","version":"19.0.0","exports":{"./jsx-runtime":"./jsx-runtime.js"}}"#,
  )?;
  std::fs::write(
    react_dir.join("jsx-runtime.js"),
    r"
export const Fragment = 'Fragment';
export function jsx(type, props, key) {
  return { kind: 'jsx', type, props, key: key ?? null };
}
export function jsxs(type, props, key) {
  return { kind: 'jsxs', type, props, key: key ?? null };
}
",
  )?;

  let tsx_entry = dir.path().join("component.tsx");
  std::fs::write(
    &tsx_entry,
    r"
interface Props {
  label: string;
}

function Badge({ label }: Props) {
  return (
    <>
      <span className='badge'>{label}</span>
      <em>ok</em>
    </>
  );
}

(globalThis as any).__tsxResult = Badge({ label: 'hello-tsx' });
",
  )?;

  let jsx_entry = dir.path().join("component.jsx");
  std::fs::write(
    &jsx_entry,
    r"
function Card({ title }) {
  return <div data-role='card'>{title}</div>;
}

globalThis.__jsxResult = Card({ title: 'hello-jsx' });
",
  )?;

  let tsx_bundle = bundle_and_compile_named(std::slice::from_ref(&tsx_entry), dir.path(), "component.tsx").await?;
  let jsx_bundle = bundle_and_compile_named(std::slice::from_ref(&jsx_entry), dir.path(), "component.jsx").await?;

  let (session, run_ctx) = create_session(dir.path()).await?;
  eval_bundle(&session.vm_handle(), &tsx_bundle).await?;
  eval_bundle(&session.vm_handle(), &jsx_bundle).await?;

  let tsx_result = read_global(&session, &run_ctx, "__tsxResult").await?;
  assert_eq!(tsx_result["kind"], "jsxs");
  assert_eq!(tsx_result["type"], "Fragment");
  assert_eq!(tsx_result["props"]["children"][0]["type"], "span");
  assert_eq!(tsx_result["props"]["children"][0]["props"]["className"], "badge");
  assert_eq!(tsx_result["props"]["children"][0]["props"]["children"], "hello-tsx");
  assert_eq!(tsx_result["props"]["children"][1]["type"], "em");

  let jsx_result = read_global(&session, &run_ctx, "__jsxResult").await?;
  assert_eq!(jsx_result["kind"], "jsx");
  assert_eq!(jsx_result["type"], "div");
  assert_eq!(jsx_result["props"]["data-role"], "card");
  assert_eq!(jsx_result["props"]["children"], "hello-jsx");
  Ok(())
}
