import { test, expect } from '@ferridriver/test';

test('a request is timed from its start to the end of its body', async ({ page }) => {
  await page.goto('/fx/inner');
  const before = Date.now();
  const [response] = await Promise.all([
    page.waitForResponse('**/fx/late-body**'),
    page.evaluate(() => fetch('/fx/late-body?ms=400&bytes=5000').then(answer => answer.text())),
  ]);
  await response.finished();
  const timing = response.request().timing();
  expect(timing.startTime).toBeGreaterThan(before - 1000);
  expect(timing.startTime).toBeLessThan(Date.now() + 1000);
  expect(timing.requestStart).toBeGreaterThanOrEqual(0);
  expect(timing.responseStart).toBeGreaterThanOrEqual(timing.requestStart);
  expect(timing.responseEnd - timing.responseStart).toBeGreaterThan(300);
  expect(timing.responseEnd).toBeLessThan(5000);
});

test('a request tells the sizes of its headers and bodies apart', async ({ page }) => {
  await page.goto('/fx/inner');
  const [response] = await Promise.all([
    page.waitForResponse('**/fx/late-body**'),
    page.evaluate(() => fetch('/fx/late-body?ms=1&bytes=5000', { method: 'POST', body: 'hello' }).then(answer => answer.text())),
  ]);
  const sizes = await response.request().sizes();
  expect(sizes.requestBodySize).toBe(5);
  expect(sizes.responseBodySize).toBe(5000);
  expect(sizes.requestHeadersSize).toBeGreaterThan(100);
  expect(sizes.requestHeadersSize).toBeLessThan(2000);
  expect(sizes.responseHeadersSize).toBeGreaterThan(50);
  expect(sizes.responseHeadersSize).toBeLessThan(1000);
});

test('a data: URL is no request', async ({ page }) => {
  await page.goto('/fx/inner');
  const urls: string[] = [];
  page.on('request', request => {
    if (!request.url().endsWith('/favicon.ico')) urls.push(request.url());
  });
  await page.evaluate(async () => {
    const image = new Image();
    image.src = 'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>';
    await image.decode();
    await (await fetch('data:text/plain,hi')).text();
    await (await fetch('/fx/echo-request')).text();
  });
  await expect.poll(() => urls.length).toBeGreaterThan(0);
  expect(urls.map(url => new URL(url).pathname)).toEqual(['/fx/echo-request']);
  expect(await page.goto('data:text/html,<p>hi</p>')).toBeNull();
});

test('text() of a body that is no UTF-8 replaces what it cannot read', async ({ page }) => {
  await page.goto('/fx/inner');
  const [response] = await Promise.all([
    page.waitForResponse('**/fx/not-utf8'),
    page.evaluate(() => fetch('/fx/not-utf8').then(answer => answer.arrayBuffer())).then(() => null),
  ]);
  expect([...(await response.body())]).toEqual([99, 97, 102, 233, 33]);
  expect(await response.text()).toBe('caf\ufffd!');
});

test('a response from the cache is not one from a service worker', async ({ page }) => {
  await page.goto('/fx/inner');
  const answers: boolean[] = [];
  page.on('response', response => {
    if (response.url().includes('/fx/cached')) answers.push(response.fromServiceWorker());
  });
  await page.evaluate(async () => {
    for (let i = 0; i < 2; i++) await (await fetch('/fx/cached')).text();
  });
  await expect.poll(() => answers.length).toBe(2);
  expect(answers).toEqual([false, false]);
});
