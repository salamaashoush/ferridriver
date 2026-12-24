// `waitForFunction` polls inside the page, as Playwright's does
// (packages/playwright-core/src/server/frames.ts, waitForFunctionExpression).

import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

type Counting = { calls: number; at: number[]; ready?: string };

const calls = (page: Page): Promise<number> => page.evaluate(() => (window as any).calls);
const failure = (wait: Promise<unknown>) => wait.then(() => '', (error: Error) => `${error.name}: ${error.message}`);

test.beforeEach(async ({ page }) => {
  await page.setContent('<div id=there>x</div><script>window.calls = 0; window.at = [];</script>');
});

test('the predicate is not called again once it is truthy', async ({ page }) => {
  const first = await page.waitForFunction(() => 10 + ++(window as unknown as Counting).calls);
  expect(await first.jsonValue()).toBe(11);
  const later = await page.waitForFunction(() => {
    const w = window as unknown as Counting;
    return ++w.calls >= 5 && `call ${w.calls}`;
  });
  expect(await later.jsonValue()).toBe('call 5');
  await page.waitForTimeout(100);
  expect(await calls(page)).toBe(5);
});

test('an interval is kept between two calls', async ({ page }) => {
  await page.waitForFunction(() => {
    const w = window as unknown as Counting;
    w.at.push(performance.now());
    return w.at.length === 4;
  }, undefined, { polling: 80 });
  const at: number[] = await page.evaluate(() => (window as any).at);
  expect(at.length).toBe(4);
  for (let i = 1; i < at.length; i++) expect(at[i] - at[i - 1]).toBeGreaterThanOrEqual(75);
});

test('an expression is evaluated anew for each call', async ({ page }) => {
  await page.evaluate(() => { setTimeout(() => { (window as any).ready = 'yes'; }, 100); });
  const handle = await page.waitForFunction('window.ready');
  expect(await handle.jsonValue()).toBe('yes');
  const counted = await page.waitForFunction('++window.calls >= 3 && window.calls // done');
  expect(await counted.jsonValue()).toBe(3);
});

test('an async predicate is called once and awaited', async ({ page }) => {
  const handle = await page.waitForFunction(async () => {
    (window as any).calls++;
    await new Promise(done => setTimeout(done, 50));
    return 'awaited';
  });
  expect(await handle.jsonValue()).toBe('awaited');
  expect(await calls(page)).toBe(1);
  expect(await failure(page.waitForFunction(() => Promise.reject(new Error('rejected oh'))))).toContain('rejected oh');
});

test('a predicate that throws ends the wait', async ({ page }) => {
  expect(await failure(page.waitForFunction(() => { throw new Error('thrown at once'); }))).toContain('thrown at once');
  expect(await failure(page.waitForFunction(() => {
    if (++(window as any).calls === 3) throw new Error('thrown later');
  }))).toContain('thrown later');
  await page.waitForTimeout(100);
  expect(await calls(page)).toBe(3);
});

test('a predicate that throws ends the wait whatever the error says', async ({ page }) => {
  await page.setContent('<iframe srcdoc="<p>in</p>"></iframe><b>x</b>');
  const frame = page.frames()[1];
  await frame.waitForSelector('p');
  for (const words of ['item not found', 'Execution context was destroyed', 'the widget is detached']) {
    const thrower = (...args: any[]) => { throw new Error(args[args.length - 1]); };
    for (const wait of [
      page.waitForFunction(thrower, words),
      frame.waitForFunction(thrower, words),
      page.locator('b').waitForFunction(thrower, words),
      page.locator('b').evaluate(thrower, words),
    ]) expect(await failure(wait)).toContain(words);
  }
});

test('a locator predicate that throws later ends the wait', async ({ page }) => {
  const wait = page.locator('#there').waitForFunction(() => {
    if (++(window as any).calls === 3) throw new Error('thrown later, not found');
  });
  expect(await failure(wait)).toContain('thrown later, not found');
  await page.waitForTimeout(100);
  expect(await calls(page)).toBe(3);
});

test('a timeout stops the predicate', async ({ page }) => {
  for (const polling of ['raf', 20] as const) {
    const message = await failure(page.waitForFunction(() => { (window as any).calls++; }, undefined, { timeout: 250, polling }));
    expect(message).toContain('Timeout 250ms exceeded');
    const stopped = await calls(page);
    expect(stopped).toBeGreaterThan(1);
    await page.waitForTimeout(150);
    expect(await calls(page)).toBe(stopped);
  }
});

