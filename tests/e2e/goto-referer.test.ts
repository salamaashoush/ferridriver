import { test, expect } from '@ferridriver/test';

const REFERER = 'https://referer.example.com/';

test('extra headers last through a goto that names a referer', async ({ page }) => {
  const headers = async () => JSON.parse((await page.locator('body').textContent())!);
  await page.setExtraHTTPHeaders({ 'x-extra': 'kept' });

  await page.goto('/fx/echo-headers', { referer: REFERER });
  expect(await headers()).toMatchObject({ 'x-extra': 'kept', referer: REFERER });

  await page.goto('/fx/echo-headers?again');
  const after = await headers();
  expect(after['x-extra']).toBe('kept');
  expect(after.referer).toBeUndefined();
});
