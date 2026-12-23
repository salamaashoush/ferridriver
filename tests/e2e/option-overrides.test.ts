// Playwright's built-in options are fixtures: a test may name one as an
// argument, and `test.extend` may replace one, before the context that is
// made from it exists (playwright.dev/docs/auth, "Moderate: one account
// per parallel worker").
import { test as base, expect } from '@ferridriver/test';

const ORIGIN = 'http://127.0.0.1:47831';
const setUp: string[] = [];

const cookie = (value: string) => ({
  name: 'who', value, domain: '127.0.0.1', path: '/', expires: -1, httpOnly: false, secure: false, sameSite: 'Lax' as const,
});

const loggedIn = base.extend<{}, { workerStorageState: any }>({
  storageState: ({ workerStorageState }: any, use: any) => use(workerStorageState),
  workerStorageState: [async ({ browser }: any, use: any, info: any) => {
    setUp.push('worker');
    const page = await browser.newPage({ storageState: undefined });
    await page.goto(`${ORIGIN}/fx/landed`);
    await page.context().addCookies([cookie(`worker ${info.parallelIndex}`)]);
    const state = await page.context().storageState();
    await page.close();
    await use(state);
  }, { scope: 'worker' }],
} as any);

loggedIn.describe('one login per worker', () => {
  loggedIn.describe.configure({ mode: 'serial' });

  for (const name of ['first', 'second']) {
    loggedIn(`the ${name} test starts logged in`, async ({ page, request }, info) => {
      await page.goto(`${ORIGIN}/fx/landed`);
      expect(await page.evaluate(() => document.cookie)).toBe(`who=worker ${info.parallelIndex}`);
      expect((await request.storageState()).cookies.map(c => c.name)).toEqual(['who']);
      expect(setUp).toEqual(['worker']);
    });
  }

  loggedIn.describe('logged out', () => {
    loggedIn.use({ storageState: { cookies: [], origins: [] } } as any);
    loggedIn('test.use wins over the fixture', async ({ page }) => {
      await page.goto(`${ORIGIN}/fx/landed`);
      expect(await page.evaluate(() => document.cookie)).toBe('');
    });
  });
});

const order: string[] = [];
const localized = base.extend<{ country: string }>({
  country: async ({}, use: any) => { order.push('country'); await use('de'); order.push('country done'); },
  locale: async ({ country }: any, use: any) => { order.push('locale'); await use(`${country}-DE`); order.push('locale done'); },
  viewport: async ({}, use: any) => use({ width: 333, height: 444 }),
  baseURL: async ({ baseURL }: any, use: any) => use(`${baseURL}/fx/`),
  extraHTTPHeaders: { 'x-from': 'acme' },
} as any);

localized.describe('options made by fixtures', () => {
  localized.describe.configure({ mode: 'serial' });

  localized('shape the page, and are arguments themselves', async ({ page, locale, viewport, baseURL, country }: any) => {
    expect(await page.evaluate(() => navigator.language)).toBe('de-DE');
    expect(page.viewportSize()).toEqual({ width: 333, height: 444 });
    expect([locale, viewport, country]).toEqual(['de-DE', { width: 333, height: 444 }, 'de']);
    await page.goto('landed');
    expect(page.url()).toBe(`${ORIGIN}/fx/landed`);
    expect(baseURL).toBe(`${ORIGIN}/fx/`);
    expect(order).toEqual(['country', 'locale']);
  });

  localized('are torn down in reverse', () => {
    expect(order.slice(0, 4)).toEqual(['country', 'locale', 'locale done', 'country done']);
  });
});

const broken = base.extend({
  userAgent: async ({}, _use: any) => { throw new Error('no agent today'); },
} as any);

base.describe('reading options', () => {
  base.use({ locale: 'fr-FR', timezoneId: 'Europe/Paris', permissions: ['geolocation'], viewport: null } as any);

  base('the library and the worker options are arguments too', ({ playwright, launchOptions, contextOptions, testIdAttribute }: any) => {
    expect(Object.keys(playwright)).toEqual(expect.arrayContaining(['chromium', 'firefox', 'webkit', 'devices', 'selectors', 'request']));
    expect([launchOptions, contextOptions, testIdAttribute]).toEqual([{}, {}, 'data-testid']);
  });

  base('an option is what the test runs with', ({ locale, timezoneId, permissions, viewport, colorScheme, userAgent, javaScriptEnabled }: any) => {
    expect({ locale, timezoneId, permissions, viewport, colorScheme, userAgent, javaScriptEnabled }).toEqual({
      locale: 'fr-FR', timezoneId: 'Europe/Paris', permissions: ['geolocation'], viewport: null, colorScheme: 'light', userAgent: undefined, javaScriptEnabled: true,
    });
  });
});

base.describe('contextOptions', () => {
  base.use({ contextOptions: { locale: 'it-IT', strictSelectors: true, timezoneId: 'Europe/Rome' }, timezoneId: 'Europe/Paris' } as any);

  base('fills in what use does not say', async ({ page, locale }: any) => {
    await page.setContent('<p>a</p><p>b</p>');
    expect(locale).toBe('it-IT');
    expect(await page.evaluate(() => [navigator.language, Intl.DateTimeFormat().resolvedOptions().timeZone])).toEqual(['it-IT', 'Europe/Paris']);
    await expect(page.textContent('p')).rejects.toThrow(/strict mode/);
  });
});

base.describe('request', () => {
  base.use({ baseURL: `${ORIGIN}/fx/`, extraHTTPHeaders: { 'x-from': 'acme' } });

  base('takes the options of its test', async ({ request }) => {
    expect((await request.get('landed')).url()).toBe(`${ORIGIN}/fx/landed`);
    const echo = await request.get('/_api/echo');
    expect(((await echo.json()) as any).headers['x-from']).toBe('acme');
  });
});

base.describe('contrast', () => {
  base.use({ contrast: 'more' } as any);

  base('is emulated', async ({ page }) => {
    expect(await page.evaluate(() => matchMedia('(prefers-contrast: more)').matches)).toBe(true);
  });
});

broken.fail('an option fixture that throws fails its test', async ({ page }) => {
  await page.goto('about:blank');
});
