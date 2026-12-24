// `page.waitForEvent` with a predicate and a limit of its own.

import { test, expect } from '@ferridriver/test';

test('a timeout of 0 waits without a limit for the event the predicate takes', async ({ page }) => {
  const second = page.waitForEvent('console', { predicate: message => message.text() === 'second', timeout: 0 });
  await page.evaluate(() => {
    console.log('first');
    setTimeout(() => console.log('second'), 200);
  });
  expect((await second).text()).toBe('second');
});

test('a timeout of 0 waits without a limit for the response the predicate takes', async ({ page }) => {
  await page.goto('/fx/landed');
  const users = page.waitForResponse(response => response.url().includes('/api/users'), { timeout: 0 });
  await page.evaluate(() => setTimeout(() => fetch('/fx/api/users'), 200));
  expect((await users).status()).toBe(200);
});

test('a predicate that never settles does not outlast the timeout', async ({ page }) => {
  const stuck = page.waitForEvent('console', { predicate: () => new Promise<boolean>(() => {}), timeout: 300 });
  const refused = stuck.then(() => null, (error: Error) => error);
  await page.evaluate(() => console.log('heard'));
  expect((await refused)?.name).toBe('TimeoutError');
});

test('page.setDefaultTimeout limits a wait with a predicate', async ({ page }) => {
  page.setDefaultTimeout(300);
  const error = await page.waitForEvent('console', () => false).then(() => null, (e: Error) => e);
  expect(error?.name).toBe('TimeoutError');
  expect(error?.message).toContain('300ms');
});
