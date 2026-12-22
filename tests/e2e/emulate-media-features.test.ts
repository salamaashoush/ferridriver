// `page.emulateMedia` and the context options of the same names, for every feature Playwright has.

import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

const matches = (page: Page, query: string) => page.evaluate(q => matchMedia(q).matches, query);
const features = [
  ['reducedMotion', 'reduce', '(prefers-reduced-motion: reduce)'],
  ['forcedColors', 'active', '(forced-colors: active)'],
  ['contrast', 'more', '(prefers-contrast: more)'],
  ['colorScheme', 'dark', '(prefers-color-scheme: dark)'],
  ['media', 'print', 'print'],
] as const;

for (const [name, value, query] of features) {
  test(`emulateMedia ${name}`, async ({ page }) => {
    await page.route('**/*', route => route.fulfill({ contentType: 'text/html', body: '<p>x</p>' }));
    expect(await matches(page, query)).toBe(false);
    await page.emulateMedia({ [name]: value });
    expect(await matches(page, query)).toBe(true);
    await page.goto('https://example.com/');
    expect(await matches(page, query)).toBe(true);
    await page.goto('https://other.example.org/');
    expect(await matches(page, query)).toBe(true);
    await page.emulateMedia({});
    expect(await matches(page, query)).toBe(true);
    await page.emulateMedia({ [name]: null });
    // The colour scheme goes back to the machine's, which may be dark.
    if (name !== 'colorScheme') expect(await matches(page, query)).toBe(false);
  });

  if (name === 'media') continue;
  test(`a context with ${name}`, async ({ browser }) => {
    const context = await browser.newContext({ [name]: value });
    const [one, two] = [await context.newPage(), await context.newPage()];
    expect(await matches(one, query)).toBe(true);
    expect(await matches(two, query)).toBe(true);
    const other = await (await browser.newContext()).newPage();
    expect(await matches(other, query)).toBe(false);
    await other.context().close();
    await context.close();
  });
}
