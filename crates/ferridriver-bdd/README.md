# ferridriver-bdd

[![crates.io](https://img.shields.io/crates/v/ferridriver-bdd.svg?logo=rust&color=c97b4a)](https://crates.io/crates/ferridriver-bdd)
[![docs.rs](https://img.shields.io/docsrs/ferridriver-bdd?logo=docs.rs&color=c97b4a)](https://docs.rs/ferridriver-bdd)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-c97b4a.svg)](https://github.com/salamaashoush/ferridriver)

Cucumber / Gherkin BDD framework for ferridriver. Translates `.feature`
files into the same `TestPlan` the `#[ferritest]` runner executes — same
parallel workers, retries, fixtures, reporters. Step bodies are written in
Rust or in JavaScript / TypeScript; both share one registry.

## Rust step bodies

```rust
use ferridriver_bdd::prelude::*;

#[given("I open the checkout page at {string}")]
async fn open_checkout(world: &mut BrowserWorld, url: String) -> Result<(), StepError> {
    world.page()?.goto(&url).await.map_err(|e| step_err!("{e}"))?;
    Ok(())
}

#[when("I submit the checkout form {string}")]
async fn submit_checkout(world: &mut BrowserWorld, selector: String) -> Result<(), StepError> {
    world.page()?.locator(&selector).click().await.map_err(|e| step_err!("{e}"))?;
    Ok(())
}

#[then("the receipt body should contain text {string}")]
async fn check_receipt(
    world: &mut BrowserWorld,
    text: String,
) -> Result<(), StepError> {
    let body = world
        .page()?
        .locator("body")
        .text_content()
        .await
        .map_err(|e| step_err!("{e}"))?
        .unwrap_or_default();
    if !body.contains(&text) {
        return Err(step_err!("text {text:?} not found"));
    }
    Ok(())
}
```

Wire a binary entry point:

```rust
// tests/bdd.rs
ferridriver_bdd::bdd_main!();
```

```toml
[[test]]
name = "bdd"
path = "tests/bdd.rs"
harness = false

[dev-dependencies]
ferridriver-bdd = "0.3"
ferridriver-test = "0.3"
```

```bash
cargo test --test bdd
# or
ferridriver bdd tests/features/
```

## JavaScript / TypeScript step bodies (`playwright-bdd` & `@cucumber/cucumber`)

Drop-in support for both `playwright-bdd` (`import { createBdd, DataTable, defineBddConfig, cucumberReporter } from 'playwright-bdd'`) and `@cucumber/cucumber`:

```ts
// steps/login.ts
import { expect } from '@ferridriver/test';
import { createBdd } from 'playwright-bdd';

const { Given, When, Then } = createBdd();

Given('I open the app at {string}', async ({ page }, url: string) => {
  await page.goto(url);
});

When('I press the {string} action', async ({ page }, label: string) => {
  await page.getByRole('button', { name: label }).click();
});

Then('the URL contains {string}', async ({ page }, fragment: string) => {
  await expect(page).toHaveURL(new RegExp(fragment));
});
```

```bash
ferridriver bdd --steps 'steps/**/*.{js,ts}' tests/features/
ferridriver bdd --list-steps
```

`Given` / `When` / `Then` / `defineStep` (with `And` / `But` aliases) /
`Before` / `After` / `BeforeAll` / `AfterAll` / `BeforeStep` / `AfterStep` /
`BeforeScenario` / `AfterScenario` / `BeforeWorker` / `AfterWorker` /
`defineParameterType` / `setWorldConstructor` / `setDefaultTimeout` /
`setDefinitionFunctionWrapper` are supported. Built-in `playwright-bdd`
`$`-fixtures (`$tags`, `$testInfo`, `$step`, `$uri`, `$test`, `$workerInfo`),
`createBdd(test, { worldFixture })`, and `@retries:N` / `@timeout:N` /
`@mode:serial` tags work out of the box. Set `builtinSteps = false` in `[test]`
if your suite defines its own steps with identical expressions to the built-in
library.

Files are bundled with rolldown (TypeScript + `node_modules` + tree-shake),
compiled to QuickJS bytecode once at startup, and `Module::load`ed per
worker. The bytecode cache is content-hashed and in-memory. **No Node, no
Bun in the run path.**

## Macros

```
#[given(EXPR)]           #[when(EXPR)]              #[then(EXPR)]
#[step(EXPR)]            #[given(regex = PATTERN)]  // …same for when/then
#[before(scenario)]      #[after(scenario)]
#[before(scenario, tags = "@auth", order = 10)]
#[before(all)]           #[after(all)]
#[before(feature)]       #[before(step)]            // and matching afters
#[param_type(name = "color", regex = "red|green|blue")]
```

Parameter extraction is type-directed:
- `String` → `{string}`
- `i64` → `{int}`
- `f64` → `{float}`
- Custom `{name}` → registered regex (extract as `String`)

`table: &DataTable` / `data_table: &DataTable` and `docstring: &str` /
`doc_string: &str` are recognised by name and pulled in after positional
parameters.

## Hooks

Eight hook points, both Rust and JS:

`BeforeAll`, `AfterAll`, `BeforeFeature`, `AfterFeature`, `BeforeScenario`,
`AfterScenario`, `BeforeStep`, `AfterStep`. Tag filters and explicit order
are supported on every point. `After*` hooks run even on failure (cleanup
guarantee).

## Gherkin coverage

Full Gherkin 6+: Features, Rules, Backgrounds, Scenarios, Scenario
Outlines (with named Examples blocks), tags (boolean expressions: `and`,
`or`, `not`, parens), data tables (with `.hashes()`, `.rows_hash()`,
`.transpose()`, `.as_type::<T>()`), doc strings (with media-type hints
like `"""json`), the asterisk (`*`) keyword, and i18n keywords via
`--language` or `# language: xx`.

Scenario Outline placeholders (`<key>`) substitute into step text, table
cells, and doc strings recursively. At runtime, `$key` interpolation
reaches into `world.vars()` / `world.set_var(name, value)`.

## Built-in steps (163)

Source: `crates/ferridriver-bdd/src/steps/`. Counts reflect actual
`#[given]` / `#[when]` / `#[then]` / `#[step]` registrations.

| Module       | Count | Coverage |
|--------------|-------|----------|
| `assertion`  | 38    | Text, visibility (`I should see`/`not see`), value, attribute, class, state, count, role, ARIA, negated title |
| `interaction`| 23    | Click / double-click / right-click, button/link/field semantic actions, fill, clear, type, hover, focus, blur, drag, scroll, select, check, uncheck |
| `network`    | 14    | Route, fulfill, continue, abort, auto-waiting request / response assertions (glob & substring), HAR |
| `api`        | 11    | API request context: GET/POST/PUT/DELETE/PATCH, headers, body, status / JSON assertions |
| `wait`       | 10    | Wait for selector / text / navigation / seconds / load state / URL, `within N seconds` wrapper |
| `storage`    | 10    | localStorage / sessionStorage get / set / clear / remove / auto-waiting equality assertions |
| `navigation` | 8     | Navigate, back, forward, reload, positive and negated URL assertions |
| `frame`      | 6     | Auto-waiting switch frames by name / index, main frame, frame-scoped selector routing |
| `emulation`  | 6     | Viewport, user agent, geolocation, color scheme, timezone, locale |
| `window`     | 5     | Window size, maximize / minimize, tab / window switching |
| `mouse`      | 5     | Move to coordinates, scroll by delta, wheel, button holds |
| `dialog`     | 5     | Replaceable accept / dismiss, prompt text, assert message |
| `cookie`     | 5     | Add, delete, clear all, auto-waiting existence & value assertions |
| `variable`   | 4     | Set, store text / value, assert variable equality |
| `screenshot` | 4     | Full page, named file, element-scoped, ARIA snapshot (attached to report) |
| `keyboard`   | 4     | Press key, press on selector, repeat N times, type slowly |
| `javascript` | 3     | Execute, evaluate, inject script |
| `file`       | 2     | Upload single or multiple files to input |

Run `ferridriver bdd --list-steps` (or `--list-steps --format json`) or call
`StepRegistry::reference()` from a `bdd_main!()` binary for the live expression list.

## Reporters

Same reporter family as `ferridriver-test` plus BDD-specific renderers:

`terminal` (Feature → Scenario → Step hierarchy with colours), `json`,
`junit`, `html`, `cucumber-json`, `messages` / `ndjson` (Cucumber Messages
NDJSON), `usage`, `rerun`, `progress`, `dot`.

## Public API (programmatic use)

Bypass the CLI / macros and drive the executor directly when embedding:

```rust
use ferridriver_bdd::executor::{ScenarioExecutor, StepObserver};
use ferridriver_bdd::scenario::{ScenarioExecution, ScenarioResult};
use ferridriver_bdd::{registry::StepRegistry, world::BrowserWorld};
use std::sync::Arc;
use std::time::Duration;

async fn run(world: &mut BrowserWorld, scenario: &ScenarioExecution, observer: &dyn StepObserver) -> ScenarioResult {
    let executor = ScenarioExecutor::new(
        Arc::new(StepRegistry::build()),
        Duration::from_millis(5000),
        /* strict */ false,
        /* screenshot_on_failure */ true,
    );
    executor.run_scenario_observed(world, scenario, observer).await
}
```

`StepRegistry::register()` / `register_regex()` accept handler closures —
useful when registering steps from a host other than the macros (an MCP
plugin, an external test driver).

## License

MIT OR Apache-2.0
