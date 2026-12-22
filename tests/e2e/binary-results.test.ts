// Playwright types every one of these as `Buffer`, and specs lean on it: base64 to send a capture
// back into the page, `readUInt32BE` for its size.

import { test, expect } from '@ferridriver/test';

test('screenshots are Buffers', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 240 });
  await page.setContent('<p style="width:50px;height:20px">x</p>');
  for (const shot of [await page.screenshot(), await page.locator('p').screenshot()]) {
    expect(Buffer.isBuffer(shot)).toBe(true);
    expect(shot.toString('base64').slice(0, 5)).toBe('iVBOR');
  }
  const size = await page.evaluate(async source => {
    const image = new Image();
    image.src = source;
    await image.decode();
    return image.width;
  }, `data:image/png;base64,${(await page.screenshot({ scale: 'css' })).toString('base64')}`);
  expect(size).toBe(320);
});

test('postDataBuffer is a Buffer', async ({ page }) => {
  await page.route('**/*', route => route.fulfill({ contentType: 'text/html', body: '<p>x</p>' }));
  await page.goto('https://example.com/');
  const sent = page.waitForRequest('**/upload');
  await page.evaluate(() => fetch('/upload', { method: 'POST', body: 'data' }));
  const body = (await sent).postDataBuffer();
  expect(Buffer.isBuffer(body)).toBe(true);
  expect(body!.toString()).toBe('data');
});
