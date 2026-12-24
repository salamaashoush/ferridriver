// Click, check and hover while the runner listens to every action, as it does
// for each test (packages/playwright-core/src/server/dom.ts, _performPointerAction).

import { test, expect } from '@ferridriver/test';

const failure = (action: Promise<unknown>) => action.then(() => '', (error: Error) => String(error.message));

test('a hidden element is named in the call log of each action', async ({ page }) => {
  await page.setContent('<input type=checkbox id=target style="display:none">');
  const target = page.locator('#target');
  for (const [name, action] of [
    ['click', target.click({ timeout: 300 })],
    ['dblclick', target.dblclick({ timeout: 300 })],
    ['check', target.check({ timeout: 300 })],
    ['hover', target.hover({ timeout: 300 })],
  ] as [string, Promise<void>][]) {
    const message = await failure(action);
    expect(message).toContain('Timeout 300ms exceeded');
    expect(message).toContain("waiting for locator('#target')");
    expect(message).toContain(`attempting ${name} action`);
    expect(message).toContain('element is not visible');
    expect(message).toContain(`retrying ${name} action`);
  }
});

test('a missing element is waited for and never attempted', async ({ page }) => {
  await page.setContent('<p>nothing</p>');
  for (const action of [page.locator('#target').click({ timeout: 200 }), page.locator('#target').hover({ timeout: 200 })]) {
    const message = await failure(action);
    expect(message).toContain("waiting for locator('#target')");
    expect(message).not.toContain('attempting');
  }
});

test('a covered element names what covers it, and is reached once it is gone', async ({ page }) => {
  await page.setContent(`
    <button id=target style="position:absolute;left:0;top:0;width:100px;height:50px">x</button>
    <div id=cover style="position:absolute;left:0;top:0;width:200px;height:200px">cover</div>
    <script>
      window.log = [];
      for (const type of ['mousemove', 'click'])
        document.addEventListener(type, e => log.push(type + ':' + e.target.id));
    </script>`);
  const target = page.locator('#target');
  expect(await failure(target.hover({ timeout: 300 }))).toContain('intercepts pointer events');
  expect(await failure(target.click({ timeout: 300 }))).toContain('intercepts pointer events');
  expect(await page.evaluate(() => (window as any).log)).toEqual([]);
  await page.evaluate(() => { setTimeout(() => document.getElementById('cover')!.remove(), 150); });
  await target.hover();
  await target.click();
  const log: string[] = await page.evaluate(() => (window as any).log);
  expect(new Set(log)).toEqual(new Set(['mousemove:target', 'click:target']));
});

test('hover takes its options', async ({ page }) => {
  await page.setContent(`
    <div id=target style="width:200px;height:100px">x</div>
    <script>
      window.log = [];
      target.addEventListener('mousemove', e => log.push([e.offsetX, e.offsetY, e.shiftKey]));
    </script>`);
  const target = page.locator('#target');
  await target.hover({ trial: true });
  expect(await page.evaluate(() => (window as any).log)).toEqual([]);
  await target.hover({ position: { x: 7, y: 9 }, modifiers: ['Shift'] });
  expect(await page.evaluate(() => (window as any).log)).toEqual([[7, 9, true]]);
  await target.evaluate(element => { element.style.opacity = '0'; element.style.pointerEvents = 'none'; });
  await target.hover({ force: true, position: { x: 11, y: 12 } });
});

test('hover reveals an element of a frame', async ({ page }) => {
  await page.setContent(`<div style="height:60px"></div><iframe style="border:3px solid" srcdoc="
    <div style='height:2000px'></div><button id=target onmouseover='window.over = true'>x</button>"></iframe>`);
  await page.frameLocator('iframe').locator('#target').hover();
  const frame = page.frames()[1];
  expect(await frame.evaluate(() => (window as any).over)).toBe(true);
});

test('strict mode and a non-checkable element fail at once', async ({ page }) => {
  await page.setContent('<button>a</button><button>b</button><p>c</p>');
  for (const action of [page.locator('button').hover(), page.locator('button').click()])
    expect(await failure(action)).toContain('strict mode violation');
  expect(await failure(page.locator('p').check())).toContain('not a checkbox, radio button, or ARIA-checkable element');
});

test('a checkbox that reloads its page is judged in the new one', async ({ page, baseURL }) => {
  await page.route('**/checkbox*', route => route.fulfill({
    contentType: 'text/html',
    body: route.request().url().includes('?on')
      ? '<input type=checkbox id=target checked>'
      : `<input type=checkbox id=target onclick="location.href = '/checkbox?on'">`,
  }));
  await page.goto(`${baseURL}/checkbox`);
  await page.locator('#target').check({ timeout: 5000 });
  await page.waitForURL('**/checkbox?on');
  await expect(page.locator('#target')).toBeChecked();
});

test('an element handed to an action keeps no mark of it', async ({ page }) => {
  await page.setContent('<input id=target type=checkbox><input id=text>');
  await page.locator('#target').click();
  await page.locator('#target').uncheck();
  await page.locator('#target').hover();
  await page.locator('#text').press('a');
  expect(await page.evaluate(() => '__ferridriver_marked_targets__' in window)).toBe(false);
});
