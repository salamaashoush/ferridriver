// `page.waitForEvent` with a predicate and a limit of its own.

import { test, expect, type Page } from '@ferridriver/test';
import { fxWsUrl } from './helpers/server';
import { overBidi } from './helpers/projects';

test('a timeout of 0 waits without a limit for the event the predicate takes', async ({ page }) => {
  const second = page.waitForEvent('console', { predicate: message => message.text() === 'second', timeout: 0 });
  await page.evaluate(() => {
    console.log('first');
    setTimeout(() => console.log('second'), 200);
  });
  expect((await second).text()).toBe('second');
});

test('a timeout of 0 waits without a limit for the response the predicate takes', async ({ page }) => {
  await page.goto('/fx/landed');
  const users = page.waitForResponse(response => response.url().includes('/api/users'), { timeout: 0 });
  await page.evaluate(() => setTimeout(() => fetch('/fx/api/users'), 200));
  expect((await users).status()).toBe(200);
});

test('a predicate that never settles does not outlast the timeout', async ({ page }) => {
  const stuck = page.waitForEvent('console', { predicate: () => new Promise<boolean>(() => {}), timeout: 300 });
  const refused = stuck.then(() => null, (error: Error) => error);
  await page.evaluate(() => console.log('heard'));
  expect((await refused)?.name).toBe('TimeoutError');
});

test('page.setDefaultTimeout limits a wait with a predicate', async ({ page }) => {
  page.setDefaultTimeout(300);
  const error = await page.waitForEvent('console', () => false).then(() => null, (e: Error) => e);
  expect(error?.name).toBe('TimeoutError');
  expect(error?.message).toContain('300ms');
});

// Whether `wait`, whose option bag gets the signal, is refused by it.
async function refusal(wait: (signal: AbortSignal) => Promise<unknown>): Promise<{ name?: string; cause?: unknown }> {
  const controller = new AbortController();
  const refused = wait(controller.signal).then(() => ({}), (error: Error) => ({ name: error.name, cause: error.cause }));
  setTimeout(() => controller.abort('enough'), 100);
  return refused;
}

test('a signal ends context.waitForEvent and browser.waitForEvent', async ({ context, browser }) => {
  const aborted = { name: 'AbortError', cause: 'enough' };
  expect(await refusal(signal => context.waitForEvent('page', { signal, timeout: 3000 }))).toEqual(aborted);
  expect(await refusal(signal => context.waitForEvent('page', { signal, timeout: 3000, predicate: () => true }))).toEqual(aborted);
  expect(await refusal(signal => browser.waitForEvent('disconnected', { signal, timeout: 3000 }))).toEqual(aborted);
});

test('browser.waitForEvent asks its predicate', async ({ browser: shared }) => {
  // The runner's own contexts are announced on the shared one, if late.
  const browser = await shared.browserType().launch({ headless: true });
  const asked: unknown[] = [];
  const wait = browser.waitForEvent('context', candidate => asked.push(candidate) === 2);
  const contexts = [await browser.newContext(), await browser.newContext()];
  expect((await wait) === contexts[1]).toBe(true);
  expect(asked[0] === contexts[0]).toBe(true);
  await browser.close();
});

test('a socket wait takes its limit from the page, a signal, and a predicate that throws', async ({ page, baseURL }) => {
  test.skip(overBidi(), 'WebDriver BiDi tells of no WebSockets');
  await page.goto('/fx/landed');
  const opened = page.waitForEvent('websocket');
  await page.evaluate(url => {
    const socket = new WebSocket(url);
    Object.assign(window, { socket });
    return new Promise(resolve => (socket.onopen = resolve)).then(() => null);
  }, fxWsUrl(baseURL));
  const socket = await opened;
  expect(await refusal(signal => socket.waitForEvent('framereceived', { signal, timeout: 3000 }))).toEqual({
    name: 'AbortError',
    cause: 'enough',
  });
  page.setDefaultTimeout(300);
  const limited = await socket.waitForEvent('framereceived').then(() => null, (error: Error) => error);
  expect(limited?.name).toBe('TimeoutError');
  expect(limited?.message).toContain('300ms');
  page.setDefaultTimeout(10_000);
  const thrown = socket.waitForEvent('framereceived', () => { throw new RangeError('the predicate failed'); });
  const caught = thrown.then(() => null, (error: Error) => error);
  await page.evaluate(() => (window as unknown as { socket: WebSocket }).socket.send('ping'));
  expect((await caught)?.message).toBe('the predicate failed');
});

test('a wait with a predicate keeps a dialog open', async ({ page, context }) => {
  for (const emitter of [page, context as unknown as Page]) {
    const opened = emitter.waitForEvent('dialog', { predicate: dialog => dialog.message() === 'hey?', timeout: 5000 });
    const answered = page.evaluate(() => prompt('hey?'));
    await (await opened).accept('hello');
    expect(await answered).toBe('hello');
  }
});

test('worker.waitForEvent takes a predicate and a signal', async ({ page }) => {
  const started = page.waitForEvent('worker');
  await page.evaluate(() => {
    const code = "onmessage = event => console.log(event.data)";
    const worker = new Worker(URL.createObjectURL(new Blob([code], { type: 'application/javascript' })));
    Object.assign(window, { worker });
  });
  const worker = await started;
  expect(await refusal(signal => worker.waitForEvent('console', { signal, timeout: 3000 }))).toEqual({
    name: 'AbortError',
    cause: 'enough',
  });
  const second = worker.waitForEvent('console', message => message.text() === 'second');
  await page.evaluate(() => {
    const { worker } = window as unknown as { worker: Worker };
    worker.postMessage('first');
    worker.postMessage('second');
  });
  expect((await second).text()).toBe('second');
});
