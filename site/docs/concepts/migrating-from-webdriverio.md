---
title: Migrating from WebdriverIO
description: Run existing WebdriverIO 7 Cucumber suites on ferridriver bdd without rewriting step definitions or page objects using the ferridriver-wdio extension.
---

# Migrating from WebdriverIO

A WebdriverIO 7 suite built on `@wdio/cucumber-framework` can run directly on `ferridriver bdd` without rewriting its step definitions or page objects.

## Quick 3-step migration

1. **Point `ferridriver.toml` at `extensions/wdio` and your existing suite.** Mirror your `wdio.conf.ts` paths and timeouts under `[test]` and `[test.worldParameters.wdio]`:

```ts title="wdio.conf.ts"
export const config = {
  baseUrl: 'https://app.example.com',
  specs: ['./test/features/**/*.feature'],
  waitforTimeout: 30000,
  cucumberOpts: {
    require: ['./test/steps/**/*.ts', './test/support/world.ts'],
    timeout: 60000,
  },
};
```

```toml title="ferridriver.toml"
extensions = ["../path/to/ferridriver/extensions/wdio"]

[test]
features = ["test/features/**/*.feature"]
steps = ["test/steps/**/*.ts", "test/support/world.ts"]

[test.worldParameters.wdio]
baseUrl = "https://app.example.com"
waitforTimeout = 30000
cucumberOpts = { timeout = 60000 }
```

2. **Run `ferridriver bdd`.** Your existing step definitions, page objects, `$` / `$$` selectors, `expect-webdriverio` assertions, and `@testing-library/webdriverio` queries run without Node.js.
3. **Migrate incrementally at your own pace.** Mix existing WebdriverIO steps with new Playwright-style steps or compiled Rust `#[given]` steps in the same suite.

## Provided modules and defaults

The `ferridriver-wdio` extension package (located under `extensions/wdio` in the repository) provides the module specifiers a WebdriverIO suite imports:

| Specifier | What it provides |
|---|---|
| `webdriverio` | `browser`, `$`, `$$`, `Key` |
| `@wdio/globals` | `browser`, `driver`, `$`, `$$`, `expect` |
| `expect-webdriverio` | `expect` with WebdriverIO matchers and `setOptions` |
| `@testing-library/webdriverio` | `setupBrowser`, `within`, `getQueriesForElement`, `configure` |
| `@wdio/utils` | `UNICODE_CHARACTERS` |
| `@wdio/cucumber-framework` | Cucumber step and hook registrars |
| `ferridriver-wdio` | `browser`, `$`, `$$`, `expect`, `Key`, `UNICODE_CHARACTERS`, `WdioBrowser`, `WdioElement`, `config`, `bind`, `unbind`, `waitUntil`, `setOptions`, `setupBrowser`, `within`, `getQueriesForElement`, `configure` |

The extension installs `browser`, `driver`, `$`, `$$`, and `expect` as globals. It also automatically sets `builtinSteps = false` (so ferridriver's built-in step library does not collide with your own step definitions) and `isolate = "feature"` (giving each feature file a fresh VM, matching WebdriverIO's per-spec worker isolation for stateful page objects).

## Configuration

Add the `ferridriver-wdio` extension and mirror the keys your steps read from `wdio.conf` under `[test.worldParameters.wdio]`:

```toml title="ferridriver.toml"
extensions = ["../path/to/ferridriver/extensions/wdio"]

[test]
features = ["test/features/**/*.feature"]
steps = ["test/steps/**/*.ts", "test/support/world.ts"]

[test.worldParameters.wdio]
baseUrl = "https://app.example.com"
waitforTimeout = 30000
cucumberOpts = { timeout = 60000 }
downloadsDir = "tmp/downloads"
```

Every key under `worldParameters.wdio` is exposed on `browser.config`. The shim reads:

- `baseUrl` — base URL for relative `browser.url(...)` calls (automatically falls back to `[test.use].baseURL` when omitted).
- `waitforTimeout` and `waitforInterval` — default polling limits for `waitFor*` commands.
- `cucumberOpts.timeout` — step timeout (defaults to `60000` ms when omitted, matching `@wdio/cucumber-framework`).
- `downloadsDir` — destination folder where downloads are saved using the browser's suggested filename.

## How WebdriverIO APIs map to ferridriver

:::note First-match semantics instead of strict mode
Every WebdriverIO element maps to a Playwright locator taking the *first* match. WebdriverIO never errors when multiple nodes match a selector, whereas Playwright strict mode would. Each element also remembers the frame it was queried in, matching WebDriver browsing-context semantics.
:::

