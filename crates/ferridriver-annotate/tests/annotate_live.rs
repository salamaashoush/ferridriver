//! Annotation provenance and verification against a real Chromium.
//!
//! Pins are placed the way a remote surface places them, by viewport coordinates, which no script
//! API exposes; the HUD is covered by `tests/e2e/annotate.test.ts`.

use ferridriver_annotate::PageAnnotations as _;
use std::path::Path;
use std::sync::{Arc, PoisonError};

use ferridriver::options::LaunchOptions;
use ferridriver::{Browser, Page};
use ferridriver_annotate::flow::{Flow, FlowStep};
use ferridriver_annotate::types::{GuardrailKind, PinEdit, RelatedElement};
use ferridriver_annotate::{
  AnnotateOptions, Annotation, AnnotationBatch, AnnotationIntent, AnnotationKind, PinInput, PinVerifyStatus,
  VerifyOptions, VerifyReport, ViewportRect,
};
use ferridriver_codegen::{Action, ClickOptions, RecordedAction};
use rustc_hash::FxHashMap;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Fixture {
  browser: Browser,
  page: Arc<Page>,
  port: u16,
  files: Arc<std::sync::Mutex<FxHashMap<String, String>>>,
  server: tokio::task::JoinHandle<()>,
  workspace: tempfile::TempDir,
  artifacts: tempfile::TempDir,
}

impl Fixture {
  async fn new() -> Result<Self, Box<dyn std::error::Error>> {
    let files: Arc<std::sync::Mutex<FxHashMap<String, String>>> = Arc::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let routes = Arc::clone(&files);
    let server = tokio::spawn(async move {
      while let Ok((mut socket, _)) = listener.accept().await {
        let routes = Arc::clone(&routes);
        tokio::spawn(async move {
          let mut buf = vec![0_u8; 8192];
          let read = socket.read(&mut buf).await.unwrap_or(0);
          let head = String::from_utf8_lossy(&buf[..read]).into_owned();
          let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
          let path = path.split('?').next().unwrap_or("/").to_owned();
          let body = routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&path)
            .cloned();
          let kind = if Path::new(&path)
            .extension()
            .is_some_and(|e| e == "tsx" || e == "js" || e == "vue")
          {
            "text/javascript"
          } else {
            "text/html"
          };
          let status = if body.is_some() { "200 OK" } else { "404 Not Found" };
          let body = body.unwrap_or_default();
          let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
          );
          let _ = socket.write_all(reply.as_bytes()).await;
        });
      }
    });
    let browser = ferridriver::chromium()
      .launch()
      .options(LaunchOptions {
        headless: Some(true),
        ..Default::default()
      })
      .await?;
    let page = browser.new_page().await?;
    Ok(Self {
      browser,
      page,
      port,
      files,
      server,
      workspace: tempfile::tempdir()?,
      artifacts: tempfile::tempdir()?,
    })
  }

  fn serve(&self, path: &str, body: impl Into<String>) {
    self
      .files
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .insert(path.to_owned(), body.into());
  }

  fn url(&self, path: &str) -> String {
    format!("http://localhost:{}{path}", self.port)
  }

  async fn open(&self, html: &str) -> TestResult {
    self.serve("/", format!("<!doctype html><meta charset=utf-8>{html}"));
    self.page.goto(&self.url("/")).await?;
    Ok(())
  }

  async fn js(&self, body: &str) -> TestResult {
    self
      .page
      .eval::<bool>(&format!("async () => {{ {body}; return true; }}"))
      .await?;
    Ok(())
  }

  /// Top-level viewport coordinates just inside the element.
  async fn at(&self, selector: &str) -> Result<(f64, f64), Box<dyn std::error::Error>> {
    let (x, y): (f64, f64) = self
      .page
      .locator(selector)
      .eval_with(
        "(el) => { const r = el.getBoundingClientRect(); return [r.x + 3, r.y + 3]; }",
        &(),
      )
      .await?;
    Ok((x, y))
  }

  async fn submit(&self, pins: Vec<PinInput>) -> Result<AnnotationBatch, Box<dyn std::error::Error>> {
    let options = AnnotateOptions {
      workspace_root: Some(self.workspace.path().to_owned()),
      artifact_dir: Some(self.artifacts.path().to_owned()),
      ..AnnotateOptions::default()
    };
    Ok(self.page.submit_annotations(pins, &options).await?)
  }

  async fn pin(&self, selector: &str) -> Result<AnnotationBatch, Box<dyn std::error::Error>> {
    self.pin_as(selector, "tweak it", AnnotationIntent::Fix).await
  }

  async fn pin_as(
    &self,
    selector: &str,
    note: &str,
    intent: AnnotationIntent,
  ) -> Result<AnnotationBatch, Box<dyn std::error::Error>> {
    let at = self.at(selector).await?;
    self.submit(vec![pin_at(at, note, intent)]).await
  }

  async fn verify(&self, batch: &AnnotationBatch) -> Result<VerifyReport, Box<dyn std::error::Error>> {
    let options = VerifyOptions {
      settle_timeout_ms: 700,
      artifact_dir: Some(self.artifacts.path().to_owned()),
      ..VerifyOptions::default()
    };
    Ok(self.page.verify_annotations(batch, &options).await?)
  }

  async fn close(self) -> TestResult {
    self.browser.close().await?;
    self.server.abort();
    Ok(())
  }
}

fn pin_at((x, y): (f64, f64), note: &str, intent: AnnotationIntent) -> PinInput {
  PinInput {
    client_x: Some(x),
    client_y: Some(y),
    note: note.to_owned(),
    intent,
    ..PinInput::default()
  }
}

fn only(batch: &AnnotationBatch) -> &Annotation {
  assert_eq!(batch.pins.len(), 1);
  &batch.pins[0]
}

fn status(report: &VerifyReport) -> PinVerifyStatus {
  assert_eq!(report.pins.len(), 1, "{report:?}");
  report.pins[0].status
}

/// Serve `lines` as the build output of `source`, each `(original line, code)`, with the inline map
/// Vite writes: the source is named by its basename only.
fn compiled(source: &str, lines: &[(Option<u32>, &str)]) -> Result<String, Box<dyn std::error::Error>> {
  use base64::Engine as _;
  let name = source.rsplit('/').next();
  let mut builder = sourcemap::SourceMapBuilder::new(None);
  let mut code = String::new();
  for (index, (original, line)) in lines.iter().enumerate() {
    if let Some(original) = original {
      builder.add(u32::try_from(index)?, 0, original - 1, 0, name, None, false);
    }
    code.push_str(line);
    code.push('\n');
  }
  let mut map = Vec::new();
  builder.into_sourcemap().to_writer(&mut map)?;
  let map = base64::engine::general_purpose::STANDARD.encode(map);
  Ok(format!(
    "{code}//# sourceMappingURL=data:application/json;base64,{map}\n"
  ))
}

