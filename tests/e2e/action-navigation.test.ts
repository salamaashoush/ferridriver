// An action that starts a navigation is over once that has settled, as in
// Playwright's `waitForSignalsCreatedBy` (server/frames.ts, server/dom.ts):
// clicks and key presses wait for the page to commit, nothing else does.
import { test, describe, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

const SITE = 'http://acme.test';
const HELD = 400;

/** Serve `body` at `/`, and answer every `/next` only after `HELD`. */
async function open(page: Page, body: string) {
  await page.route(`${SITE}/**`, async route => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/next') await new Promise(resolve => setTimeout(resolve, HELD));
    if (path === '/never') await new Promise(() => {});
    if (path === '/nothing') return route.fulfill({ status: 204 });
    if (path === '/file')
      return route.fulfill({ headers: { 'content-disposition': 'attachment; filename=a.txt' }, body: 'a' });
    await route.fulfill({ contentType: 'text/html', body: path === '/' ? body : `<h1>${path}</h1>` });
  });
  await page.goto(`${SITE}/`);
}

async function timed(action: Promise<unknown>): Promise<number> {
  const started = Date.now();
  await action;
  return Date.now() - started;
}

describe('an action that leaves the page', () => {
  const ways: Record<string, [string, (page: Page) => Promise<void>]> = {
    'a click on a link': ['<a id=go href="/next">go</a>', page => page.locator('#go').click()],
    'page.click': ['<a id=go href="/next">go</a>', page => page.click('#go')],
    'elementHandle.click': ['<a id=go href="/next">go</a>', async page => (await page.$('#go'))!.click()],
    'a forced click': ['<a id=go href="/next">go</a>', page => page.locator('#go').click({ force: true })],
    'a click that submits a form': [
      '<form action="/next"><input name=q><button id=go>go</button></form>',
      page => page.locator('#go').click(),
    ],
    'a click on a script that sets the location': [
      `<button id=go onclick="location.href = '/next'">go</button>`,
      page => page.locator('#go').click(),
    ],
    'Enter that submits a form': [
      '<form action="/next"><input id=go name=q></form>',
      page => page.locator('#go').press('Enter'),
    ],
    'Enter on a link': ['<a id=go href="/next">go</a>', page => page.locator('#go').press('Enter')],
  };

  for (const [name, [body, act]] of Object.entries(ways)) {
    test(`${name} returns once the next one has committed`, async ({ page }) => {
      await open(page, body);
      await act(page);
      expect(new URL(page.url()).pathname).toBe('/next');
      expect(await page.locator('h1').textContent()).toBe('/next');
      await page.goBack();
      expect(page.url()).toBe(`${SITE}/`);
    });
  }

  test('a click to another site returns once it has committed', async ({ page, baseURL }) => {
    await page.goto(`${baseURL}/fx/landed`);
    await page.evaluate(() => {
      document.body.innerHTML = `<a href="${location.href.replace('127.0.0.1', 'localhost')}?two">go</a>`;
    });
    await page.locator('a').click();
    expect(page.url()).toContain('localhost');
    await page.goBack();
    expect(page.url()).toBe(`${baseURL}/fx/landed`);
  });

  test('noWaitAfter returns before', async ({ page }) => {
    await open(page, '<a id=go href="/next">go</a>');
    await page.locator('#go').click({ noWaitAfter: true });
    expect(page.url()).toBe(`${SITE}/`);
    await page.waitForURL('**/next');
  });

  test('one that is never answered takes the timeout, and is clicked once', async ({ page }) => {
    let clicks = 0;
    page.on('console', message => { if (message.text() === 'clicked') clicks++; });
    await open(page, `<a id=go href="/never" onclick="console.log('clicked')">go</a>`);
    const error = await page
      .locator('#go')
      .click({ timeout: 700 })
      .then(() => null, error => error);
    expect(error?.name).toBe('TimeoutError');
    expect(page.url()).toBe(`${SITE}/`);
    expect(clicks).toBe(1);
  });
});

describe('an action that stays waits for nothing', () => {
  const stays: Record<string, string> = {
    'a link within the page': '<a id=go href="#there">go</a><p id=there>there</p>',
    'a link the page handles itself': '<a id=go href="/next" onclick="event.preventDefault()">go</a>',
    'a link for a frame': '<a id=go href="/never" target=inner>go</a><iframe name=inner></iframe>',
    'a link that pushes state': `<a id=go href="/next" onclick="history.pushState(0, '', '/pushed'); return false">go</a>`,
    'an answer without a document': '<a id=go href="/nothing">go</a>',
    'a link that starts a download': '<a id=go href="/file">go</a>',
    'a link for another tab': '<a id=go href="/never" target=_blank>go</a>',
  };

  for (const [name, body] of Object.entries(stays)) {
    test(name, async ({ page }) => {
      await open(page, body);
      expect(await timed(page.locator('#go').click({ timeout: 10_000 }))).toBeLessThan(3_000);
      expect(await timed(page.locator('#go').hover({ timeout: 10_000 }))).toBeLessThan(3_000);
    });
  }
});
