// `toHaveURL` resolves a string as `new URL(expected, baseURL)` does before
// it compares (Playwright's `constructURLBasedOnBaseURL`).
import { test, describe, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

async function open(page: Page, url: string) {
  await page.route('http://acme.test/**', route => route.fulfill({ contentType: 'text/html', body: 'hello' }));
  await page.goto(url);
}

describe('toHaveURL with a string', () => {
  test('an origin matches with and without its slash', async ({ page }) => {
    await open(page, 'http://acme.test/');
    await expect(page).toHaveURL('http://acme.test/');
    await expect(page).toHaveURL('http://acme.test');
    await expect(page).toHaveURL('HTTP://ACME.test:80');
    await expect(page).not.toHaveURL('http://acme.test/other', { timeout: 300 });
  });

  test('not does not pass for the same page written otherwise', async ({ page }) => {
    await open(page, 'http://acme.test/');
    await expect(expect(page).not.toHaveURL('http://acme.test', { timeout: 300 })).rejects.toThrow('toHaveURL');
  });

  test('a path is resolved against the context baseURL', async ({ browser }) => {
    const context = await browser.newContext({ baseURL: 'http://acme.test/app/' });
    try {
      const page = await context.newPage();
      await open(page, 'users?q=1');
      await expect(page).toHaveURL('users?q=1');
      await expect(page).toHaveURL('/app/users?q=1');
      await expect(page).toHaveURL('/APP/Users?q=1', { ignoreCase: true });
      await expect(page).not.toHaveURL('/users?q=1', { timeout: 300 });
    } finally {
      await context.close();
    }
  });

  test('a failure names the resolved URL', async ({ browser }) => {
    const context = await browser.newContext({ baseURL: 'http://acme.test' });
    try {
      const page = await context.newPage();
      await open(page, '/');
      await expect(expect(page).toHaveURL('/login', { timeout: 300 })).rejects.toThrow('http://acme.test/login');
    } finally {
      await context.close();
    }
  });

  test('what is not a URL is compared as it is', async ({ browser }) => {
    const context = await browser.newContext({ baseURL: undefined });
    try {
      const page = await context.newPage();
      await open(page, 'http://acme.test/');
      await expect(expect(page).toHaveURL('http://[', { timeout: 300 })).rejects.toThrow('http://[');
    } finally {
      await context.close();
    }
  });
});
