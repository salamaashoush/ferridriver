// `frame.setContent` of a child frame returns with the document's load
// (packages/playwright-core/src/server/frames.ts, setContent).

import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

async function child(page: Page, baseURL: string | undefined) {
  await page.goto(`${baseURL}/fx/landed`);
  await page.setContent('<iframe></iframe>');
  return page.frames()[1];
}

test('the images of the content are waited for', async ({ page, baseURL }) => {
  await page.route('**/slow.svg*', async route => {
    await new Promise(done => setTimeout(done, 200));
    await route.fulfill({ contentType: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="7" height="7"/>' });
  });
  const frame = await child(page, baseURL);
  for (const at of [1, 2]) {
    await frame.setContent(`<img src="/slow.svg?${at}">`);
    expect(await frame.evaluate(() => document.images[0].naturalWidth)).toBe(7);
  }
  await frame.setContent('<img src="/slow.svg?3"><p>text</p>', { waitUntil: 'commit' });
  expect(await frame.evaluate(() => document.images[0].naturalWidth)).toBe(0);
});

test('the wait ends with its timeout', async ({ page, baseURL }) => {
  await page.route('**/late.svg', async route => {
    await new Promise(done => setTimeout(done, 1000));
    await route.abort().catch(() => {});
  });
  const frame = await child(page, baseURL);
  const message = await frame.setContent('<img src="/late.svg">', { timeout: 300 }).then(() => '', (error: Error) => error.message);
  expect(message).toContain('Timeout 300ms exceeded');
});

test('content that navigates away is followed', async ({ page, baseURL }) => {
  const frame = await child(page, baseURL);
  await frame.setContent(`<img src="/fx/landed"><script>location.href = '/fx/landed?followed'</script>`);
  await frame.waitForURL('**/fx/landed?followed');
});

test('the scripts of the content run and leave nothing behind', async ({ page, baseURL }) => {
  const frame = await child(page, baseURL);
  const before = await frame.evaluate(() => Object.keys(window).length);
  await frame.setContent('<p>a</p><script>document.body.dataset.ran = "yes"</script>');
  expect(await frame.evaluate(() => document.body.dataset.ran)).toBe('yes');
  expect(await frame.evaluate(() => Object.keys(window).length)).toBe(before);
});
