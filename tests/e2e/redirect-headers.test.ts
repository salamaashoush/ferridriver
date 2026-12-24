// Every hop of a redirect keeps the headers the network saw for it.

import { test, expect } from '@ferridriver/test';

test('the cookies of a redirect stay with the hop that set them', async ({ page, browserName }) => {
  test.skip(browserName === 'webkit', 'WebKit takes Set-Cookie out of a redirect before telling of it, in Playwright too');
  const response = await page.goto('/fx/set-cookie-redirect?c=hop%3Done&c=other%3Dtwo');
  const hop = await response!.request().redirectedFrom()!.response();
  expect(hop!.status()).toBe(302);
  expect((await hop!.headerValues('set-cookie')).sort()).toEqual(['hop=one', 'other=two']);
  expect(await response!.headerValues('set-cookie')).toEqual([]);
});

test('the request after a redirect shows the cookie the redirect set', async ({ page }) => {
  const response = await page.goto('/fx/set-cookie-redirect?c=hop%3Done');
  const first = response!.request().redirectedFrom()!;
  await (await first.response())!.finished();
  expect(await first.headerValue('cookie')).toBeNull();
  await response!.finished();
  expect(await response!.request().headerValue('cookie')).toBe('hop=one');
});
