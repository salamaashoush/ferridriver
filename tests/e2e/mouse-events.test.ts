// What the page hears of `page.mouse`, which Playwright makes the same in every browser
// (packages/playwright-core/src/server/input.ts).

import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

async function listen(page: Page, ...types: string[]) {
  await page.setContent(`<body style="margin:0;height:500px"><script>
    window.log = [];
    for (const type of ${JSON.stringify(types)})
      addEventListener(type, e => log.push(type.includes('move') ? Math.floor(e.clientX) : type + e.detail));
  </script>`);
}
const log = (page: Page) => page.evaluate(() => (window as any).log);

test('click sends clickCount clicks', async ({ page }) => {
  await listen(page, 'mousedown', 'mouseup', 'click', 'dblclick');
  await page.mouse.click(50, 50, { clickCount: 3 });
  expect(await log(page)).toEqual([
    'mousedown1', 'mouseup1', 'click1',
    'mousedown2', 'mouseup2', 'click2', 'dblclick2',
    'mousedown3', 'mouseup3', 'click3',
  ]);
});

test('click with a delay counts the same', async ({ page }) => {
  await listen(page, 'click', 'dblclick');
  await page.mouse.click(50, 50, { clickCount: 2, delay: 20 });
  expect(await log(page)).toEqual(['click1', 'click2', 'dblclick2']);
});

test('dblclick counts anew right after a click', async ({ page }) => {
  await listen(page, 'click', 'dblclick');
  await page.mouse.click(50, 50);
  await page.mouse.dblclick(50, 50);
  expect(await log(page)).toEqual(['click1', 'click1', 'click2', 'dblclick2']);
});

test('dblclick takes the button', async ({ page }) => {
  await listen(page, 'auxclick', 'click');
  await page.mouse.dblclick(50, 50, { button: 'middle' });
  expect(await log(page)).toEqual(['auxclick1', 'auxclick2']);
});

test('steps is the number of moves', async ({ page }) => {
  await listen(page, 'pointermove');
  await page.mouse.move(50, 50);
  await page.mouse.move(100, 50, { steps: 2 });
  await page.mouse.move(0, 50, { steps: 5 });
  expect(await log(page)).toEqual([50, 75, 100, 80, 60, 40, 20, 0]);
});

test('a click arrives in its steps', async ({ page, browserName }) => {
  test.fixme(browserName === 'chromium', 'the moves are sent at once, and Chromium merges them');
  test.fixme(browserName === 'webkit', 'the WebKit backend sends one move whatever the steps');
  await page.setContent(`<body style="margin:0;height:500px">
    <button id=target style="position:absolute;left:200px;top:100px;width:100px;height:60px">x</button><script>
    window.log = [];
    for (const type of ['mousemove', 'mousedown', 'mouseup', 'click'])
      addEventListener(type, e => log.push(type === 'mousemove' ? e.clientX : type));
  </script>`);
  for (const delay of [0, 20]) {
    const options: object = { steps: 5, delay };
    await page.locator('#target').click(options);
    expect(await log(page)).toEqual([50, 100, 150, 200, 250, 'mousedown', 'mouseup', 'click']);
    await page.evaluate(() => { (window as any).log = []; });
  }
});

test('a half pixel is the pixel it lies in', async ({ page }) => {
  await listen(page, 'pointermove');
  await page.mouse.move(100, 50);
  await page.mouse.move(200.5, 50);
  await page.mouse.move(200, 50);
  await page.mouse.move(10.9, 50);
  const seen = await log(page);
  expect(seen.filter((x: number, i: number) => x !== seen[i - 1])).toEqual([100, 200, 10]);
});
