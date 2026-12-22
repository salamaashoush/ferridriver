// A page can tell whether its own code cancelled `contextmenu`.

import { test, expect } from '@ferridriver/test';

test.beforeEach(async ({ page }) => {
  await page.route('**/*', route => route.fulfill({ contentType: 'text/html', body: '<p>x</p>' }));
  await page.goto('https://example.com/');
});

test('a dispatched event is not prevented by itself', async ({ page }) => {
  const dispatched = await page.evaluate(() =>
    document.querySelector('p')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
  expect(dispatched).toBe(true);
});

test('a right click is prevented only by the page, and the mouse works after it', async ({ page }) => {
  await page.evaluate(() => {
    const log: unknown[] = ((window as any).log = []);
    let cancel = false;
    addEventListener('contextmenu', event => {
      log.push(event.defaultPrevented);
      if (cancel) event.preventDefault();
      cancel = true;
      log.push(event.defaultPrevented);
    });
    addEventListener('click', () => log.push('click'));
  });
  const p = page.locator('p');
  await p.click({ button: 'right' });
  await p.click({ button: 'right' });
  await p.click();
  expect(await page.evaluate(() => (window as any).log)).toEqual([false, false, false, true, 'click']);
});