test('an abort signal stops the predicate', async ({ page }) => {
  const controller = new AbortController();
  const wait = failure(page.waitForFunction(() => { (window as any).calls++; }, undefined, { signal: controller.signal }));
  await expect.poll(() => calls(page)).toBeGreaterThan(1);
  controller.abort(new Error('enough'));
  expect(await wait).toContain('enough');
  await page.waitForTimeout(50);
  const stopped = await calls(page);
  await page.waitForTimeout(150);
  expect(await calls(page)).toBe(stopped);
});

test('an element and an argument cross the wire', async ({ page }) => {
  const handle = await page.waitForFunction((id: string) => document.getElementById(id), 'there');
  expect(await handle.asElement()!.textContent()).toBe('x');
  const same = await page.waitForFunction((element: Element) => element.id, handle);
  expect(await same.jsonValue()).toBe('there');
});

test('a strict content security policy does not stop it', async ({ page, baseURL }) => {
  await page.route('**/csp', route => route.fulfill({
    contentType: 'text/html',
    headers: { 'content-security-policy': "script-src 'self'" },
    body: '<title>strict</title>',
  }));
  await page.goto(`${baseURL}/csp`);
  // Stock Firefox evaluates nothing under such a policy.
  const evaluated = await failure(page.evaluate(() => { (window as any).calls = 0; }));
  const waited = [
    await failure(page.waitForFunction(() => ++(window as any).calls === 4)),
    await failure(page.waitForFunction('++window.calls === 8')),
  ];
  expect(waited).toEqual([evaluated, evaluated]);
  expect(test.info().project.name === 'firefox-bidi' || evaluated === '').toBe(true);
});

test('a wait outlives the documents it started in', async ({ page, baseURL }) => {
  const landed = `${baseURL}/fx/landed`;
  const other = landed.replace('127.0.0.1', 'localhost');
  const wait = page.waitForFunction(() => (window as any).ready);
  for (const url of [landed, `${landed}?again`, other]) await page.goto(url);
  await page.evaluate(() => { (window as any).ready = location.host; });
  expect(await (await wait).jsonValue()).toBe(new URL(other).host);
});

test('a wait outlives the content of the page', async ({ page }) => {
  const wait = page.waitForFunction(() => document.querySelector('#late')?.textContent);
  await page.waitForTimeout(50);
  await page.setContent('<p id=late>rewritten</p>');
  expect(await (await wait).jsonValue()).toBe('rewritten');
});

test('a wait in a frame outlives its documents', async ({ page, baseURL }) => {
  await page.goto(`${baseURL}/fx/landed`);
  await page.setContent('<iframe></iframe>');
  const frame = page.frames()[1];
  const wait = frame.waitForFunction(() => (window as any).ready);
  await page.waitForTimeout(50);
  await frame.goto(`${baseURL}/fx/landed`);
  await frame.evaluate(() => { (window as any).ready = 'in the frame'; });
  expect(await (await wait).jsonValue()).toBe('in the frame');
});

test('a wait in a frame that goes away fails', async ({ page }) => {
  await page.setContent('<iframe></iframe>');
  const frame = page.frames()[1];
  const wait = failure(frame.waitForFunction(() => false, undefined, { timeout: 10_000 }));
  await page.waitForTimeout(50);
  const started = Date.now();
  await page.locator('iframe').evaluate(element => element.remove());
  expect(await wait).toContain('Frame was detached');
  expect(Date.now() - started).toBeLessThan(8_000);
});

test('closing the page ends the wait', async ({ context }) => {
  const page = await context.newPage();
  const wait = failure(page.waitForFunction(() => false, undefined, { timeout: 10_000 }));
  await page.waitForTimeout(50);
  const started = Date.now();
  await page.close();
  expect(await wait).not.toBe('');
  expect(Date.now() - started).toBeLessThan(5_000);
});

test('a page clock that stands still does not hold it', async ({ page, baseURL }) => {
  await page.clock.install({ time: 0 });
  await page.goto(`${baseURL}/fx/landed`);
  await page.clock.pauseAt(1000);
  for (const polling of ['raf', 20] as const) {
    await page.evaluate(() => { (window as any).calls = 0; });
    await page.waitForFunction(() => ++(window as any).calls === 4, undefined, { polling, timeout: 3_000 });
  }
});
