import { test, expect } from '@ferridriver/test';

const OTHER = 'http://localhost:47831';

test('a worker lives until the page it belongs to is replaced', async ({ page }) => {
  await page.goto('/fx/inner');
  const [worker] = await Promise.all([
    page.waitForEvent('worker'),
    page.evaluate(() => void ((window as any).worker = new Worker(URL.createObjectURL(new Blob(['self.answer = 42']))))),
  ]);
  let closed = false;
  worker.on('close', () => (closed = true));
  const key = `worker-${Date.now()}`;
  const held = page.goto(`${OTHER}/fx/control/hold/${key}`, { waitUntil: 'commit' }).catch((e: Error) => e);
  await page.request.get(`/fx/control/held/${key}`);
  expect(page.workers()).toEqual([worker]);
  expect(closed).toBe(false);
  await page.request.get(`/fx/control/release/${key}`);
  await held;
  await expect.poll(() => closed).toBe(true);
  expect(page.workers()).toEqual([]);
});
