import { test, expect } from '@ferridriver/test';
import { readdir } from 'node:fs/promises';

test('a persistent profile keeps its localStorage after the browser closes', async ({ browserName, baseURL }, info) => {
  // Both closes are graceful: the browser writes the profile out before it
  // exits. Under the full suite on macOS that exit alone measured 12-16s
  // per close, against well under a second when the test runs by itself.
  test.slow();
  const factory = browserName === 'firefox' ? firefox() : browserName === 'webkit' ? webkit() : chromium();
  const profile = info.outputPath('profile');
  const value = `sashoush-${crypto.randomUUID()}`;
  let context = await factory.launchPersistentContext(profile, { headless: true });
  try {
    const page = await context.newPage();
    await page.goto(`${baseURL}/fx/landed`);
    await page.evaluate((value: string) => localStorage.setItem('profile-owner', value), value);
  } finally {
    await context.close();
  }
  expect((await readdir(profile)).length).toBeGreaterThan(0);
  context = await factory.launchPersistentContext(profile, { headless: true });
  try {
    const page = await context.newPage();
    await page.goto(`${baseURL}/fx/landed`);
    expect(await page.evaluate(() => localStorage.getItem('profile-owner'))).toBe(value);
  } finally {
    await context.close();
  }
  expect((await readdir(profile)).length).toBeGreaterThan(0);
});

test('a popup of a kept profile is announced and has the options of its context', async ({ browserName, baseURL }, info) => {
  test.slow();
  const factory = browserName === 'firefox' ? firefox() : browserName === 'webkit' ? webkit() : chromium();
  const context = await factory.launchPersistentContext(info.outputPath('profile'), { headless: true, userAgent: 'sashoush/1.0' });
  try {
    const page = await context.newPage();
    await page.goto(`${baseURL}/fx/landed`);
    const [popup, listed] = await Promise.all([
      page.waitForEvent('popup'),
      context.waitForEvent('page'),
      page.evaluate(() => { window.open('/fx/landed?popup'); }),
    ]);
    expect(listed).toBe(popup);
    expect(await popup.opener()).toBe(page);
    await popup.waitForLoadState();
    expect(popup.url()).toBe(`${baseURL}/fx/landed?popup`);
    expect(await popup.evaluate(() => navigator.userAgent)).toBe('sashoush/1.0');
    expect(context.pages()).toContain(popup);
  } finally {
    await context.close();
  }
});
