// On a phone a page wider than the screen scrolls inside the visual viewport, and input lands where
// the screen shows it.

import { test, expect, devices } from '@ferridriver/test';

test.skip(({ browserName }) => browserName === 'firefox', 'Firefox emulates no phones');
test.use({ ...devices['Pixel 7'], defaultBrowserType: undefined } as any);

test.beforeEach(({ page }) =>
  page.setContent(`<meta name="viewport" content="width=device-width, initial-scale=1">
    <body style="margin:0"><div style="width:900px;height:100px"></div>
    <button id="target" style="position:absolute;left:500px;top:300px;width:200px;height:200px"></button>
    <script>
      window.log = [];
      for (const type of ['pointermove', 'click'])
        addEventListener(type, e => log.push(type + ' ' + e.target.id));
    </script>`));

test('boundingBox and mouse agree', async ({ page }) => {
  const target = page.locator('#target');
  await target.scrollIntoViewIfNeeded();
  for (const box of [await target.boundingBox(), await (await target.elementHandle())!.boundingBox()]) {
    await page.evaluate(() => ((window as any).log.length = 0));
    await page.mouse.move(1, 1);
    await page.mouse.move(box!.x + 190, box!.y + 100);
    expect(await page.evaluate(() => (window as any).log.at(-1))).toBe('pointermove target');
  }
});

test('actions reach an element that was scrolled to', async ({ page }) => {
  const target = page.locator('#target');
  await target.click();
  await target.click({ position: { x: 195, y: 5 } });
  await target.tap();
  expect(await page.evaluate(() => (window as any).log.filter((entry: string) => entry.startsWith('click')))).toEqual([
    'click target',
    'click target',
    'click target',
  ]);
});
