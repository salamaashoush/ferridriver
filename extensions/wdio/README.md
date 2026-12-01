# ferridriver-wdio

Runs WebdriverIO 7 + Cucumber suites on `ferridriver bdd`: `browser`,
`$`, `$$`, expect-webdriverio's matchers and
`@testing-library/webdriverio`'s queries over Playwright locators.

Usage and the mapping from each WebdriverIO command are in
[Coming from WebdriverIO](../../site/docs/concepts/migrating-from-webdriverio.md).

The package's own suite runs WebdriverIO-shaped steps against a static
fixture:

```sh
cd extensions/wdio/test && ferridriver bdd
```
