import { test, expect } from '@ferridriver/test';

const ORIGIN = 'http://127.0.0.1:47831';
const agentOf = (page: any) => page.evaluate(() => navigator.userAgent);
const sent = async (page: any) =>
  JSON.parse(await page.evaluate(async () => await (await fetch('/_api/agent')).text())).headers['user-agent'];

test('a context changes its user agent for open pages and new ones', async ({ browser }) => {
  const context = await browser.newContext({ userAgent: 'acme-original' });
  const page = await context.newPage();
  await page.goto(`${ORIGIN}/fx/landed`);
  expect(await sent(page)).toBe('acme-original');

  await context.setUserAgent('acme-updated');
  expect(await agentOf(page)).toBe('acme-updated');
  const later = await context.newPage();
  for (const one of [page, later]) {
    await one.goto(`${ORIGIN}/fx/landed`);
    expect(await agentOf(one)).toBe('acme-updated');
    expect(await sent(one)).toBe('acme-updated');
  }
  const reply = await context.request.get(`${ORIGIN}/_api/agent`);
  expect(((await reply.json()) as any).headers['user-agent']).toBe('acme-updated');
  await context.close();
});

test('changing the user agent keeps the locale', async ({ browser }) => {
  const context = await browser.newContext({ locale: 'de-DE' });
  const page = await context.newPage();
  await page.goto(`${ORIGIN}/fx/landed`);
  await context.setUserAgent('acme-updated');
  expect(await page.evaluate(() => [navigator.userAgent, navigator.language])).toEqual(['acme-updated', 'de-DE']);
  await context.close();
});

test('the browser has a user agent of its own, which its pages and requests use', async ({ browser, browserName }) => {
  const own = browser.userAgent();
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(`${ORIGIN}/fx/landed`);
  expect(await agentOf(page)).toBe(own);
  expect(await sent(page)).toBe(own);
  const reply = await context.request.get(`${ORIGIN}/_api/agent`);
  expect(((await reply.json()) as any).headers['user-agent']).toBe(own);

  const expected = { chromium: /Chrome\/\d/, firefox: /Firefox\/\d/, webkit: /Version\/\d.* Safari\/\d/ } as Record<string, RegExp>;
  expect(own).toMatch(expected[browserName]);
  await context.setUserAgent('acme-other');
  expect(browser.userAgent()).toBe(own);
  await context.close();
});
