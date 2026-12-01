# Coming from WebdriverIO

A WebdriverIO 7 suite written for `@wdio/cucumber-framework` runs on
`ferridriver bdd` without editing its step definitions or page objects.
The `ferridriver-wdio` extension package, which ships in the repository
under `extensions/wdio`, supplies what such a suite imports:

| Specifier | What it serves |
|---|---|
| `webdriverio`, `@wdio/globals` | `browser`, `driver`, `$`, `$$` |
| `expect-webdriverio` | `expect` with WebdriverIO's matchers, and `setOptions` |
| `@testing-library/webdriverio` | `setupBrowser`, `within`, `configure` |
| `@wdio/utils` | `UNICODE_CHARACTERS` |
| `@wdio/cucumber-framework` | the cucumber registrars |

It also installs `browser`, `$`, `$$` and `expect` as globals, which is
how a WebdriverIO suite reaches them, and turns off ferridriver's
built-in step library, since a WebdriverIO suite brings its own.

```toml
# ferridriver.toml, next to the suite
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

`worldParameters.wdio` is the suite's `wdio.conf` for whatever the
steps read: every key lands on `browser.config`, and the shim reads
`baseUrl`, `waitforTimeout`, `waitforInterval`, `cucumberOpts.timeout`
(the step timeout, 60s when unset, as WebdriverIO's cucumber framework
has it) and `downloadsDir` (where every download is saved under the
name the browser suggests, as Chrome's `download.default_directory`
puts it).

## What maps onto what

Every WebdriverIO element is a Playwright locator taking the FIRST
match. WebdriverIO never complains about a second match; Playwright's
strict mode would. An element remembers the frame it was found in, as a
WebDriver element reference belongs to its browsing context.

| WebdriverIO | ferridriver |
|---|---|
| CSS, `//xpath`, `(//xpath)[1]`, `./relative` | the same selector; an absolute XPath from an element still searches the whole document, as WebDriver does |
| `=Link text`, `*=Partial`, `h1=Text`, `div.class*=Text` | the equivalent XPath |
| `a >>> b` | `a b`: Playwright's CSS already pierces shadow roots |
| `isDisplayed`, `isClickable`, `isDisplayedInViewport`, `isFocused` | WebdriverIO's own in-page scripts, so a visibility verdict is the one the suite got before |
| `getText` | the rendered text, empty for an element that is not displayed |
| `click({ x, y })` | offsets from the element's centre |
| `moveTo({ xOffset, yOffset })` | offsets from its top-left corner (WebdriverIO 7) |
| `setValue`, `addValue` | key presses after focus; a file input receives the path instead |
| `browser.keys`, `performActions`, `releaseActions` | W3C input actions over Playwright's mouse and keyboard, tick by tick |
| `execute`, `executeAsync` | `evaluate` in the current frame, arguments spread, elements passed as handles |
| `switchToFrame`, `switchToParentFrame` | a frame stack every later command resolves against |
| `getWindowHandles`, `switchToWindow`, `switchWindow`, `newWindow` | the context's pages |
| `waitUntil`, `waitForDisplayed`, `waitForExist`, ... | polling with WebdriverIO's timeouts and messages |
| `addCommand`, `overwriteCommand` | the same, on `browser` or on every element |

`expect(element)`, `expect(browser)` and `expect($$(...))` get
expect-webdriverio's matchers, with its 2s default wait; anything else
goes to the runtime's Jest-shaped `expect`. Testing-library queries
match roles and labels through Playwright's engines, and text, test ids,
placeholders, titles, alt text and display values with
dom-testing-library's own rules.

## What a suite's helpers need

A suite usually leans on a helper package of its own, for logging in,
seeding data or reading an inbox. That belongs in a second extension
package that provides the helper's specifier and registers its commands
on the shim's `browser`:

```ts
// acme-wdio/src/install.ts
import { Given } from "@cucumber/cucumber";
import { browser } from "ferridriver-wdio";

browser.addCommand("acmeLogin", async (user: string) => {
  await browser.url(`/login?as=${user}`);
});

Given("I am logged in as {string}", async function (user: string) {
  await browser.acmeLogin(user);
});
```

List it after `ferridriver-wdio` in `extensions`, so its commands are on
`browser` before the suite's steps run.

## Not supported

`browser.mock` and other network interception, the `aria/`, `-android`
and `-ios` selector strategies, `react$`, alerts (`acceptAlert` and
friends), and `@wdio/mocha-framework` suites. A WebdriverIO command the
shim lacks fails as `not a function` naming it, rather than doing
something else.
