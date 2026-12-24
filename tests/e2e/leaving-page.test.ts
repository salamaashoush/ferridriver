import { test, expect } from '@ferridriver/test';

// The page goes elsewhere by script while its own load is held up for good, so
// whoever waits for that load has to take the one of the page that came after.
const leaving = (project: string) => `/fx/control/leaving/leaving-${project}-${Date.now()}`;

for (const waitUntil of ['load', 'networkidle'] as const) {
  test(`goto waits for ${waitUntil} of the page a script went on to`, async ({ page }, testInfo) => {
    const path = leaving(testInfo.project.name);
    const response = await page.goto(path, { waitUntil, timeout: 8000 });
    expect(new URL(page.url()).search).toBe('?from-script');
    await expect(page.locator('body')).not.toBeEmpty();
    expect(new URL(response!.url()).pathname).toBe(path);
    expect(response!.status()).toBe(200);
  });
}

test('goto returns with the page it asked for when it waits for the commit', async ({ page }, testInfo) => {
  const path = leaving(testInfo.project.name);
  const response = await page.goto(path, { waitUntil: 'commit' });
  expect(new URL(response!.url()).pathname).toBe(path);
  await page.waitForURL('**/fx/inner?from-script');
});

test('reload waits for the load of the page a script went on to', async ({ page }, testInfo) => {
  const path = leaving(testInfo.project.name).replace('/leaving/', '/leaving-on-reload/');
  await page.goto(path);
  expect(new URL(page.url()).pathname).toBe(path);
  const response = await page.reload({ timeout: 8000 });
  expect(new URL(page.url()).search).toBe('?from-script');
  expect(new URL(response!.url()).pathname).toBe(path);
});

test('a goto whose server hangs up says so and leaves the page usable', async ({ page }) => {
  await page.goto('/fx/inner');
  await expect(page.goto('http://127.0.0.1:1/', { timeout: 8000 })).rejects.toThrow();
  const response = await page.goto('/fx/inner?again', { timeout: 8000 });
  expect(response!.status()).toBe(200);
  expect(new URL(page.url()).search).toBe('?again');
});
