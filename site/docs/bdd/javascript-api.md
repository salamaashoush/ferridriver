---
title: JavaScript & TypeScript API
description: Drop-in playwright-bdd and @cucumber/cucumber APIs, fixture-bound steps, custom worlds, parameter types, data tables, and doc strings running natively without Node.js.
---

# BDD JavaScript & TypeScript API

Ferridriver provides native, drop-in support for both **`playwright-bdd`** and **`@cucumber/cucumber`**, alongside `ferridriver`'s lower-level `bindSteps(test)` primitive (also available on `globalThis`). Step definitions execute on the same Rust `TestRunner` as E2E tests—sharing workers, retries, fixtures, and reporters without Node.js or Bun.

## `playwright-bdd` drop-in API

Import `createBdd`, `test`, `DataTable`, `defineBddConfig`, `defineBddProject`, `defineParameterType`, and `cucumberReporter` directly from `'playwright-bdd'`:

```ts title="steps/cart.steps.ts"
import { expect, test as base } from '@ferridriver/test';
import { createBdd } from 'playwright-bdd';

const test = base.extend<{ cart: Cart }>({
  cart: async ({ page }, use) => {
    await use(await Cart.open(page));
  },
});

const { Given, When, Then, BeforeScenario, AfterScenario } = createBdd(test);

BeforeScenario(async ({ $tags, $testInfo }) => {
  // Inspect tags or attach metadata before each scenario
});

Given('a cart with {int} items', async ({ cart }, count: number) => {
  await cart.fill(count);
});

When('I check out', async ({ cart }) => {
  await cart.checkout();
});

Then('the confirmation banner is visible', async ({ page }) => {
  await expect(page.getByRole('status')).toBeVisible();
});
```

`createBdd` supports three calling conventions:

- `createBdd()` — uses the default browser fixtures (`page`, `context`, `request`, `browser`) plus built-in `$`-fixtures.
- `createBdd(test)` — binds every returned registrar to your custom `test.extend(...)` fixture chain.
- `createBdd(test, { worldFixture: 'world' })` — binds `this` to the named fixture and passes captured Cucumber arguments positionally (`function (this: MyWorld, count: number)`).

Every `createBdd` call returns `Given`, `When`, `Then`, `Step`, `defineStep`, `And`, `But`, `Before`, `After`, `BeforeScenario`, `AfterScenario`, `BeforeWorker`, `AfterWorker`, `BeforeAll`, `AfterAll`, `BeforeStep`, and `AfterStep`.

### Built-in `$`-fixtures

Every `playwright-bdd` step and hook can destructure six built-in scenario fixtures:

| Fixture | Type | Description |
| --- | --- | --- |
| `$tags` | `readonly string[]` | All tags inherited by the scenario (feature, rule, outline, and scenario tags) |
| `$testInfo` | `TestInfo` | Active runner `TestInfo` (title, retry count, attachments, output paths) |
| `$step` | `{ readonly title: string }` | Current step text |
| `$uri` | `string` | Path to the `.feature` file |
| `$test` | `TestType` | Bound `test` instance (supports `$test.skip()`, `$test.fixme()`, etc.) |
| `$workerInfo` | `WorkerInfo` | Worker metadata (`workerIndex`, `parallelIndex`, `project`, `config`) |

### Auto-discovered `playwright.config.ts`

If your repository already has a `playwright.config.ts` (or `.mts`, `.js`, `.mjs`) using `defineBddConfig`, `defineBddProject`, or `cucumberReporter`, run `ferridriver bdd` with no extra flags. Ferridriver auto-discovers the config, wires `features` and `steps` (each accepting either a single glob string or an array), disables built-in steps to prevent expression collisions, and maps `cucumberReporter(...)` tuples onto native reporters:

```ts title="playwright.config.ts"
import { defineConfig } from '@playwright/test';
import { cucumberReporter, defineBddConfig } from 'playwright-bdd';

const testDir = defineBddConfig({
  features: 'features/*.feature',
  steps: 'features/steps/*.ts',
});

export default defineConfig({
  testDir,
  reporter: [
    cucumberReporter('json', { outputFile: 'cucumber-report.json' }),
  ],
  use: {
    baseURL: 'https://app.example.test',
  },
});
```

For multi-project suites, `defineBddProject({ name, features, steps, ... })` returns `{ name, testDir }` directly inside `projects: [...]`.

`cucumberReporter(type, options)` maps `'json'` to `'cucumber-json'` and `'message'` to `'messages'`, passing other reporter names (such as `'junit'`, `'rerun'`, `'usage'`, and `'html'`) through directly. Note that `'cucumber-html'` is not built in—emit `'json'` and pass the generated file to an external HTML generator—and Ferridriver's progress reporter is `'progress'`.

:::tip Editor typechecking without installing npm packages
Run `ferridriver ext types` to materialize TypeScript declarations for `playwright-bdd`, `@cucumber/cucumber`, `cucumber`, `@ferridriver/test`, `@ferridriver/extension`, and `@types/node` into `node_modules/` (or a custom directory via `--out <DIR>`) so your editor typechecks imports cleanly without installing any npm packages.
:::

## `@cucumber/cucumber` drop-in API

Suites written against `@cucumber/cucumber` (or the legacy pre-7.0 `cucumber` package name) run unmodified. All step and hook registrars are exported from `@cucumber/cucumber` and are also available on `globalThis`; `World` and `Status` are exported from `@cucumber/cucumber` (and `ferridriver.bdd`), not `globalThis`:

```ts title="steps/login.steps.ts"
import { Given, When, Then, defineStep } from '@cucumber/cucumber';

Given('I open the checkout at {string}', async function (url: string) {
  await this.page.goto(url);
});

When('I trigger selector {string}', async function (selector: string) {
  await this.page.locator(selector).click();
});

Then('the URL contains {string}', async function (fragment: string) {
  if (!this.page.url().includes(fragment)) {
    throw new Error(`Expected URL ${this.page.url()} to contain ${fragment}`);
  }
});

// Keyword-agnostic: matches Given, When, Then, And, or But
defineStep('I pause {int} seconds', async function (n: number) {
  await new Promise((resolve) => setTimeout(resolve, n * 1000));
});
```

:::info Avoiding collisions with built-in steps
If your custom steps reuse an expression shipped in Ferridriver's [163 built-in steps](/bdd/steps) (such as `I navigate to {string}`), set `builtinSteps = false` under `[test]` in `ferridriver.toml`.
:::

### Cucumber Expressions and regular expressions

Patterns accept either a **Cucumber Expression** (default) or a JavaScript **RegExp** (including flags such as `/i`):

```ts title="steps/regex.steps.ts"
import { Given } from '@cucumber/cucumber';

Given(/^a case-insensitive (hello) greeting$/i, async function (word: string) {
  this.greeting = word;
});
```

Each outermost capture group is an argument. A group written like a parameter type is one: `(\d+)` and `(-?\d+)` arrive as a `number`, as they do in Cucumber, and so does a group with the regular expression of a type of your own. Anything else arrives as a string. Lookahead, lookbehind and backreferences work.

Unmatched optional regex capture groups such as `(foo)?` arrive as `null` (not `""`), while a matched empty capture `()` arrives as `""`, matching `@cucumber/cucumber`.

### Per-step timeout

Pass an options object between the pattern and the handler to override the timeout for a single step:

```ts title="steps/slow.steps.ts"
import { Given } from '@cucumber/cucumber';

Given('the report finishes generating', { timeout: 30_000 }, async function () {
  await this.page.getByText('Report ready').waitFor();
});
```

## Binding steps to a fixture chain (`bindSteps`)

`bindSteps(test)` from `'ferridriver'` (also available on `globalThis`) is the native primitive behind `createBdd(test)`. It returns step and hook registrars bound to a `test.extend(...)` chain:

