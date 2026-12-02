---
title: Migrating from WebdriverIO
description: Run existing WebdriverIO 7 Cucumber suites on ferridriver bdd without rewriting step definitions or page objects using the ferridriver-wdio extension.
---

# Migrating from WebdriverIO

A WebdriverIO 7 suite built on `@wdio/cucumber-framework` can run directly on `ferridriver bdd` without rewriting its step definitions or page objects.

The `ferridriver-wdio` extension package (located under `extensions/wdio` in the repository) provides the module specifiers a WebdriverIO suite imports:

| Specifier | What it provides |
|---|---|
| `webdriverio`, `@wdio/globals` | `browser`, `driver`, `$`, `$$` |
| `expect-webdriverio` | `expect` with WebdriverIO matchers and `setOptions` |
| `@testing-library/webdriverio` | `setupBrowser`, `within`, `configure` |
| `@wdio/utils` | `UNICODE_CHARACTERS` |
| `@wdio/cucumber-framework` | Cucumber step and hook registrars |

The extension also installs `browser`, `$`, `$$`, and `expect` as globals and disables ferridriver's built-in step library so your suite's own step definitions do not collide with it.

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

- `baseUrl` — base URL for relative `browser.url(...)` calls.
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
| `=Link text`, `*=Partial`, `h1=Text`, `div.class*=Text` | Translated to the equivalent XPath expression |
| `a >>> b` | `a b` (Playwright's CSS engine already pierces shadow roots) |
| `isDisplayed`, `isClickable`, `isDisplayedInViewport`, `isFocused` | WebdriverIO's own in-page check scripts, preserving existing visibility verdicts |
| `getText` | Rendered visible text (empty string when the element is not displayed) |
| `click({ x, y })` | Pointer offsets from the element's center |
| `moveTo({ xOffset, yOffset })` | Pointer offsets from the element's top-left corner (WebdriverIO 7 convention) |
| `setValue`, `addValue` | Focus + key presses; file inputs receive the file path directly |
| `browser.keys`, `performActions`, `releaseActions` | W3C input actions replayed tick-by-tick over Playwright's mouse and keyboard |
| `execute`, `executeAsync` | `evaluate` in the active frame with spread arguments and element handles |
| `switchToFrame`, `switchToParentFrame` | Frame stack applied to all subsequent commands |
| `getWindowHandles`, `switchToWindow`, `switchWindow`, `newWindow` | Mapped to pages within the current `BrowserContext` |
| `waitUntil`, `waitForDisplayed`, `waitForExist`, ... | Polling with WebdriverIO's configured timeouts and error messages |
| `addCommand`, `overwriteCommand` | Registered on `browser` or on every element instance |

`expect(element)`, `expect(browser)`, and `expect($$(...))` use `expect-webdriverio` matchers with a 2 s default wait; all other values delegate to the runtime's Jest-compatible `expect`. Testing Library queries resolve roles and labels through Playwright's selector engines and text, test IDs, placeholders, titles, alt text, and display values using `dom-testing-library` rules.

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
- `aria/`, `-android`, and `-ios` selector strategies
- `react$` component queries
- Classic alert commands (`acceptAlert` and related methods)
- `@wdio/mocha-framework` suites

Calling an unimplemented command fails immediately with a `not a function` error naming the missing method rather than silently misbehaving.
:::