#[tokio::test(flavor = "multi_thread")]
async fn react_19_element_resolves_to_its_jsx_and_its_call_site() -> TestResult {
  let fx = Fixture::new().await?;
  let src = fx.workspace.path().join("src/ui");
  std::fs::create_dir_all(&src)?;
  std::fs::write(src.join("PrimaryButton.tsx"), "")?;
  std::fs::write(fx.workspace.path().join("src/App.tsx"), "")?;
  // React 19 keeps the stack of every JSX call in a real Error, whose `stack` is an accessor.
  fx.serve(
    "/src/ui/PrimaryButton.tsx",
    compiled(
      "src/ui/PrimaryButton.tsx",
      &[
        (None, "const refresh = 1;"),
        (
          Some(10),
          "export function PrimaryButton() { return new Error('react-stack-top-frame'); }",
        ),
        (Some(6), "export function go() {}"),
      ],
    )?,
  );
  fx.serve(
    "/src/App.tsx",
    compiled(
      "src/App.tsx",
      &[
        (None, "import { PrimaryButton, go } from '/src/ui/PrimaryButton.tsx';"),
        (
          Some(11),
          "function App() { return new Error('react-stack-top-frame'); }",
        ),
        (None, "const owner = { type: App, _debugOwner: null, return: null };"),
        (
          None,
          "const button = { type: PrimaryButton, _debugStack: App(), _debugOwner: owner };",
        ),
        (None, "const el = document.querySelector('button');"),
        (
          None,
          "el.__reactFiber$x = { type: 'button', _debugStack: PrimaryButton(), _debugOwner: button };",
        ),
        (None, "el.__reactProps$x = { onClick: go };"),
        (None, "window.ready = true;"),
      ],
    )?,
  );
  fx.open("<button>Pay</button><script type=module src=/src/App.tsx></script>")
    .await?;
  fx.js("while (!window.ready) await new Promise((r) => setTimeout(r, 10))")
    .await?;

  let batch = fx.pin("button").await?;
  let source = only(&batch).source.as_ref().expect("provenance");
  assert_eq!(source.framework.as_deref(), Some("react"));
  let component = source.component.as_ref().expect("component");
  assert_eq!(component.component, "PrimaryButton");
  assert_eq!(component.workspace_file.as_deref(), Some("src/ui/PrimaryButton.tsx"));
  assert_eq!(component.line, Some(10));
  let caller = source.owner_stack.first().expect("call site");
  assert_eq!(caller.component, "App");
  assert_eq!(caller.workspace_file.as_deref(), Some("src/App.tsx"));
  assert_eq!(caller.line, Some(11));
  let handler = source.handlers.first().expect("handler");
  assert_eq!((handler.event.as_str(), handler.source.as_str()), ("onClick", "react"));
  assert_eq!(handler.workspace_file.as_deref(), Some("src/ui/PrimaryButton.tsx"));
  assert_eq!(handler.line, Some(6));
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn webpack_internal_stack_lines_go_through_the_eval_source_map() -> TestResult {
  use base64::Engine as _;
  let fx = Fixture::new().await?;
  std::fs::create_dir_all(fx.workspace.path().join("src"))?;
  std::fs::write(fx.workspace.path().join("src/App.tsx"), "")?;
  let mut builder = sourcemap::SourceMapBuilder::new(None);
  builder.add(2, 0, 10, 0, Some("webpack://_N_E/./src/App.tsx"), None, false);
  let mut map = Vec::new();
  builder.into_sourcemap().to_writer(&mut map)?;
  let map = base64::engine::general_purpose::STANDARD.encode(map);
  fx.open(&format!(
    r#"<button>Pay</button><script>
eval("function make() {{\n\nreturn new Error('react-stack-top-frame') }}\nwindow.stack = make();\n//# sourceMappingURL=data:application/json;base64,{map}\n//# sourceURL=webpack-internal:///(app-pages-browser)/./src/App.tsx\n");
document.querySelector('button').__reactFiber$x = {{ type: 'button', _debugStack: window.stack, _debugOwner: {{ type: function App() {{}}, _debugOwner: null }} }};
</script>"#
  ))
  .await?;
  let batch = fx.pin("button").await?;
  let component = only(&batch)
    .source
    .as_ref()
    .and_then(|s| s.component.clone())
    .expect("component");
  assert_eq!(component.workspace_file.as_deref(), Some("src/App.tsx"));
  assert_eq!(component.line, Some(11));
  fx.close().await
}

fn data_url(map: &str) -> String {
  use base64::Engine as _;
  let encoded = base64::engine::general_purpose::STANDARD.encode(map);
  format!("data:application/json;base64,{encoded}")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hot_updated_react_component_reports_the_line_the_file_has_now() -> TestResult {
  let fx = Fixture::new().await?;
  std::fs::create_dir_all(fx.workspace.path().join("src"))?;
  let source = |shift: &str| format!("export function Pay() {{\n{shift}  return <button>Pay</button>;\n}}\n");
  let file = fx.workspace.path().join("src/Pay.tsx");
  // Each version is evaluated under the same URL, with `make` a line further down in the second.
  let evaluate = |shift: &str, mappings: &str| -> Result<String, serde_json::Error> {
    let map = serde_json::json!({
      "version": 3,
      "sources": ["webpack://_N_E/./src/Pay.tsx"],
      "sourcesContent": [source(shift)],
      "names": [],
      "mappings": mappings,
    });
    let gap = if shift.is_empty() { "" } else { "note();\n" };
    let code = format!(
      "function note() {{}} function jsxDEV() {{ return new Error('react-stack-top-frame'); }}\nfunction Pay() {{\n{gap}return jsxDEV('button');\n}}\nwindow.stack ||= Pay();\n//# sourceMappingURL={}\n//# sourceURL=webpack-internal:///(app-pages-browser)/./src/Pay.tsx\n",
      data_url(&map.to_string())
    );
    Ok(format!("(0, eval)({})", serde_json::to_string(&code)?))
  };
  fx.open("<button>Pay</button>").await?;
  std::fs::write(&file, source(""))?;
  // `return jsxDEV(` on line 3, the call at column 8, from line 2 column 10.
  fx.js(&evaluate("", ";AAAA;AACA,OAAQ")?).await?;
  fx.js(
    "document.querySelector('button').__reactFiber$x =
       { type: 'button', _debugStack: window.stack, _debugOwner: { type: function Pay() {}, _debugOwner: null } }",
  )
  .await?;
  let line = |batch: &AnnotationBatch| {
    let component = only(batch).source.as_ref().unwrap().component.clone().unwrap();
    assert_eq!(component.workspace_file.as_deref(), Some("src/Pay.tsx"));
    component.line
  };
  assert_eq!(line(&fx.pin("button").await?), Some(2));

  // React keeps the stack of the first render. In the new version its position is another statement,
  // which starts a mapping of its own as well.
  std::fs::write(&file, source("  // note\n"))?;
  fx.js(&evaluate("  // note\n", ";AAAA;AACA,OAAQ;AACA,OAAQ")?).await?;
  assert_eq!(line(&fx.pin("button").await?), Some(3));
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn server_component_frames_map_through_the_dev_server() -> TestResult {
  let fx = Fixture::new().await?;
  std::fs::create_dir_all(fx.workspace.path().join("src"))?;
  std::fs::write(fx.workspace.path().join("src/Footer.tsx"), "")?;
  fx.serve(
    "/__source-map",
    r#"{"version":3,"sources":["webpack:///./src/Footer.tsx"],"names":[],"mappings":"AAMA"}"#,
  );
  fx.open("<p>Server text</p>").await?;
  let code = format!(
    "window.stack = (() => new Error('react-stack-top-frame'))();\n//# sourceMappingURL={}\n//# sourceURL=about://React/Prerender/webpack-internal:///(rsc)/./src/Footer.tsx?7\n",
    fx.url("/__source-map")
  );
  fx.js(&format!(
    "(0, eval)({});
     document.querySelector('p').__reactFiber$x =
       {{ type: 'p', _debugOwner: {{ name: 'Footer', env: 'Prerender', owner: null }}, _debugStack: window.stack }}",
    serde_json::to_string(&code)?
  ))
  .await?;
  let batch = fx.pin("p").await?;
  let component = only(&batch).source.as_ref().unwrap().component.clone().unwrap();
  assert_eq!(
    (component.component.as_str(), component.env.as_deref()),
    ("Footer", Some("Prerender"))
  );
  assert_eq!(component.workspace_file.as_deref(), Some("src/Footer.tsx"));
  assert_eq!(component.line, Some(7));
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn vite_styles_and_vue_templates_point_into_their_files() -> TestResult {
  let fx = Fixture::new().await?;
  let root = fx.workspace.path().join("src");
  std::fs::create_dir_all(&root)?;
  std::fs::write(root.join("app.css"), "\n\n.pay { color: black }\n")?;
  std::fs::write(
    root.join("Pay.vue"),
    "<script setup>\n</script>\n\n<template>\n  <button class=\"pay\">Pay</button>\n</template>\n\n<style scoped>\n.pay { gap: 1px }\n</style>\n",
  )?;
  let dir = std::fs::canonicalize(&root)?;
  let dir = dir.display();
  // The declaration of a render function carries no mapping, its body does.
  let map = data_url(r#"{"version":3,"sources":["Pay.vue"],"names":[],"mappings":";AAIE"}"#);
  fx.serve(
    "/src/Pay.vue",
    format!("export function render() {{\nreturn null;\n}}\n//# sourceMappingURL={map}\n"),
  );
  fx.open(&format!(
    "<style data-vite-dev-id='{dir}/app.css'>\n\n.pay {{ color: black }}</style>\
     <style data-vite-dev-id='{dir}/Pay.vue?vue&type=style&index=0&scoped=1&lang.css'>\n.pay {{ gap: 1px }}</style>\
     <button class=pay>Pay</button>"
  ))
  .await?;
  fx.js(&format!(
    "document.querySelector('button').__vueParentComponent = {{
       type: {{ __name: 'Pay', __file: '{dir}/Pay.vue' }},
       vnode: {{ ctx: null }}, parent: null }}"
  ))
  .await?;
  let batch = fx.pin("button").await?;
  let rules = &only(&batch).css.as_ref().unwrap().rules;
  let found: Vec<_> = rules.iter().map(|r| (r.workspace_file.as_deref(), r.line)).collect();
  assert_eq!(found, [(Some("src/app.css"), Some(3)), (Some("src/Pay.vue"), Some(9))]);
  let component = only(&batch).source.as_ref().unwrap().component.clone().unwrap();
  assert_eq!(
    (component.workspace_file.as_deref(), component.line),
    (Some("src/Pay.vue"), None)
  );

  fx.serve(
    "/boot.js",
    "import { render } from '/src/Pay.vue'; document.querySelector('button').__vueParentComponent.type.render = render; window.ready = true;",
  );
  fx.js(
    "document.head.append(Object.assign(document.createElement('script'), { type: 'module', src: '/boot.js' }));
     while (!window.ready) await new Promise((r) => setTimeout(r, 10))",
  )
  .await?;
  let batch = fx.pin("button").await?;
  let component = only(&batch).source.as_ref().unwrap().component.clone().unwrap();
  assert_eq!(
    (component.workspace_file.as_deref(), component.line),
    (Some("src/Pay.vue"), Some(5))
  );
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_neighbours_change_is_not_the_pins() -> TestResult {
  let fx = Fixture::new().await?;
  // An overlay's open shadow root holds buttons too, which the page's own selectors do not mean.
  fx.open(
    "<style>body{margin:0}button,i{display:block;width:80px;height:30px}</style><button>Pay</button><i></i><x-overlay></x-overlay>
     <script>document.querySelector('x-overlay').attachShadow({ mode: 'open' }).innerHTML = '<button hidden>x</button>'</script>",
  )
  .await?;
  let batch = fx.pin("css:light=button").await?;
  assert_eq!(only(&batch).target.exact_selector.as_deref(), Some("button"));
  fx.js("document.querySelector('i').style.background = 'red'").await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(status(&report), PinVerifyStatus::Unchanged, "{report:?}");
  assert_eq!(report.pins[0].matched_by.as_deref(), Some("exact_selector"));
  assert!(report.pins[0].pixel_diff_percent.is_some_and(|pct| pct > 0.0));
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn handlers_and_components_of_other_frameworks_resolve() -> TestResult {
  let fx = Fixture::new().await?;
  fx.open(
    r"<button id=vue>v</button><button id=svelte>s</button><button id=solid>d</button><x-pay></x-pay>
<button id=angular>a</button><button id=svelte4>4</button>
<script>
svelte4.__svelte_meta = { loc: { file: 'src/Old.svelte', line: 6, column: 2, char: 140 } };
function onVue() {}
function onSvelte() {}
function onSolid() {}
class PayElement extends HTMLElement {
  constructor() { super(); this.attachShadow({ mode: 'open' }).innerHTML = '<button id=inner>in shadow</button>'; }
}
customElements.define('x-pay', PayElement);
vue[Symbol('_vei')] = { onClick: Object.assign(() => {}, { value: onVue }) };
vue.__vueParentComponent = { type: { __name: 'PayButton', __file: '/work/src/PayButton.vue' }, vnode: { ctx: null }, parent: null };
svelte[Symbol('events')] = { click: onSvelte };
svelte.__svelte_meta = {
  loc: { file: 'src/Pay.svelte', line: 7, column: 2 },
  parent: { type: 'if', parent: { type: 'component', file: 'src/App.svelte', line: 21, column: 4, parent: null } },
};
solid.$$click = onSolid;
solid.$$clickData = () => {};
class RootComponent {}
class AppComponent {}
AppComponent['\u{275}cmp'] = { debugInfo: { className: 'App' } };
angular.__ngContext__ = 1;
window.ng = { getComponent(el) { el.cached = true; return null; }, getOwningComponent(el) { return el === angular ? new AppComponent() : new RootComponent(); },
  getHostElement(instance) { return instance instanceof AppComponent ? document.body : null; } };
</script>",
  )
  .await?;

  let mut found = FxHashMap::default();
  for id in ["vue", "svelte", "svelte4", "solid", "angular"] {
    let batch = fx.pin(&format!("#{id}")).await?;
    found.insert(id, only(&batch).source.clone().expect(id));
  }
  let handler = |id: &str| {
    let handlers: Vec<_> = found[id]
      .handlers
      .iter()
      .map(|h| (h.event.clone(), h.function_name.clone().unwrap_or_default()))
      .collect();
    handlers
  };
  assert_eq!(handler("vue"), [("onClick".to_owned(), "onVue".to_owned())]);
  assert_eq!(handler("svelte"), [("click".to_owned(), "onSvelte".to_owned())]);
  assert_eq!(handler("solid"), [("click".to_owned(), "onSolid".to_owned())]);
  assert_eq!(found["solid"].framework.as_deref(), Some("solid"));

  let svelte = &found["svelte"];
  let component = svelte.component.as_ref().unwrap();
  assert_eq!(
    (component.component.as_str(), component.line, component.column),
    ("Pay.svelte", Some(7), Some(3))
  );
  assert_eq!(svelte.owner_stack.len(), 1);
  assert_eq!(
    (svelte.owner_stack[0].component.as_str(), svelte.owner_stack[0].line),
    ("App.svelte", Some(21))
  );

  let old = found["svelte4"].component.as_ref().unwrap();
  assert_eq!((old.line, old.column), (Some(7), Some(3)));

  assert_eq!(found["angular"].framework.as_deref(), Some("angular"));
  assert_eq!(found["angular"].component.as_ref().unwrap().component, "App");
  let owners: Vec<_> = found["angular"]
    .owner_stack
    .iter()
    .map(|f| f.component.as_str())
    .collect();
  assert_eq!(owners, ["RootComponent"]);

  let batch = fx.pin("#inner").await?;
  let element = only(&batch).source.as_ref().expect("web component");
  assert_eq!(element.framework.as_deref(), Some("web-component"));
  assert_eq!(element.component.as_ref().unwrap().component, "PayElement");
  assert!(element.component.as_ref().unwrap().line.is_some());
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_point_on_a_scrolled_page_hits_what_is_shown_there() -> TestResult {
  let fx = Fixture::new().await?;
  fx.open(
    "<style>body{margin:0}button{display:block;height:50px}</style>\
     <button id=a>A</button><button>B</button><button data-cy=save>C</button><div style='height:3000px'></div>\
     <button id='1:low'>low</button><div style='height:3000px'></div>",
  )
  .await?;
  fx.js("scrollTo(0, 50)").await?;
  let hit = fx.page.inspect_point_for_annotation(5.0, 60.0).await?.expect("hit");
  assert_eq!(hit.test_id.as_deref(), Some("save"));
  assert_eq!(hit.exact_selector.as_deref(), Some("[data-cy=\"save\"]"));
  assert!((hit.rect.y - 50.0).abs() < 1.0, "{:?}", hit.rect);

  let hit = fx.page.inspect_point_for_annotation(5.0, 10.0).await?.expect("hit");
  assert_eq!(hit.exact_selector.as_deref(), Some("button:nth-of-type(2)"));

  fx.js("document.getElementById('1:low').scrollIntoView({ block: 'center' })")
    .await?;
  let at = fx.at("text=low").await?;
  let hit = fx.page.inspect_point_for_annotation(at.0, at.1).await?.expect("hit");
  assert_eq!(hit.id.as_deref(), Some("1:low"));
  assert_eq!(fx.page.locator(&hit.exact_selector.unwrap()).count().await?, 1);
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn css_provenance_survives_navigation_and_reports_effective_values() -> TestResult {
  let fx = Fixture::new().await?;
  let html = "<style>\n\
    .btn { --btn-bg: gray; padding: 8px 12px; border-radius: 6px; gap: 4px; background-color: var(--btn-bg) }\n\
    .btn-primary { --btn-bg: oklch(0.2 0.1 260); color: white }\n\
    </style><button class='btn btn-primary'>Pay</button>";
  fx.open(html).await?;
  fx.pin("button").await?;
  fx.open(html).await?;
  let batch = fx.pin("button").await?;
  let css = only(&batch).css.as_ref().expect("css after navigation");

  let computed: FxHashMap<_, _> = css.computed.iter().cloned().collect();
  let shorthands: Vec<String> = fx
    .page
    .eval("() => ['padding', 'margin', 'gap', 'border-radius'].map((p) => getComputedStyle(document.querySelector('button')).getPropertyValue(p))")
    .await?;
  let reported: Vec<String> = ["padding", "margin", "gap", "borderRadius"]
    .map(|p| computed[p].clone())
    .to_vec();
  assert_eq!(reported, shorthands);
  assert_eq!(
    css.box_model.as_ref().and_then(|b| b.padding.as_deref()),
    Some("8px 12px")
  );

  let token = css.tokens.iter().find(|t| t.name == "--btn-bg").expect("token");
  assert_eq!(token.value, "oklch(0.2 0.1 260)");
  // The document's third line, counting the one the inline sheet starts on.
  assert_eq!(token.line, Some(3));
  assert!(
    css.contrast_ratio.is_some_and(|ratio| ratio > 10.0),
    "{:?}",
    css.contrast_ratio
  );
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn labels_islands_and_inherited_tokens_are_read() -> TestResult {
  let fx = Fixture::new().await?;
  fx.open(
    "<style>@layer theme { :root { --radius-md: 6px } } button { border-radius: 6px }</style>
     <b id=name>Pay now</b><astro-island component-url=/src/Pay.tsx client=load>
     <button aria-labelledby=name>x</button></astro-island>",
  )
  .await?;
  let at = fx.at("button").await?;
  let hit = fx.page.inspect_point_for_annotation(at.0, at.1).await?.expect("hit");
  assert_eq!(hit.accessible_name.as_deref(), Some("Pay now"));
  let batch = fx.pin("button").await?;
  let pin = only(&batch);
  let island = pin.source.as_ref().unwrap().island.as_ref().expect("island");
  assert_eq!(island.env.as_deref(), Some("client:load"));
  let css = pin.css.as_ref().unwrap();
  assert!(css.layout.is_some());
  assert!(
    css
      .tokens
      .iter()
      .any(|t| t.name == "--radius-md" && t.value == "6px" && t.suggested),
    "{:?}",
    css.tokens
  );
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn synthesized_locators_match_the_pinned_element() -> TestResult {
  let fx = Fixture::new().await?;
  fx.open(
    "<button data-cy='save'>Save</button><img alt='Logo \"A\"' width=40 height=40 src='data:,'><label>Name</label>",
  )
  .await?;
  for selector in ["button", "img", "label"] {
    let batch = fx.pin(selector).await?;
    let locator = only(&batch).target.interactive_locator.clone().expect(selector);
    let matched: String = fx
      .page
      .locator(&locator)
      .eval_with("(el) => el.tagName.toLowerCase()", &())
      .await?;
    assert_eq!(matched, selector, "{locator}");
  }
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn pins_in_frames_carry_their_frame_and_verify_inside_it() -> TestResult {
  let fx = Fixture::new().await?;
  fx.serve(
    "/inner",
    "<!doctype html><body style='margin:0'><button style='height:40px'>Inner</button>",
  );
  // 127.0.0.1 is another site than localhost, so this one renders out of process.
  fx.serve(
    "/outer",
    "<!doctype html><body style='margin:0'><p style='height:30px;margin:0'>o</p>\
     <iframe id='deep:1' src='/inner' style='border:2px solid;padding:3px;display:block'></iframe>",
  );
  let foreign = format!("http://127.0.0.1:{}/outer", fx.port);
  fx.open(&format!(
    "<body style='margin:0'><button style='height:40px;display:block'>Main</button>\
     <iframe src='/inner' style='border:0;height:100px;display:block'></iframe>\
     <iframe src='{foreign}' style='border:0;height:200px;display:block'></iframe>"
  ))
  .await?;
  fx.js("await new Promise((r) => setTimeout(r, 500))").await?;

  // Same process: 40px of button above the frame.
  let near = fx
    .submit(vec![pin_at((5.0, 45.0), "bigger", AnnotationIntent::Fix)])
    .await?;
  let target = &only(&near).target;
  assert_eq!(target.frame_path, ["iframe:nth-of-type(1)"]);
  assert_eq!(target.inner_text.as_deref(), Some("Inner"));
  assert!((target.rect.y - 40.0).abs() < 1.0, "{:?}", target.rect);

  // A same-process frame nested in an out-of-process one: 40 + 100 + 30 + border + padding.
  let far = fx
    .submit(vec![pin_at((10.0, 180.0), "bigger", AnnotationIntent::Fix)])
    .await?;
  let target = &only(&far).target;
  assert_eq!(target.frame_path, ["iframe:nth-of-type(2)", "#deep\\:1"]);
  assert_eq!(target.inner_text.as_deref(), Some("Inner"));
  assert!(
    (target.rect.x - 5.0).abs() < 1.0 && (target.rect.y - 175.0).abs() < 1.0,
    "{:?}",
    target.rect
  );

  // Read in the frame's own process, where the same node id is another element than in the page's.
  let css = only(&far).css.as_ref().expect("css of a cross-process element");
  assert!(
    css
      .computed
      .contains(&("display".to_owned(), "inline-block".to_owned())),
    "{:?}",
    css.computed
  );

  for batch in [&near, &far] {
    let report = fx.verify(batch).await?;
    assert_eq!(status(&report), PinVerifyStatus::Unchanged, "{report:?}");
    let delta = report.pins[0].geometry_delta.as_ref().unwrap();
    assert!(delta.dx.abs() < 1.0 && delta.dy.abs() < 1.0, "{delta:?}");
  }
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn verify_tells_an_edit_from_no_edit() -> TestResult {
  let fx = Fixture::new().await?;
  fx.open("<div style='height:2000px'></div><button>Pay</button><a href=/a>link</a><div style='height:2000px'></div>")
    .await?;
  fx.js("document.querySelector('button').scrollIntoView({ block: 'center' })")
    .await?;

  let batch = fx.pin("button").await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(status(&report), PinVerifyStatus::Unchanged);
  let pin = &report.pins[0];
  assert_eq!((pin.relocated, pin.changed, pin.healthy), (true, Some(false), true));
  assert_eq!(pin.pixel_diff_percent, Some(0.0));
  assert!(!report.passed);

  let question = fx.pin_as("button", "why blue?", AnnotationIntent::Question).await?;
  assert!(fx.verify(&question).await?.passed);

  // The edit lands while verify is waiting, and the page has scrolled elsewhere meanwhile.
  fx.js("scrollTo(0, 0); setTimeout(() => { document.querySelector('button').style.boxShadow = '0 0 9px red'; }, 250)")
    .await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(status(&report), PinVerifyStatus::Verified, "{report:?}");
  assert!(report.passed);
  assert!(report.pins[0].pixel_diff_percent.is_some_and(|pct| pct > 0.0));
  assert_eq!(fx.page.eval::<f64>("() => scrollY").await?, 0.0);

  // Invisible, but what the note asked for.
  let link = {
    fx.js("document.querySelector('a').scrollIntoView({ block: 'center' })")
      .await?;
    fx.pin("a").await?
  };
  fx.js("document.querySelector('a').setAttribute('href', '/b')").await?;
  assert_eq!(status(&fx.verify(&link).await?), PinVerifyStatus::Verified);
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn verify_never_settles_for_a_sibling() -> TestResult {
  const LIST: &str = "<ul><li>one</li><li>two</li><li>three</li></ul>";
  let fx = Fixture::new().await?;
  let edit = |note: &'static str, script: &'static str| {
    let fx = &fx;
    async move {
      fx.open(LIST).await?;
      let batch = fx.pin_as("li:nth-of-type(2)", note, AnnotationIntent::Fix).await?;
      fx.js(script).await?;
      fx.verify(&batch).await
    }
  };

  let gone = edit("make it bold", "document.querySelectorAll('li')[1].remove()").await?;
  assert_eq!(status(&gone), PinVerifyStatus::Removed, "{gone:?}");
  assert!(!gone.passed);

  let requested = edit("remove this item", "document.querySelectorAll('li')[1].remove()").await?;
  assert_eq!(status(&requested), PinVerifyStatus::Removed);
  assert!(requested.passed, "{requested:?}");

  let moved = edit(
    "make it bold",
    "const li = document.querySelectorAll('li'); li[1].style.fontWeight = 'bold'; li[1].before(Object.assign(document.createElement('li'), { textContent: 'new' }))",
  )
  .await?;
  assert_eq!(status(&moved), PinVerifyStatus::Verified, "{moved:?}");
  assert_eq!(moved.pins[0].matched_by.as_deref(), Some("sibling_content"));
  assert!(moved.pins[0].style_deltas.iter().any(|d| d.property == "fontWeight"));

  let reworded = edit("say TWO", "document.querySelectorAll('li')[1].textContent = 'TWO'").await?;
  assert_eq!(status(&reworded), PinVerifyStatus::Verified, "{reworded:?}");
  fx.close().await
}

/// `pin` turned into one about both its own element and those of `others`.
fn about_all(mut pin: AnnotationBatch, others: &[&AnnotationBatch]) -> AnnotationBatch {
  pin.pins[0].related = others
    .iter()
    .map(|other| {
      let other = only(other);
      RelatedElement {
        target: other.target.clone(),
        source: None,
        css: other.css.clone(),
        baseline: other.baseline.clone(),
      }
    })
    .collect();
  pin
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pin_about_several_elements_is_judged_on_all_of_them() -> TestResult {
  const PAIR: &str = "<style>body{margin:0}button{height:30px}</style><button id=a>A</button><button id=b>B</button>";
  let fx = Fixture::new().await?;
  let edit = |note: &'static str, script: &'static str| {
    let fx = &fx;
    async move {
      fx.open(PAIR).await?;
      let main = fx.pin_as("#a", note, AnnotationIntent::Fix).await?;
      let batch = about_all(main, &[&fx.pin("#b").await?]);
      fx.js(script).await?;
      fx.verify(&batch).await
    }
  };
  let issue = |report: &VerifyReport, text: &str| {
    let issues = &report.pins[0].guardrails.issues;
    assert!(issues.iter().any(|issue| issue.contains(text)), "{issues:?}");
  };

  let report = edit("make these match", "").await?;
  assert_eq!(status(&report), PinVerifyStatus::Unchanged);
  assert_eq!(report.pins[0].related, [PinVerifyStatus::Unchanged]);

  let report = edit("make these match", "b.style.height = '40px'").await?;
  assert_eq!(status(&report), PinVerifyStatus::Verified, "{report:?}");
  assert_eq!(report.pins[0].related, [PinVerifyStatus::Verified]);
  assert!(report.passed);

  let report = edit("make these match", "a.style.color = '#222'").await?;
  assert_eq!(report.pins[0].related, [PinVerifyStatus::Unchanged]);
  assert!(report.passed, "{report:?}");

  let report = edit("make these match", "a.style.height = '40px'; b.style.color = '#eee'").await?;
  assert_eq!(report.pins[0].related, [PinVerifyStatus::Regressed]);
  assert!(!report.pins[0].healthy && !report.passed);

  let report = edit("make these match", "a.style.height = '40px'; b.remove()").await?;
  assert_eq!(report.pins[0].related, [PinVerifyStatus::Removed]);
  assert!(!report.passed);
  issue(&report, "Related element 1 (<button>) is no longer on the page");

  let report = edit("remove both buttons", "a.remove(); b.remove()").await?;
  assert!(report.passed, "{report:?}");

  let report = edit("remove both buttons", "a.remove()").await?;
  assert!(!report.passed);
  issue(&report, "still on the page");

  let report = edit("remove these", "b.style.display = 'none'").await?;
  assert_eq!(status(&report), PinVerifyStatus::Incomplete);
  assert!(!report.passed);
  fx.close().await
}

fn edit(property: &str, before: &str, after: &str) -> PinEdit {
  PinEdit {
    property: property.to_owned(),
    before: before.to_owned(),
    after: after.to_owned(),
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_tried_on_the_page_have_to_be_made() -> TestResult {
  const HTML: &str = "<style>button{border:0 solid;padding:8px;color:#000;background:#fff;font-weight:400;width:120px}</style>\
    <button><i></i> Pay </button>";
  let fx = Fixture::new().await?;
  fx.open(HTML).await?;
  let mut batch = fx.pin("button").await?;
  batch.pins[0].edits = vec![
    edit("padding-left", "8px", "20px"),
    edit("background-color", "rgb(255, 255, 255)", "rgb(21, 93, 252)"),
    edit("border-top-width", "0px", "1px"),
    edit("font-weight", "400", "700"),
    edit("text", "Pay", "Pay  now"),
  ];
  let unmet = |report: &VerifyReport| -> Vec<String> {
    let checks = &report.pins[0].edits;
    assert_eq!(checks.len(), 5);
    checks.iter().filter(|e| !e.met).map(|e| e.property.clone()).collect()
  };

  let report = fx.verify(&batch).await?;
  assert_eq!(status(&report), PinVerifyStatus::Unchanged);
  assert_eq!(unmet(&report).len(), 5, "{report:?}");

  // The parts arrive one by one while verify waits, spelled the way a source would.
  let late = "const b = document.querySelector('button');
    setTimeout(() => { b.style.paddingLeft = '1.25rem'; }, 100);
    setTimeout(() => { b.style.background = 'oklch(0.546 0.245 262.881)'; b.style.fontWeight = 'bold'; }, 250);
    setTimeout(() => { b.lastChild.nodeValue = 'Pay now '; b.style.borderWidth = '1px'; b.style.color = '#fff' }, 450)";
  fx.js(late).await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(unmet(&report), Vec::<String>::new(), "{report:?}");
  assert_eq!(status(&report), PinVerifyStatus::Verified, "{report:?}");
  assert!(report.passed);

  // One of them was missed.
  fx.js("document.querySelector('button').style.borderWidth = '0'")
    .await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(unmet(&report), ["border-top-width"]);
  assert_eq!(report.pins[0].changed, Some(true));
  assert!(!report.passed);
  let issues = &report.pins[0].guardrails.issues;
  assert!(
    issues.contains(&"Edit not made: border-top-width should be \"1px\" but is \"0px\"".to_owned()),
    "{issues:?}"
  );
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_element_replaced_while_verify_waits_is_found_again() -> TestResult {
  let fx = Fixture::new().await?;
  let page = |padding: &str| {
    format!(
      "<body style='margin:0'><button id=open onclick='menu.hidden = false'>Open</button>\
       <div id=menu hidden><button class=item style='padding:{padding}'>Pay</button></div>"
    )
  };

  // A re-render that leaves a gap before the new element shows up.
  fx.open(&page("1px")).await?;
  fx.js("menu.hidden = false").await?;
  let mut batch = fx.pin(".item").await?;
  fx.js(
    "const old = document.querySelector('.item'); const next = old.cloneNode(true); next.style.padding = '9px';
     setTimeout(() => old.remove(), 60); setTimeout(() => menu.append(next), 420)",
  )
  .await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(status(&report), PinVerifyStatus::Verified, "{report:?}");

  // A full reload, which also closes the menu the pin was dropped in.
  fx.open(&page("1px")).await?;
  fx.js("menu.hidden = false").await?;
  batch.pins[0].flow = Some(Box::new(Flow {
    url: batch.url.clone(),
    steps: vec![FlowStep {
      number: 1,
      action: RecordedAction::on_first_page(Action::Click {
        selector: "#open".to_owned(),
        locator: "locator('#open')".to_owned(),
        options: ClickOptions::default(),
      }),
      at_ms: 0,
      note: None,
      image_uri: None,
      after: None,
    }],
    ..Flow::default()
  }));
  fx.serve("/", format!("<!doctype html><meta charset=utf-8>{}", page("9px")));
  fx.js("setTimeout(() => location.reload(), 150)").await?;
  let report = fx
    .page
    .verify_annotations(
      &batch,
      &VerifyOptions {
        settle_timeout_ms: 2_000,
        ..VerifyOptions::default()
      },
    )
    .await?;
  assert_eq!(status(&report), PinVerifyStatus::Verified, "{report:?}");
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn verify_compares_pixels_at_double_density() -> TestResult {
  let fx = Fixture::new().await?;
  let page = fx
    .browser
    .new_page_in_own_context(ferridriver::options::BrowserContextOptions {
      device_scale_factor: Some(2.0),
      ..Default::default()
    })
    .await?;
  // The change is a child's, which no property of the pinned element shows.
  fx.serve(
    "/",
    "<!doctype html><body style='margin:0'><div style='height:700px'></div><div id=card style='width:200px;height:80px'>\
     <i style='display:block;width:20px;height:20px;background:#eee'></i></div><div style='height:2000px'></div>",
  );
  page.goto(&fx.url("/")).await?;
  page.eval::<bool>("() => { scrollTo(0, 600); return true; }").await?;
  let options = AnnotateOptions {
    artifact_dir: Some(fx.artifacts.path().to_owned()),
    ..AnnotateOptions::default()
  };
  let batch = page
    .submit_annotations(vec![pin_at((150.0, 150.0), "tweak", AnnotationIntent::Fix)], &options)
    .await?;
  assert_eq!(only(&batch).target.id.as_deref(), Some("card"));
  let verify = VerifyOptions {
    settle_timeout_ms: 500,
    artifact_dir: Some(fx.artifacts.path().to_owned()),
    ..VerifyOptions::default()
  };
  let report = page.verify_annotations(&batch, &verify).await?;
  assert_eq!(report.pins[0].pixel_diff_percent, Some(0.0));
  assert_eq!(status(&report), PinVerifyStatus::Unchanged);

  page
    .eval::<bool>("() => { document.querySelector('i').style.background = '#333'; return true; }")
    .await?;
  let report = page.verify_annotations(&batch, &verify).await?;
  // 20x20 of the 200x80 card with its 24px margin, cut off by the viewport on the left.
  let share = 100.0 * 400.0 / (224.0 * 128.0);
  let diff = report.pins[0].pixel_diff_percent.expect("comparable");
  assert!((diff - share).abs() < 0.1, "{diff} vs {share}");
  assert_eq!(status(&report), PinVerifyStatus::Verified);
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_pages_cost_a_bounded_amount() -> TestResult {
  let fx = Fixture::new().await?;

  // Identical rows but for their text, far more of them than a baseline records.
  fx.open("<ul></ul>").await?;
  fx.js(
    "const ul = document.querySelector('ul');
     for (let i = 0; i < 4000; i++) ul.append(Object.assign(document.createElement('li'), { textContent: 'row ' + i }));
     ul.children[2000].scrollIntoView({ block: 'center' })",
  )
  .await?;
  let batch = fx
    .pin_as("li:nth-of-type(2001)", "make it bold", AnnotationIntent::Fix)
    .await?;
  assert!(serde_json::to_string(&batch)?.len() < 20_000);
  fx.js("document.querySelectorAll('li')[2000].remove()").await?;
  assert_eq!(status(&fx.verify(&batch).await?), PinVerifyStatus::Removed);

  // Ten megabytes of text in one element and in an attribute.
  fx.open("<div id=big></div>").await?;
  fx.js("big.title = 'y'.repeat(1e7); big.append('x'.repeat(1e7)); console.error('z'.repeat(1e7))")
    .await?;
  let started = std::time::Instant::now();
  let batch = fx.pin("#big").await?;
  assert_eq!(only(&batch).target.exact_selector.as_deref(), Some("#big"));
  assert!(serde_json::to_string(&batch)?.len() < 100_000);
  fx.js("big.style.padding = '9px'").await?;
  assert_eq!(status(&fx.verify(&batch).await?), PinVerifyStatus::Verified);
  assert!(started.elapsed().as_secs() < 15, "{:?}", started.elapsed());

  // Accessors that throw, props behind a proxy, a form whose fields shadow its properties.
  fx.open(
    "<form><input name=id><input name=children><input name=parentElement><input name=parentNode><input name=nextSibling><button>Pay</button></form><script>
       const b = document.querySelector('button');
       Object.defineProperty(b, '__vueParentComponent', { get() { throw new Error('no'); } });
       b.__reactFiber$x = { type: 'button', _debugOwner: { type: function Pay() {}, _debugOwner: null } };
       b.__reactProps$x = new Proxy({ onClick() {} }, { ownKeys() { throw new Error('trap'); } });
     </script>",
  )
  .await?;
  let batch = fx.pin("button").await?;
  let source = only(&batch).source.as_ref().expect("component despite the proxy");
  assert_eq!(source.component.as_ref().unwrap().component, "Pay");
  assert_eq!(
    fx.page
      .locator(only(&batch).target.exact_selector.as_deref().unwrap())
      .count()
      .await?,
    1
  );

  // The frame a pin sits in goes away.
  fx.serve("/inner", "<!doctype html><button>Inner</button>");
  fx.open("<iframe src=/inner></iframe>").await?;
  fx.js("await new Promise((r) => setTimeout(r, 300))").await?;
  let batch = fx
    .submit(vec![pin_at((25.0, 25.0), "bigger", AnnotationIntent::Fix)])
    .await?;
  assert_eq!(only(&batch).target.frame_path.len(), 1);
  fx.js("document.querySelector('iframe').remove()").await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(status(&report), PinVerifyStatus::Removed, "{report:?}");
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn guardrails_report_only_what_the_edit_broke() -> TestResult {
  let fx = Fixture::new().await?;
  fx.open(
    "<style>body{margin:0}</style><p id=faint style='color:#bbb'>faint</p>\
     <p id=tint style='background:rgba(0,0,0,.05);color:#000'>tinted</p><div style='width:3000px'>wide</div>",
  )
  .await?;
  let batch = fx.pin("#faint").await?;
  fx.js("document.querySelector('#faint').style.padding = '9px'").await?;
  let report = fx.verify(&batch).await?;
  assert!(report.passed, "{report:?}");
  let guardrails = &report.pins[0].guardrails;
  assert!(guardrails.contrast_failed && guardrails.horizontal_overflow);
  assert_eq!(
    guardrails.preexisting,
    [GuardrailKind::HorizontalOverflow, GuardrailKind::ContrastFailed]
  );

  let batch = fx.pin("#tint").await?;
  fx.js("document.querySelector('#tint').style.padding = '9px'").await?;
  let report = fx.verify(&batch).await?;
  assert!(report.passed, "{report:?}");
  assert!(
    report.pins[0]
      .guardrails
      .contrast_ratio
      .is_some_and(|ratio| ratio > 15.0)
  );

  fx.js("document.querySelector('#tint').style.color = '#ccc'").await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(status(&report), PinVerifyStatus::Regressed);
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_are_held_against_the_edit_that_raises_them() -> TestResult {
  const BROKEN: &str = "document.querySelector('button').style.padding = '9px'";
  let html = "<button>Pay</button><script>console.error('always there')</script>";
  let fx = Fixture::new().await?;
  fx.open(html).await?;
  let batch = fx.pin("button").await?;

  // A half-finished edit logged an error that the next one fixed.
  fx.js(&format!("{BROKEN}; console.error('transient')")).await?;
  let report = fx.verify(&batch).await?;
  assert!(report.passed, "{report:?}");

  // A reload repeats the error the page always had.
  fx.open(&html.replace("<button>", "<button style='padding:9px'>"))
    .await?;
  let report = fx.verify(&batch).await?;
  assert!(report.passed, "{report:?}");

  // A reload that adds one of its own, buried under more output than the history holds.
  let noisy = html.replace(
    "<button>",
    "<script>console.error('new'); for (let i = 0; i < 50; i++) console.log(i)</script><button style='padding:9px'>",
  );
  fx.open(&noisy).await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(report.guardrails.post_settle_console_errors, 1);
  assert!(!report.passed);

  // Raised while verify runs, past the history cap.
  fx.open(&html.replace("<button>", "<button style='padding:9px'>"))
    .await?;
  fx.js("setTimeout(() => { console.error('late'); for (let i = 0; i < 300; i++) console.log(i); }, 250)")
    .await?;
  let mut late = batch.clone();
  late.pins[0].intent = AnnotationIntent::Bug;
  let report = fx.verify(&late).await?;
  // The bug pin also wants the old error gone.
  assert!(report.guardrails.post_settle_console_errors >= 1, "{report:?}");
  assert!(!report.passed);
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn region_pins_are_judged_by_their_pixels() -> TestResult {
  let fx = Fixture::new().await?;
  fx.open("<style>body{margin:0}</style><div id=a style='width:200px;height:100px;background:#eee'></div>")
    .await?;
  let region = PinInput {
    kind: AnnotationKind::Region,
    rect: Some(ViewportRect {
      x: 0.0,
      y: 0.0,
      width: 200.0,
      height: 100.0,
    }),
    note: "denser".to_owned(),
    ..PinInput::default()
  };
  let batch = fx.submit(vec![region]).await?;
  assert_eq!(status(&fx.verify(&batch).await?), PinVerifyStatus::Unchanged);
  fx.js("document.querySelector('#a').style.background = '#444'").await?;
  let report = fx.verify(&batch).await?;
  assert_eq!(status(&report), PinVerifyStatus::Verified, "{report:?}");
  assert!(report.passed);
  fx.close().await
}

#[tokio::test(flavor = "multi_thread")]
async fn mobile_check_leaves_viewport_and_scale_factor_alone() -> TestResult {
  let fx = Fixture::new().await?;
  let page = fx
    .browser
    .new_page_in_own_context(ferridriver::options::BrowserContextOptions {
      device_scale_factor: Some(2.0),
      ..Default::default()
    })
    .await?;
  fx.serve(
    "/wide",
    "<!doctype html><button>Pay</button><div style='width:600px'>w</div>",
  );
  page.goto(&fx.url("/wide")).await?;
  let read = "() => [innerWidth, innerHeight, devicePixelRatio]";
  let before: Vec<f64> = page.eval(read).await?;
  let batch = page
    .submit_annotations(
      vec![pin_at((12.0, 12.0), "tweak", AnnotationIntent::Question)],
      &AnnotateOptions::default(),
    )
    .await?;
  let report = page
    .verify_annotations(
      &batch,
      &VerifyOptions {
        check_mobile_overflow: true,
        settle_timeout_ms: 300,
        ..VerifyOptions::default()
      },
    )
    .await?;
  assert_eq!(report.guardrails.mobile_horizontal_overflow, Some(true));
  assert!((before[2] - 2.0).abs() < f64::EPSILON, "{before:?}");
  assert_eq!(page.eval::<Vec<f64>>(read).await?, before);
  fx.close().await
}