```ts title="steps/dashboard.steps.ts"
import { mergeTests, test } from '@ferridriver/test';
import { bindSteps } from 'ferridriver';

const authed = test.extend<{ session: string }>({
  session: async ({}, use) => {
    await use(await signIn());
  },
});

const { Given, Before } = bindSteps(authed);

Given('I open my dashboard', async ({ page, session }) => {
  await page.goto(`/dashboard?s=${session}`);
});
```

Use `bindSteps(mergeTests(a, b))` when steps in the same scenario need fixtures from multiple `test` chains. Passing anything other than a `test` object throws immediately with a descriptive error.

### What a step receives

Each scenario creates one shared scenario object that acts as both `this` and the fixture bag. It is passed as the first argument whenever the handler asks for it:

- The first parameter is destructured: `async ({ page }, count) => ...`
- The step was registered via `createBdd(test)` (unless `{ worldFixture }` is configured) or `bindSteps(test)`
- The handler declares one more parameter than the step pattern captures: `(world, count) => ...` for a pattern with one `{int}`

Any other function signature receives only the captured step arguments—matching `@cucumber/cucumber` exactly (`function (count) { this.count = count; }`).

The scenario object carries:

- **Browser fixtures:** `page`, `context`, `request`, `browser`, `browserName`, `headless`, `isMobile`, `hasTouch`, `baseURL`, and `testInfo`
- **Built-in BDD fixtures:** `$tags`, `$testInfo`, `$step`, `$uri`, `$test`, and `$workerInfo`
- **Cucumber World helpers:** `parameters`, `attach`, `log`, `link`, and `skip`
- **Custom fixtures:** every fixture requested by the scenario's steps and hooks (plus `auto` fixtures) from the bound `test` chain
- **Custom World prototype:** if you called `setWorldConstructor`, that instance becomes the scenario object's prototype so custom methods resolve on `this` while dynamic properties (`this.startedAt = ...`) persist across steps

```ts title="steps/stateful.steps.ts"
import { test } from '@ferridriver/test';
import { bindSteps } from 'ferridriver';

const { Given, Then } = bindSteps(
  test.extend<{ cart: Cart }>({
    cart: async ({ page }, use) => {
      await use(await Cart.open(page));
    },
  }),
);

Given('a cart with {int} items', async function ({ cart }, count: number) {
  await cart.fill(count);
  this.startedAt = Date.now();
});

Then('checkout succeeds', async function ({ cart }) {
  await cart.checkout();
  this.log(`took ${Date.now() - this.startedAt}ms`);
});
```

Fixtures initialize in dependency order before the first `Before` hook and tear down in LIFO order after the last `After` hook—including `{ scope: 'worker' }` fixtures and `option: true` overrides from config or `@use(...)` tags.

If a scenario mixes steps bound to two unrelated `test` chains, Ferridriver fails the scenario before its first step and tells you to combine them with `mergeTests(...)`.

## Hooks

Register lifecycle hooks via `@cucumber/cucumber` (`Before`, `After`, `BeforeAll`, `AfterAll`, `BeforeStep`, `AfterStep`) or via `createBdd(...)` / `bindSteps(...)`, which also return the `playwright-bdd` aliases `BeforeScenario`, `AfterScenario`, `BeforeWorker`, and `AfterWorker`:

```ts title="steps/hooks.ts"
import { After, Before, BeforeAll } from '@cucumber/cucumber';

Before(async function () {
  await this.context.clearCookies();
});

Before({ tags: '@auth', name: 'login', timeout: 10_000 }, async function () {
  await this.page.goto('https://app.example.com/login');
});

After(async function (scenario) {
  if (scenario?.result?.status === 'FAILED') {
    await this.attach(await this.page.screenshot(), 'image/png');
  }
});

BeforeAll(async () => {
  // Runs once before scenarios on the worker
});
```

Worker-scoped hooks (`BeforeWorker`, `AfterWorker`, `BeforeAll`, and `AfterAll`) receive `{ browser, browserName, $workerInfo }` along with the World helpers (`parameters`, `attach`, `log`, `link`, `skip`), rather than test-scoped fixtures such as `page` or `context`.

