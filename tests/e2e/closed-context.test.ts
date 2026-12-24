// A closed context and a closed browser stay closed: they open nothing, and
// refuse every call as Playwright does.
import { test, describe, expect } from '@ferridriver/test';
import type { BrowserContext } from '@ferridriver/test';

const refusal = (call: Promise<unknown>) =>
  call.then(value => `answered ${typeof value}`, error => String(error.message).split('\n')[0]!);

async function expectRefused(calls: Record<string, () => Promise<unknown>>) {
  const answered: string[] = [];
  for (const [name, call] of Object.entries(calls)) {
    const answer = await refusal(call());
    if (!answer.includes('has been closed')) answered.push(`${name}: ${answer}`);
  }
  expect(answered).toEqual([]);
}

const contextCalls = (context: BrowserContext) => ({
  newPage: () => context.newPage(),
  cookies: () => context.cookies(),
  addCookies: () => context.addCookies([{ name: 'a', value: 'b', url: 'http://acme.test' }]),
  clearCookies: () => context.clearCookies(),
  storageState: () => context.storageState(),
  addInitScript: () => context.addInitScript('1'),
  setOffline: () => context.setOffline(true),
  setGeolocation: () => context.setGeolocation({ latitude: 1, longitude: 2 }),
  grantPermissions: () => context.grantPermissions(['geolocation']),
  clearPermissions: () => context.clearPermissions(),
  setExtraHTTPHeaders: () => context.setExtraHTTPHeaders({ a: 'b' }),
  route: () => context.route('**/*', route => route.continue()),
  exposeFunction: () => context.exposeFunction('late', () => 1),
  exposeBinding: () => context.exposeBinding('later', () => 1),
  waitForEvent: () => context.waitForEvent('page', { timeout: 2_000 }),
});

describe('a closed context', () => {
  test('opens no page and refuses every call', async ({ browser }) => {
    const context = await browser.newContext({ userAgent: 'mine' });
    const page = await context.newPage();
    const before = browser.contexts().length;
    await context.close();
    expect(page.isClosed()).toBe(true);
    await expectRefused(contextCalls(context));
    expect(browser.contexts()).toHaveLength(before - 1);
    expect(context.pages()).toHaveLength(0);
    await context.close();
  });

  test('refuses them when it never had a page', async ({ browser }) => {
    const context = await browser.newContext();
    await context.close();
    await expectRefused(contextCalls(context));
  });

  test('has nothing left to dispose of', async ({ browser }) => {
    const context = await browser.newContext();
    const page = await context.newPage();
    const registered = [
      await context.route('**/*', route => route.continue()),
      await context.addInitScript('1'),
      await context.exposeFunction('own', () => 1),
      await page.route('**/*', route => route.continue()),
      await page.addInitScript('1'),
      await page.exposeFunction('its', () => 1),
    ];
    await context.close();
    for (const registration of registered) await registration?.dispose();
  });

  test('ends a wait for an event of its own', async ({ browser }) => {
    const context = await browser.newContext();
    const waiting = refusal(context.waitForEvent('page', { timeout: 10_000 }));
    await context.close();
    expect(await waiting).toContain('has been closed');
  });
});

describe('a closed browser', () => {
  test.describe.configure({ lock: 'browser-launch' });

  test('starts no other browser', async ({ browserName }) => {
    const factory = browserName === 'firefox' ? firefox() : browserName === 'webkit' ? webkit() : chromium();
    const browser = await factory.launch({ headless: true });
    const context = await browser.newContext();
    const page = await context.newPage();
    const waiting = refusal(page.locator('#none').click());
    await browser.close();
    expect(await waiting).toContain('has been closed');
    await expectRefused({
      'browser.newPage': () => browser.newPage(),
      'browser.newContext': () => browser.newContext(),
      ...contextCalls(context),
    });
    expect(browser.isConnected()).toBe(false);
    expect(browser.contexts()).toHaveLength(0);
    await browser.close();
  });
});
