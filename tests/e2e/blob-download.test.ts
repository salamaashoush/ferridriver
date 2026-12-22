import { readFileSync } from 'node:fs';
import { test, expect } from '@ferridriver/test';

for (const routed of [true, false])
  test(`saving a blob is a download${routed ? ', also on a page with routes' : ''}`, async ({ page }) => {
    const body = `<button onclick="const a = document.createElement('a'); a.href = window.URL.createObjectURL(new Blob(['text']));
      a.download = 'cropped.png'; a.click()">x</button>`;
    if (routed) {
      await page.route('**/*', route => route.fulfill({ contentType: 'text/html', body }));
      await page.goto('https://example.com/');
    } else {
      await page.setContent(body);
    }
    const started = page.waitForEvent('download');
    await page.locator('button').click();
    const download = await started;
    expect(download.suggestedFilename()).toBe('cropped.png');
    expect(readFileSync(await download.path(), 'utf8')).toBe('text');
  });
