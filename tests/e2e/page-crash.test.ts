// page.on('crash'). Ported from Playwright's page-event-crash.spec.ts,
// which crashes Chromium with chrome://crash; the other engines have no
// page-reachable way to crash a renderer.
import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';
import { runOnceAcrossProjects } from './helpers/projects';

for (const transport of ['pipe', 'ws'] as const) {
  test(`a renderer crash is page.on('crash') over ${transport}`, async () => {
    runOnceAcrossProjects();
    const browser = await chromium({ transport }).launch({ headless: true });
    try {
      const page = await browser.newPage();
      await page.goto('http://127.0.0.1:47831/empty.html');
      const crashed = page.waitForEvent('crash');
      page.goto('chrome://crash').catch(() => null);
      expect(await crashed).toBe(page);
      expect(page.isClosed()).toBe(false);
    } finally {
      await browser.close();
    }
  });
}

async function crashed(browser: Awaited<ReturnType<ReturnType<typeof chromium>['launch']>>): Promise<Page> {
  const page = await browser.newPage();
  await page.goto('http://127.0.0.1:47831/empty.html');
  const crash = page.waitForEvent('crash');
  page.goto('chrome://crash').catch(() => null);
  await crash;
  return page;
}

/** What `call` fails with, given two seconds. */
async function failure(call: Promise<unknown>): Promise<string> {
  const late = new Promise<string>(resolve => setTimeout(() => resolve('still waiting'), 2000));
  return Promise.race([call.then(() => 'no failure', error => String(error)), late]);
}

for (const transport of ['pipe', 'ws'] as const) {
  test(`a crashed page fails what is asked of it at once over ${transport}`, async () => {
    runOnceAcrossProjects();
    const browser = await chromium({ transport }).launch({ headless: true });
    try {
      const page = await crashed(browser);
      expect(await failure(page.title())).toContain('Page crashed');
      expect(await failure(page.content())).toContain('Page crashed');
      expect(await failure(page.evaluate('1 + 1'))).toContain('Page crashed');
      expect(await failure(page.click('button'))).toContain('Page crashed');
      expect(await failure(page.locator('button').count())).toContain('Page crashed');
      expect(await failure(page.waitForSelector('button'))).toContain('Page crashed');
      expect(await failure(page.waitForTimeout(5000))).toContain('Page crashed');
      expect(await failure(page.keyboard.press('a'))).toContain('Page crashed');
      expect(await failure(page.screenshot())).toContain('Page crashed');
      expect(await failure(page.goto('http://127.0.0.1:47831/empty.html'))).toContain('Page crashed');
      expect(await failure(expect(page.locator('button')).toBeVisible())).toContain('Page crashed');
    } finally {
      await browser.close();
    }
  });

  test(`a crash ends what is under way over ${transport}`, async () => {
    runOnceAcrossProjects();
    const browser = await chromium({ transport }).launch({ headless: true });
    try {
      const page = await browser.newPage();
      await page.goto('http://127.0.0.1:47831/empty.html');
      const pending = [
        page.evaluate(() => new Promise(() => {})),
        page.waitForSelector('button'),
        page.waitForFunction(() => false),
        page.waitForEvent('popup'),
      ].map(call => call.then(() => 'no failure', error => String(error)));
      page.goto('chrome://crash').catch(() => null);
      for (const outcome of await Promise.all(pending)) expect(outcome).toContain('Page crashed');
    } finally {
      await browser.close();
    }
  });

  test(`a crashed page closes, and its context goes on over ${transport}`, async () => {
    runOnceAcrossProjects();
    const browser = await chromium({ transport }).launch({ headless: true });
    try {
      const page = await crashed(browser);
      const other = await page.context().browser()!.newPage();
      await other.goto('http://127.0.0.1:47831/empty.html');
      await page.close();
      expect(page.isClosed()).toBe(true);
      await other.goto('http://localhost:47831/empty.html');
      const again = await crashed(browser);
      await again.context().close();
      expect(again.isClosed()).toBe(true);
    } finally {
      await browser.close();
    }
  });
}

test('crash is not fired by a close', async ({ browserName }) => {
  const factory = browserName === 'firefox' ? firefox() : browserName === 'webkit' ? webkit() : chromium();
  const browser = await factory.launch({ headless: true });
  try {
    const page: Page = await browser.newPage();
    let crashes = 0;
    page.on('crash', () => { crashes++; });
    await page.goto('http://127.0.0.1:47831/empty.html');
    await page.goto('http://localhost:47831/empty.html');
    await page.close();
    expect(crashes).toBe(0);
  } finally {
    await browser.close();
  }
});
