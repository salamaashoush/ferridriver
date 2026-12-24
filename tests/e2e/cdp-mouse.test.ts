import { test, expect } from '@ferridriver/test';
import { runOnceAcrossProjects } from './helpers/projects';

// Stock Firefox tells the page nothing of a move to where the mouse is, so
// only Chromium can show that one was sent.
for (const transport of ['pipe', 'ws'] as const) {
  test(`hover and click move the mouse although it is there already, over ${transport}`, async () => {
    runOnceAcrossProjects();
    const browser = await chromium({ transport }).launch({ headless: true });
    try {
      const page = await browser.newPage();
      await page.setContent('<button style="width:200px;height:80px">here</button>');
      const button = page.locator('button');
      await button.hover();
      await page.evaluate(() => {
        (window as any).moves = 0;
        document.addEventListener('mousemove', () => (window as any).moves++);
      });
      await button.hover();
      expect(await page.evaluate(() => (window as any).moves)).toBe(1);
      await button.click();
      expect(await page.evaluate(() => (window as any).moves)).toBe(2);
    } finally {
      await browser.close();
    }
  });
}
