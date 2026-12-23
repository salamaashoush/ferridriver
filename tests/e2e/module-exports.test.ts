// What a Playwright suite imports beside `test` and `expect`.
import { test, expect, errors, request } from '@playwright/test';

test('request.newContext makes a client of its own', async ({ baseURL }) => {
  const api = await request.newContext({ baseURL, extraHTTPHeaders: { 'x-from': 'acme' } });
  try {
    const response = await api.get('/fx/landed');
    expect(response.ok()).toBe(true);
  } finally {
    await api.dispose();
  }
});

test('a timeout is an instance of errors.TimeoutError', async ({ page }) => {
  const failure = await page.waitForSelector('#never', { timeout: 50 }).catch((e: unknown) => e);
  expect(failure instanceof errors.TimeoutError).toBe(true);
  expect(new Error('other') instanceof errors.TimeoutError).toBe(false);
  expect(new errors.TimeoutError('mine') instanceof Error).toBe(true);
});

test.describe('locks', () => {
  test.describe.configure({ lock: 'module-exports' });
  test('are listed with the ones around the test', { lock: ['ledger', 'module-exports'] } as any, ({}, info) => {
    expect([...info.locks].sort()).toEqual(['ledger', 'module-exports']);
  });
});

test('background pages went with Manifest V2', ({ context }) => {
  expect(context.backgroundPages()).toEqual([]);
});
