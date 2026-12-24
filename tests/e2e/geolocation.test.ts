// `context.setGeolocation(null)` takes the emulated position away from the
// pages open now and the ones opened later.

import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

const position = (page: Page) =>
  page.evaluate(
    () =>
      new Promise<string>(resolve =>
        navigator.geolocation.getCurrentPosition(
          at => resolve(`${at.coords.latitude},${at.coords.longitude}`),
          error => resolve(`error ${error.code}`),
          { timeout: 2000, maximumAge: 0 },
        ),
      ),
  );

test('setGeolocation(null) is told to a page watching the position', async ({ page, context, browserName }) => {
  test.skip(browserName === 'firefox', 'Firefox tells an open watch nothing when the override ends');
  await page.goto('/fx/landed');
  await context.grantPermissions(['geolocation']);
  await context.setGeolocation({ latitude: 10, longitude: 20 });
  await page.evaluate(() => {
    const seen: string[] = [];
    (window as unknown as { seen: string[] }).seen = seen;
    navigator.geolocation.watchPosition(
      at => seen.push(`${at.coords.latitude},${at.coords.longitude}`),
      error => seen.push(`error ${error.code}`),
      { timeout: 2000 },
    );
  });
  const seen = () => page.evaluate(() => (window as unknown as { seen: string[] }).seen.at(-1));
  await expect.poll(seen).toBe('10,20');
  await context.setGeolocation(null);
  await expect.poll(seen).toContain('error');
  await context.setGeolocation({ latitude: 30, longitude: 40 });
  await expect.poll(seen).toBe('30,40');
});

test.describe('a position asked for after setGeolocation(null)', () => {
  // WebKit answers a page that starts asking with the last position it was
  // given, in Playwright too.
  test.skip(({ browserName }) => browserName === 'webkit', 'WebKit keeps the last position');

  test('is no longer the emulated one', async ({ page, context }) => {
    await page.goto('/fx/landed');
    await context.grantPermissions(['geolocation']);
    await context.setGeolocation({ latitude: 10, longitude: 20 });
    expect(await position(page)).toBe('10,20');

    await context.setGeolocation(null);
    expect(await position(page)).not.toBe('10,20');

    const later = await context.newPage();
    await later.goto('/fx/landed');
    expect(await position(later)).not.toBe('10,20');

    await context.setGeolocation({ latitude: 30, longitude: 40 });
    expect(await position(page)).toBe('30,40');
  });

  test('is no longer the one the context started with', async ({ browser }) => {
    const context = await browser.newContext({
      geolocation: { latitude: 10, longitude: 20 },
      permissions: ['geolocation'],
    });
    try {
      const page = await context.newPage();
      await page.goto('/fx/landed');
      expect(await position(page)).toBe('10,20');
      await context.setGeolocation(null);
      expect(await position(page)).not.toBe('10,20');
    } finally {
      await context.close();
    }
  });
});
