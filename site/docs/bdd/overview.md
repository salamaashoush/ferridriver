# BDD

Cucumber / Gherkin framework for ferridriver. Translates `.feature` files
into parallel test execution via the core `TestRunner` — same worker
pool, retries, reporters, and fixtures as Rust tests.

**163 built-in steps** backed by the Page / Locator API (not raw JS
`evaluate`), plus drop-in support for `playwright-bdd` (`import { createBdd } from 'playwright-bdd'`)
and `@cucumber/cucumber`. All selectors support the Playwright engine syntax
(`role=`, `text=`, `label=`, …) and automatically respect active iframe context.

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
async fn contains(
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

```bash
cargo test --test bdd
# or via the CLI:
ferridriver bdd tests/features/
```

## JavaScript / TypeScript step bodies (`playwright-bdd` & `@cucumber/cucumber`)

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

`playwright-bdd` (`createBdd`, `DataTable`, `defineBddConfig`, `cucumberReporter`,
`$tags`/`$testInfo`/`$step`/`$uri`/`$test`/`$workerInfo` fixtures, `BeforeScenario`/
`AfterScenario`/`BeforeWorker`/`AfterWorker`, `@retries:N`/`@timeout:N`/`@mode:serial`)
and `@cucumber/cucumber` (`Given` / `When` / `Then` / `defineStep` / `And` / `But` /
`Before` / `After` / `BeforeAll` / `AfterAll` / `BeforeStep` / `AfterStep` /
`defineParameterType` / `setWorldConstructor` / `setDefaultTimeout` /
`setDefinitionFunctionWrapper`) are served natively. `this` is the World,
carrying `page` / `context` / `request` / `browser` / `parameters` /
`attach` / `log` / `link` / `skip`. Set `builtinSteps = false` in `[test]` if your
suite overrides built-in step expressions.

`DataTable` exposes `raw`/`rows`/`hashes`/`rowsHash`/`transpose`.
Returning `'pending'` or `'skipped'` (or calling `this.skip()`) marks the
step as such.

### Fixtures in a scenario

`bindSteps(test)` binds the registrars to a `test.extend` chain, and a
step destructures what it needs from its first parameter:

```ts
import { mergeTests, test } from '@ferridriver/test';

const shop = test.extend<{ cart: Cart }>({
  cart: async ({ page }, use) => { await use(await Cart.open(page)); },
});

const { Given, Then } = bindSteps(shop);

Given('a cart with {int} items', async function ({ cart }, n: number) {
  await cart.fill(n);
});
```

The object a step receives is the scenario's World AND its fixture bag:
`page` / `context` / `request` / `browser` / `parameters` / `attach` /
`log` / `skip` are on it either way, and a `setWorldConstructor`
instance becomes its prototype. Fixtures resolve through the same graph
a Playwright spec resolves through — dependency order, `auto`,
`{ scope: 'worker' }` shared across the scenarios one worker runs, and
LIFO teardown after the last step. Steps bound to unrelated `test`
objects fail the scenario up front, pointing at `mergeTests(...)`.

Files are bundled with rolldown (TypeScript, imports, tree-shake),
compiled to QuickJS bytecode once, and `Module::load`ed per worker. The
bytecode cache is content-hashed, in-memory within a run and persisted
to a cross-process disk cache so an unchanged source tree skips both
rolldown and the QuickJS compile on the next start. **No Node, no Bun,
no `package.json`, no `node_modules`.**

## Hybrid (Rust + JS / TS)

The Rust step registry and the JS / TS registry merge — a single
feature can mix steps defined in both, and `Before` / `After` hooks from
either side run together.

## Gherkin coverage

Full Gherkin 6+: Features, Rules, Backgrounds, Scenarios, Scenario
Outlines (with named Examples blocks), tags (boolean expressions: `and`,
`or`, `not`, parens), data tables, doc strings (with media-type hints
like `"""json`), the asterisk (`*`) keyword, and i18n keywords via
`--language` or `# language: xx` (70+ languages).

## How a scenario is named

A `Rule` and a Scenario Outline are each a suite around what they hold,
so a scenario's title path is
`<feature> > [rule >] [outline >] <scenario>` — the same nesting
`playwright-bdd` generates, and what `--grep`, the rerun list and a
report's own grouping key read.

One Examples ROW is titled by the first of these that applies:

1. a `# title-format:` comment directly above the `Examples:` keyword,
   or above its first tag;
2. the Examples block's own name, if it names a column in `<>`;
3. the scenario's name, if it names a column in `<>`;
4. `[test].examplesTitleFormat` from the config file;
5. `Example #<_index_>`.

`<column>` is substituted from the row and `<_index_>` is the row's
number, counting across every Examples block of that outline. A
placeholder no column supplies is left exactly as written.

```gherkin
Scenario Outline: user <name> is <age>
  Given nothing

  # title-format: <name>, aged <age> (#<_index_>)
  Examples:
    | name | age |
    | Ada  | 36  |
```

## Learn more

- [Built-in steps](/bdd/steps) — all 163 steps grouped by category
- [Hooks](/bdd/hooks) — lifecycle points and tag filters
- [Running](/bdd/running) — CLI, reporters, profiles
