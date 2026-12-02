# BDD JavaScript / TypeScript API

Drop-in support for both **`playwright-bdd`** (`import { createBdd, DataTable, defineBddConfig, cucumberReporter } from 'playwright-bdd'`)
and **`@cucumber/cucumber`**, native-backed. Step bodies in JS / TS run
through the same Rust `TestRunner` that drives Rust `#[ferritest]`
tests — same workers, retries, reporters, fixtures.

## `playwright-bdd` drop-in API

```ts
import { expect, test as base } from '@ferridriver/test';
import { createBdd } from 'playwright-bdd';

const test = base.extend<{ cart: Cart }>({
  cart: async ({ page }, use) => { await use(await Cart.open(page)); },
});

const { Given, When, Then, BeforeScenario, AfterScenario } = createBdd(test);

BeforeScenario(async ({ $tags, $testInfo }) => {
  // $tags, $testInfo, $step, $uri, $test, and $workerInfo are built-in fixtures
});

Given('a cart with {int} items', async ({ cart }, count: number) => {
  await cart.fill(count);
});
```

`createBdd()` works with zero arguments (using default browser fixtures), with a custom `test` chain (`createBdd(test)`), or with Cucumber-style `this` binding (`createBdd(test, { worldFixture: 'world' })`). Per-scenario tags `@retries:N`, `@timeout:N`, and `@mode:serial` / `@mode:parallel` are honoured automatically.

## `@cucumber/cucumber` step registration

> Note: If your custom steps reuse the same expression as a built-in step (such as `I navigate to {string}`), set `builtinSteps = false` in `[test]` to avoid ambiguity.

```ts
import { Given, When, Then, defineStep } from '@cucumber/cucumber';

Given("I open the checkout at {string}", async function (url: string) {
  await this.page.goto(url);
});

When("I trigger selector {string}", async function (selector: string) {
  await this.page.locator(selector).click();
});

Then("the URL contains {string}", async function (fragment: string) {
  if (!this.page.url().includes(fragment)) throw new Error("mismatch");
});

// Keyword-agnostic (matches Given / When / Then / And / But)
defineStep("I pause {int} seconds", async function (n: number) {
  await new Promise((r) => setTimeout(r, n * 1000));
});
```

Pattern can be a **Cucumber expression** (default) or a **RegExp**:

```ts
Given(/^I have (\d+) items$/, async function (count: string) {
  // count is the matched substring; parse if needed
});
```

### Per-step timeout

Per-step options object goes between pattern and handler:

```ts
Given("slow thing", { timeout: 30000 }, async function () { /* ... */ });
```

### Binding steps to a fixture chain

`bindSteps(test)` returns the same registrars bound to a `test` object's
fixture chain — the native primitive behind playwright-bdd's
`createBdd(test)`. A step registered through it resolves its first
parameter from that chain rather than from the ambient world:

```ts
import { test } from '@ferridriver/test';

const authed = test.extend<{ session: string }>({
  session: async ({}, use) => { await use(await signIn()); },
});

const { Given, Before } = bindSteps(authed);

Given("I open my dashboard", async function ({ page, session }) {
  await page.goto(`/dashboard?s=${session}`);
});
```

`bindSteps(mergeTests(a, b))` binds to both chains at once. Passing
anything that is not a `test` object throws, naming what was expected.

### What a step receives

One object per scenario is `this` in every step and hook in it. It is
also the FIRST argument whenever the body asks for it:

- the first parameter is destructured: `async ({ page }, n) => …`;
- the step came from a `bindSteps(test)` registrar;
- the body declares one parameter more than the step captures:
  `(world, n) => …` for a step with one `{int}`.

Any other body is a cucumber-js body and receives the captured
arguments alone, exactly as cucumber-js passes them:
`function (n) { this.count = n; }`. A suite written for cucumber-js
therefore runs unmodified, and one written World-first keeps working.

Hooks follow the same rule. A hook whose single parameter is a plain
name, `function (testCase) { … }` or `(world) => { … }`, receives the
scenario object carrying cucumber-js's hook fields, so both readings
work: `testCase.pickle.name`, `testCase.pickle.uri`,
`testCase.pickle.tags`, `testCase.result.status`, and `world.page`. A
hook declared `(world, testCase) =>` gets the two separately.

The scenario object carries:

- the scenario's browser bindings — `page`, `context`, `request`,
  `browser` — plus `browserName`, `headless`, `isMobile`, `hasTouch`,
  `baseURL` and `testInfo`;
- the cucumber World surface: `parameters`, `attach`, `log`, `skip`;
- every fixture the scenario's steps and hooks named, resolved from the
  chain they were bound to, plus every `auto` fixture of that chain;
