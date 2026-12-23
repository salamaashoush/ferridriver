// `context.serviceWorkers()` and the 'serviceworker' event, which only
// Chromium has (playwright-core/src/client/browserContext.ts).
import { test, expect } from '@ferridriver/test';

const ORIGIN = 'http://127.0.0.1:47831';
const register = async (page: any) => {
  await page.goto(`${ORIGIN}/fx/landed`);
  await page.evaluate(async () => {
    await navigator.serviceWorker.register('/fx/service-worker.js');
    await navigator.serviceWorker.ready;
  });
};

test('a service worker is announced, listed and evaluated in', async ({ browser, browserName }) => {
  const context = await browser.newContext();
  const page = await context.newPage();
  expect(context.serviceWorkers()).toEqual([]);
  if (browserName !== 'chromium') {
    await context.close();
    return;
  }

  const [worker] = await Promise.all([context.waitForEvent('serviceworker'), register(page)]);
  expect(worker.url()).toBe(`${ORIGIN}/fx/service-worker.js`);
  expect(context.serviceWorkers()).toEqual([worker]);
  expect(await worker.evaluate(() => (self as any).answer)).toBe(42);

  const other = await browser.newContext();
  expect(other.serviceWorkers()).toEqual([]);
  await other.close();

  const closed = new Promise(done => worker.on('close', done));
  await context.close();
  await closed;
});