| WebdriverIO API | ferridriver mapping |
|---|---|
| CSS, `//xpath`, `(//xpath)[1]`, `./relative` | Same selector; absolute XPath from a child element still searches the whole document as in WebDriver |
| Chained CSS (`el.$('.wrapper .target')`) | Uses the `wdio-css` selector engine with DOM `querySelectorAll` semantics rather than Playwright's scoped CSS |
| `=Link text`, `*=Partial`, `h1=Text`, `div.class*=Text` | Translated to the equivalent XPath expression |
| `id=...`, `<tag>`, `$(() => ...)`, `$$(() => ...)` | ID lookup, tag-name query, and in-page function selectors evaluated in the active frame |
| `a >>> b` | `a b` (Playwright's CSS engine already pierces shadow roots) |
| `$$(...)` (`ElementArray`) | Pre-await chaining (`$$(s)[i]`, `$$(s).length`, `$$(s).at(i)`, `for await (const el of $$(s))`), async `.map` / `.filter` / `.find` / `.forEach` / `.some` / `.every`, plus lazy `WdioElement` fallbacks for out-of-bounds indexed calls (for example, `$$(s)[i].waitForExist()` or `.isExisting()`) |
| `isDisplayed`, `isClickable`, `isDisplayedInViewport`, `isFocused` | WebdriverIO's own in-page check scripts, preserving existing visibility verdicts |
| `getText` | Rendered visible text (empty string when the element is not displayed) |
| `click()`, `click({ x, y })` | Smart centering and WebDriver verdicts: avoids unnecessary scroll jumps when already in view and unobstructed (preserving hover menus that close on scroll), centers offscreen or obstructed elements (`block: 'center'`), and reports WebDriver-style `"element click intercepted"` / `"element not interactable"` verdicts instead of hanging on looping animations; pointer offsets apply from the element's center |
| `moveTo({ xOffset, yOffset })` | Pointer offsets from the element's top-left corner (WebdriverIO 7 convention) |
| `setValue`, `addValue` | Focus + key presses; file inputs receive the file path directly |
| `browser.keys`, `performActions`, `releaseActions` | W3C input actions replayed tick-by-tick over Playwright's mouse and keyboard |
| `execute`, `executeAsync` | `evaluate` in the active frame with spread arguments and element handles |
| `switchToFrame`, `switchToParentFrame` | Frame stack applied to all subsequent commands |
| `getWindowHandles`, `switchToWindow`, `switchWindow`, `newWindow` | Mapped to pages within the current `BrowserContext` |
| `waitUntil`, `waitForDisplayed`, `waitForExist`, ... | Polling with WebdriverIO's configured timeouts and error messages |
| `addCommand`, `overwriteCommand` | Registered on `browser` or on every element instance |

`expect(element)`, `expect(browser)`, and `expect($$(...))` use `expect-webdriverio` matchers with a 2 s default wait; all other values delegate to the runtime's Jest-compatible `expect`. Testing Library queries resolve roles and labels through Playwright's selector engines and text, test IDs, placeholders, titles, alt text, and display values using `dom-testing-library` rules.

**Optional regex capture groups:** Unmatched optional regex groups in Cucumber and WebdriverIO step definitions arrive as `null` (while matched empty captures remain `""`), matching `@cucumber/cucumber` and `@wdio/cucumber-framework`.

## Wiring custom suite helpers

Most WebdriverIO suites rely on an internal helper package (for authentication, seeding data, or reading test emails). Package that helper as a second ferridriver extension that registers custom commands on the shim's `browser`:

```ts title="acme-wdio/src/install.ts"
import { Given } from '@cucumber/cucumber';
import { browser } from 'ferridriver-wdio';

browser.addCommand('acmeLogin', async (user: string) => {
  await browser.url(`/login?as=${user}`);
});

Given('I am logged in as {string}', async function (user: string) {
  await browser.acmeLogin(user);
});
```

List your helper extension *after* `ferridriver-wdio` in `extensions` so its custom commands attach to `browser` before step definitions execute.

## Unsupported features

:::warning Known WebdriverIO shim gaps
The following WebdriverIO features are not implemented in `ferridriver-wdio`:

- `browser.mock` and WebdriverIO-style network interception
- `aria/`, `-android`, `-ios`, `android=`, `ios=`, and `~` (accessibility ID) selector strategies
- `react$` component queries
- Classic alert commands (`acceptAlert` and related methods)
- `@wdio/mocha-framework` suites

Calling an unimplemented command fails immediately with a `not a function` error naming the missing method rather than silently misbehaving.
:::