- when the suite called `setWorldConstructor`, that instance as the
  object's **prototype**, so its methods resolve through `this` while a
  step's own `this.foo = …` lands on the scenario object and is still
  there in the next step.

```ts
const { Given, Then } = bindSteps(test.extend<{ cart: Cart }>({
  cart: async ({ page }, use) => { await use(await Cart.open(page)); },
}));

Given("a cart with {int} items", async function ({ cart }, n: number) {
  await cart.fill(n);
  this.startedAt = Date.now();          // survives to the next step
});

Then("checkout succeeds", async function ({ cart, page }) {
  await cart.checkout();
  this.log(`took ${Date.now() - this.startedAt}ms`);
});
```

Fixtures are set up in dependency order before the first `Before` hook
and torn down in LIFO order after the last step and every `After` hook —
the same graph, the same `use()` handshake and the same rules a
Playwright spec gets, including `{ scope: 'worker' }` fixtures shared by
every scenario one worker runs, and `option: true` fixtures overridden
from the `use` block or an `@use(...)` tag.

A World-first body whose first parameter is a plain identifier
(`function (world, n)`) keeps working and still receives that same
object — it simply names no fixtures, so none of the chain's are set up
for it. That answer is the named diagnostic
`bdd.fixtures.not_destructured`, visible under `--verbose` or
`RUST_LOG=ferridriver::script=debug`.

Steps in one scenario must resolve from one chain. Bound to unrelated
`test` objects, the scenario fails before its first step, naming both
fixture sets and pointing at `mergeTests(...)` — nothing could hand a
scenario two disjoint bags at once.

`BeforeAll` / `AfterAll` run with no scenario, so they receive the
world-shaped object (`parameters`, `attach`, `log`, `skip`, and the
`setWorldConstructor` instance as prototype) rather than a fixture bag.

## Hooks

```ts
Before(async function () {
  await this.context.clearCookies();
});

// Tag-filtered
Before("@auth", async function () {
  await this.page.goto("https://app.example.com/login");
});

// With explicit options
Before({ tags: "@auth", name: "login", timeout: 10000 }, async function () { /* ... */ });

After(async function (result) {
  if (result?.result?.status === "FAILED") {
    this.attach(await this.page.screenshot(), "image/png");
  }
});

BeforeStep(async function () { /* before every step */ });
AfterStep(async function () { /* after every step */ });

BeforeAll(async () => { /* once per run */ });
AfterAll(async () => { /* once per run */ });
```

Tag expressions support the full boolean grammar: `@smoke and not @wip`,
`(@fast or @critical) and not @wip`.

`After*` hooks run even when earlier hooks or steps failed (cleanup
guarantee). Hook order: `Before` hooks run in ascending `order`, `After`
hooks run in descending — cleanup mirrors setup.

## The World

`this` inside any step or hook is the **World** — a per-scenario object
carrying fixtures and helpers:

| Property              | Type            | Notes |
|-----------------------|-----------------|-------|
| `this.page`           | `Page`          | Live browser page (Playwright-shaped). |
| `this.context`        | `BrowserContext`| Cookies, permissions, init scripts, geolocation. |
| `this.browser`        | `Browser`       | Multi-page operations. |
| `this.request`        | `APIRequestContext` | Runner-side HTTP. Net-restricted if `allow.net` is set. |
| `this.parameters`     | `Record<string, any>` | `--world-parameters` JSON. |
| `this.attach(content, mediaTypeOrOptions?)` | function | Attach bytes / strings to the test report (accepts a MIME string or `{ mediaType, fileName }`). |
| `this.log(message)`   | function        | Free-text log line attached to the report. |
| `this.link(url, title?)` | function     | Attach a `text/uri-list` link to the test report. |
| `this.skip()`         | function        | Mark scenario as skipped (throws the `__ferri_skip__` sentinel). |

### Custom World

```ts
setWorldConstructor(class MyWorld {
  constructor({ parameters }: { parameters: Record<string, any> }) {
    this.tenant = parameters.tenant ?? "default";
  }
  tenant: string;
});
```

`setWorldConstructor` is per-VM (last call wins). Fixtures (`page`,
`context`, `browser`, `request`) are augmented onto the instance after
construction.

A cucumber-js World extends the runtime's own base class, which
`@cucumber/cucumber` exports beside `Status` and `DataTable`:

```ts
import { World, Status, DataTable, setWorldConstructor } from "@cucumber/cucumber";

class AcmeWorld extends World {
  tenant = this.parameters.tenant ?? "default";
}
setWorldConstructor(AcmeWorld);
```

