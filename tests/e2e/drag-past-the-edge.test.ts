// People do pull things past the edge of the window.

import { test, expect } from '@ferridriver/test';
import { overBidi } from './helpers/projects';

test('the mouse may leave the window during a drag', async ({ page, browserName }) => {
  test.skip(browserName === 'firefox' && !overBidi(), "Playwright's Firefox takes the mouse off the page at its edge");
  await page.setContent(`<body style="margin:0;height:500px"><script>
    window.log = [];
    for (const type of ['pointerdown', 'pointermove', 'pointerup', 'mouseup', 'click'])
      addEventListener(type, e => log.push(type + ' ' + Math.floor(e.clientX) + ' ' + e.buttons));
  </script>`);
  const log = () => page.evaluate(() => (window as any).log.splice(0));
  await page.mouse.move(100, 100);
  await page.mouse.down();
  await page.mouse.move(-10, 100);
  expect(await log()).toEqual(['pointermove 100 0', 'pointerdown 100 1', 'pointermove -10 1']);
  await page.mouse.move(10, 100, { steps: 2 });
  expect(await log()).toEqual(['pointermove 0 1', 'pointermove 10 1']);
  await page.mouse.move(-20, 100);
  await page.mouse.up();
  const released = await log();
  expect(released.filter((entry: string) => entry.startsWith('pointerup'))).toEqual(['pointerup -20 0']);
  expect(released.filter((entry: string) => entry.startsWith('mouseup'))).toEqual(['mouseup -20 0']);
  await page.mouse.move(50, 50);
  await page.mouse.click(60, 60);
  expect(await log()).toEqual(['pointermove 50 0', 'pointermove 60 0', 'pointerdown 60 1', 'pointerup 60 0', 'mouseup 60 0', 'click 60 0']);
});