See [Hooks & lifecycle tags](/bdd/hooks) for full ordering rules, `playwright-bdd` worker hooks, and tag-driven modifiers (`@retries:N`, `@timeout:N`, `@mode:serial`, `@only`, `@skip`).

## The World

Inside `@cucumber/cucumber` steps and hooks, `this` is the scenario's **World**:

| Property | Type | Description |
| --- | --- | --- |
| `this.page` | `Page` | Live browser page |
| `this.context` | `BrowserContext` | Cookies, permissions, init scripts, geolocation |
| `this.browser` | `Browser` | Multi-page browser handle |
| `this.request` | `APIRequestContext` | Runner-side HTTP client (respects `allow.net`) |
| `this.parameters` | `Record<string, unknown>` | Parsed JSON from `--world-parameters` or config |
| `this.attach(data, mediaTypeOrOptions?)` | function | Attach strings, bytes, or JSON to the report (supports `{ mediaType, fileName }`) |
| `this.log(message)` | function | Append a log entry to the report |
| `this.link(url, title?)` | function | Attach a hyperlink to the report |
| `this.skip()` | function | Dynamically skip the current step and remaining steps |

### Custom World

Extend the native `World` base class (or register a plain class) with `setWorldConstructor`:

```ts title="steps/world.ts"
import { World, setWorldConstructor } from '@cucumber/cucumber';

class AcmeWorld extends World<{ tenant?: string }> {
  tenant = this.parameters.tenant ?? 'default';
}

setWorldConstructor(AcmeWorld);
```

`setWorldConstructor` is per-VM (the last registration wins). Browser fixtures (`page`, `context`, `browser`, `request`) are attached onto the scenario object automatically.

## Step return values

| Return or throw | Result |
| --- | --- |
| Returns nothing or resolves | **Passed** |
| Returns `"pending"` | **Pending**, which fails the scenario under `--strict` (default) |
| Returns `"skipped"` or calls `this.skip()` | **Skipped** (remaining steps in the scenario are skipped) |
| Throws an error | **Failed**, with a stack trace mapped back to the original `.ts`/`.js` line |

A step no definition matches is **undefined** and one that several match is **ambiguous**. Reports say so even when an earlier step failed, so one run lists every definition that is missing. `--retries` repeats a scenario that failed, not one that is undefined, ambiguous or pending.
## Parameter types

Built-in Cucumber Expression parameter types:

| Placeholder | Matches | JS / TS type |
| --- | --- | --- |
| `{string}` | `"..."` or `'...'` | `string` |
| `{int}`, `{byte}`, `{short}`, `{long}` | `7`, `-7` | `number` |
| `{float}`, `{double}` | `7`, `-7.5`, `.5`, `1E3` | `number` |
| `{biginteger}` | An integer of any size | `bigint` |
| `{bigdecimal}` | Arbitrary-precision decimal | `string` |
| `{word}` | `\S+` (non-whitespace) | `string` |
| `{}` | Anonymous match | `string` |

### Custom parameter types

Register custom types with `defineParameterType` (from `playwright-bdd`, `@cucumber/cucumber`, or global scope). `regexp` accepts a string, a `RegExp`, or an array of patterns, and `transformer` receives every capture group with `this` bound to the active World:

```ts title="steps/params.ts"
import { Given, defineParameterType } from '@cucumber/cucumber';

defineParameterType({
  name: 'coords',
  regexp: [/(\d+),(\d+)/, /\((\d+);(\d+)\)/],
  transformer(x: string, y: string) {
    return { x: Number(x), y: Number(y) };
  },
});

Given('I click coordinates {coords}', async function (coords: { x: number; y: number }) {
  await this.page.mouse.click(coords.x, coords.y);
});
```

Set `preferForRegexpMatch: true` on the type a regular expression should use when several types share its pattern, and `useForSnippets: false` to keep a type out of suggested definitions.

