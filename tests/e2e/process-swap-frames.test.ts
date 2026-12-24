// Another process numbers its frames and worlds afresh, and what was known of
// the last page's frames must not pass for them.
import { test, expect } from '@ferridriver/test';

const OTHER = 'http://localhost:47831';

test('a frame of a page that changed processes runs scripts of its own', async ({ page }) => {
  const sites = ['http://127.0.0.1:47831', OTHER];
  for (let i = 0; i < 6; i++) {
    await page.goto(`${sites[i % 2]}/fx/inner?${i}`);
    await page.evaluate(async (i: number) => {
      const frame = document.createElement('iframe');
      frame.srcdoc = `<button>of ${i}</button>`;
      const loaded = new Promise(done => (frame.onload = done));
      document.body.append(frame);
      await loaded;
    }, i);
    const child = page.frames()[1];
    expect(await child.locator('button').textContent()).toBe(`of ${i}`);
    expect(await child.evaluate(() => document.body.textContent)).toBe(`of ${i}`);
  }
});
