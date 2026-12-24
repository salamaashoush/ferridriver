// A function a page exposes answers to that page alone.

import { expect, test } from '@ferridriver/test';

test('two pages expose their own function under one name', async ({ context, page }) => {
  const other = await context.newPage();
  for (const one of [page, other]) await one.goto('/fx/landed');
  await page.exposeFunction('whoAmI', () => 'first');
  await other.exposeFunction('whoAmI', () => 'second');
  expect(await page.evaluate('window.whoAmI()')).toBe('first');
  expect(await other.evaluate('window.whoAmI()')).toBe('second');
  await other.close();
  expect(await page.evaluate('window.whoAmI()')).toBe('first');
});

test('two contexts expose their own binding under one name', async ({ browser, baseURL }) => {
  const contexts = await Promise.all([browser.newContext(), browser.newContext()]);
  try {
    const disposables = [];
    const pages = [];
    for (const [index, context] of contexts.entries()) {
      disposables.push(await context.exposeBinding('whichContext', () => index));
      const page = await context.newPage();
      await page.goto(`${baseURL}/fx/landed`);
      pages.push(page);
    }
    expect(await pages[0].evaluate('window.whichContext()')).toBe(0);
    expect(await pages[1].evaluate('window.whichContext()')).toBe(1);
    await disposables[1].dispose();
    expect(await pages[0].evaluate('window.whichContext()')).toBe(0);
  } finally {
    for (const context of contexts) await context.close();
  }
});
