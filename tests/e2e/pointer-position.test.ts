// There is one pointer per page: a locator action leaves it where it acted,
// and `page.mouse` goes on from there, as with Playwright's `Mouse`.
import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

async function board(page: Page) {
  await page.setContent(`<body style="margin:0;height:600px">
    <button id=from style="position:absolute;left:100px;top:100px;width:100px;height:40px">from</button>
    <button id=to style="position:absolute;left:300px;top:200px;width:100px;height:40px">to</button><script>
    window.log = [];
    for (const type of ['mousemove', 'mousedown', 'mouseup'])
      addEventListener(type, e => log.push([type, e.clientX, e.clientY]));
  </script>`);
}

const log = (page: Page) => page.evaluate(() => (window as any).log.splice(0) as [string, number, number][]);

test('page.mouse presses where a locator hovered', async ({ page }) => {
  await board(page);
  await page.locator('#from').hover();
  await page.mouse.down();
  await page.mouse.up();
  expect((await log(page)).slice(-2)).toEqual([['mousedown', 150, 120], ['mouseup', 150, 120]]);
});

test('page.mouse moves on from where a locator clicked', async ({ page }) => {
  await board(page);
  await page.locator('#from').click();
  await log(page);
  await page.mouse.move(350, 220, { steps: 2 });
  expect(await log(page)).toEqual([['mousemove', 250, 170], ['mousemove', 350, 220]]);
});

test('the steps of a click start at the pointer', async ({ page }) => {
  await board(page);
  await page.mouse.move(150, 120);
  await log(page);
  await page.locator('#to').click({ steps: 2 });
  expect((await log(page)).filter(([type]) => type === 'mousemove')).toEqual([['mousemove', 250, 170], ['mousemove', 350, 220]]);
});