Built-in parameter names cannot be redefined, and duplicate custom type names fail fast at load time.

## Data tables

A step followed by a Gherkin table receives a `DataTable` instance as its final argument:

```gherkin title="tests/features/users.feature"
Given I have these users:
  | name  | role   |
  | Ada   | admin  |
  | Grace | editor |
```

```ts title="steps/users.steps.ts"
import { DataTable, createBdd } from 'playwright-bdd';

const { Given } = createBdd();

Given('I have these users:', async ({ request }, table: DataTable) => {
  for (const row of table.hashes()) {
    await request.post('/users', { data: row });
  }
});
```

### `DataTable` methods

| Method | Returns | Description |
| --- | --- | --- |
| `raw()` | `string[][]` | Every row including the header |
| `rows()` | `string[][]` | Data rows only (header omitted) |
| `hashes()` | `Record<string, string>[]` | Array of objects keyed by the header row |
| `rowsHash()` | `Record<string, string>` | Two-column key/value table as `{ key: value }` |
| `transpose()` | `DataTable` | New table with rows and columns swapped |

## Doc strings

A fenced `"""` block after a step is passed as a `string` argument:

```gherkin title="tests/features/api.feature"
When I send this JSON:
  """json
  { "name": "Ada", "role": "admin" }
  """
```

```ts title="steps/api.steps.ts"
import { createBdd } from 'playwright-bdd';

const { When } = createBdd();

When('I send this JSON:', async ({ request }, body: string) => {
  await request.post('/users', { data: JSON.parse(body) });
});
```

Media-type hints (`"""json`, `"""yaml`) are preserved in reports while always passing the raw string to your handler.

## Defaults and globals

```ts title="steps/config.ts"
import {
  setDefaultTimeout,
  setDefinitionFunctionWrapper,
  setParallelCanAssign,
} from '@cucumber/cucumber';

setDefaultTimeout(10_000);
setDefinitionFunctionWrapper((fn) => fn);
setParallelCanAssign(() => true); // accepted for compatibility; Ferridriver parallelizes per worker
```

## Built-in Rust step library

Ferridriver's **163 built-in steps** (`crates/ferridriver-bdd/src/steps/`) merge into the same registry as your JavaScript and TypeScript steps. A single `.feature` file can freely combine built-in steps with custom JS/TS steps—see [Built-in steps](/bdd/steps).

## Module resolution and imports

```ts title="steps/imports.ts"
import { createBdd } from 'playwright-bdd';       // served natively by runtime
import { helper } from './helpers.js';            // compiled by Oxc (ferrijs-bundle)
import * as utils from '../shared/utils.ts';      // TypeScript compiled by Oxc (ferrijs-bundle)
import semver from 'semver';                      // node_modules resolved by Oxc (ferrijs-bundle)
```

- **Compiled ESM `import`:** Local `.ts`/`.js` files and packages installed in `node_modules` are resolved and compiled by Oxc (`ferrijs-bundle`) at startup, then cached as QuickJS bytecode.
- **Native built-ins (`import` and `require`):** Specifiers served by the runtime (`playwright-bdd`, `@cucumber/cucumber`, `cucumber`, `@ferridriver/test`, `@playwright/test`, `ferridriver`, and supported `node:*` modules) are resolved natively via both ESM `import` and CommonJS `require()`.
- **No dynamic Node.js loader:** Outside bundled modules and the native built-in table, there is no runtime filesystem `require()` loader.

## See also

- [BDD overview](/bdd/overview) — authoring styles and hybrid suites
- [Built-in steps](/bdd/steps) — all 163 declarative steps
- [Hooks & lifecycle tags](/bdd/hooks) — hooks, ordering, and tag modifiers
- [Running BDD tests](/bdd/running) — CLI flags, reporters, and sharding
- [Extensions](/scripting/extensions) — sharing modules between MCP and BDD
- [Sandbox](/scripting/sandbox) — runtime globals, `process`, `fetch`, and `fs`
