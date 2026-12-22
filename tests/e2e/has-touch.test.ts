import { test, expect } from '@ferridriver/test';

test('a context with hasTouch has touch events and taps', async ({ browser }) => {
  const context = await browser.newContext({ hasTouch: true });
  const page = await context.newPage();
  await page.route('**/*', route =>
    route.fulfill({ contentType: 'text/html', body: `<button style="width:100px;height:100px">x</button>` }));
  for (const url of ['https://example.com/', 'https://other.example.org/']) {
    await page.goto(url);
    expect(await page.evaluate(() => 'ontouchstart' in window)).toBe(true);
    await page.evaluate(() => {
      (window as any).log = [];
      for (const type of ['touchstart', 'touchend', 'click']) addEventListener(type, () => (window as any).log.push(type));
    });
    await page.locator('button').tap();
    expect(await page.evaluate(() => (window as any).log)).toEqual(['touchstart', 'touchend', 'click']);
  }
  await context.close();
});

test('a context without it has none', async ({ page, browserName }) => {
  test.skip(browserName === 'webkit', 'WebKit always has them');
  expect(await page.evaluate(() => 'ontouchstart' in window)).toBe(false);
});