`World`'s constructor takes `{ attach, log, parameters }` as cucumber-js's
does. The same module also answers to `cucumber`, the name cucumber-js
was published under before 7.0, so older suites' imports resolve too.

## Step return values

| Return / throw                | Result |
|-------------------------------|--------|
| (nothing) / resolved promise  | **passed** |
| string `"pending"`            | **failed** — pending and undefined steps fail the run unless `--no-strict` is passed, which reports them yellow |
| string `"skipped"` or `this.skip()` | **skipped** |
| throw                         | **failed** — error remapped to original `.ts` / `.js` location via the rolldown source map, including the stack |

## Parameter types

Built-in Cucumber expression parameters:

| Type        | Regex                       | TypeScript |
|-------------|-----------------------------|------------|
| `{string}`  | `"[^"]*" \| '[^']*'`         | `string`   |
| `{int}`     | `[+-]?\d+`                  | `number`   |
| `{float}`   | `[+-]?\d+\.\d+`             | `number`   |
| `{word}`    | `\S+` (non-whitespace)      | `string`   |
| `{}`        | `\S+` (anonymous)           | `string`   |

### Custom parameter type

```ts
defineParameterType({
  name: "color",
  regexp: "red|green|blue",
  transformer: (s: string) => ({ name: s, hex: colorMap[s] }),
});

Given("I pick {color}", async function (color: { hex: string }) {
  // color.hex is "#ff0000" etc.
});
```

`regexp` takes a string or a `RegExp`; its pattern keeps its own regex
semantics inside the expression, so alternations and character classes
match as written. Built-in names (`string`, `int`, `float`, `word`, `{}`)
cannot be redefined, and registering the same name twice is an error —
both are refused at load with a message naming the type.

Type inference: `Given('I have {int} {string}', (count, item) => {})`
gives `count: number, item: string` in TS-aware editors.

## Data tables

A step that ends with a table receives a `DataTable` argument by name:

```gherkin
Given I have these users:
  | name | role  |
  | Ada  | admin |
  | Grace| editor|
```

```ts
Given("I have these users:", async function (table: DataTable) {
  for (const row of table.hashes()) {
    // row = { name: "Ada", role: "admin" }
    await this.request.post("/users", { data: row });
  }
});
```

### `DataTable` methods

| Method            | Returns                              | Notes |
|-------------------|--------------------------------------|-------|
| `raw()`           | `string[][]`                         | All rows including header |
| `rows()`          | `string[][]`                         | Data rows (header excluded) |
| `hashes()`        | `Record<string, string>[]`           | One object per data row, keyed by header |
| `rowsHash()`      | `Record<string, string>`             | Two-column tables → `{key: value, ...}` |
| `transpose()`     | `DataTable`                          | Swap rows / columns |

## Doc strings

A `"""` block after a step is passed as a string argument:

```gherkin
When I send this JSON:
  """json
  { "name": "Ada", "role": "admin" }
  """
```

```ts
When("I send this JSON:", async function (body: string) {
  await this.request.post("/users", { data: JSON.parse(body) });
});
```

Media-type hints (`"""json`, `"""yaml`) are parsed and surfaced in the
report but do not change the value type (always `string`).

## Defaults and globals

```ts
setDefaultTimeout(10000);                   // ms; per-registry default
setDefinitionFunctionWrapper((fn) => fn);   // wrap every step body (retry, trace)
setParallelCanAssign((/* ignored */) => true); // accepted but inert
```

`setParallelCanAssign` is accepted for cucumber-js compat but is inert:
ferridriver parallelises at the test-runner worker level (one VM per
worker), not cucumber-js's per-pickle scheduler.

## Built-in Rust step library

There is a **shipped Rust step library** (`ferridriver-bdd/src/steps/`)
of 144 steps — see [Built-in steps](/bdd/steps). Those are registered
via `#[given]` / `#[when]` macros on the Rust side and merge into the
same registry as your JS / TS steps. A `.feature` file can mix steps
from both languages freely.

## Imports

```ts
import { helper } from "./helpers.js";          // resolved by rolldown
import * as utils from "../shared/utils.ts";    // TS imports work
import semver from "semver";                    // node_modules bundled
```

No bare specifier resolution from inside extensions / steps **outside**
what rolldown can resolve at bundle time. There is no runtime
`require()` and no Node module loader.

## See also

- [BDD overview](/bdd/overview) — Rust + JS, hybrid suites
- [BDD running](/bdd/running) — CLI, reporters, profiles
- [Extensions](/scripting/extensions) — sharing a file between MCP + BDD
- [Sandbox](/scripting/sandbox) — `process`, `fetch`, `fs`, what is absent
