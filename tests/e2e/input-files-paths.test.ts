// A path is of the runner's working directory, not of the browser's.

import { mkdirSync, writeFileSync } from 'node:fs';
import { relative } from 'node:path';
import { test, expect } from '@ferridriver/test';

const input = `<input type="file" onchange="this.files[0].text().then(t => document.title = t, e => document.title = String(e))">`;

test('a relative path', async ({ page }, info) => {
  const file = info.outputPath('a.txt');
  mkdirSync(info.outputDir, { recursive: true });
  const path = relative(process.cwd(), file);
  for (const [text, set] of [
    ['one', () => page.locator('input').setInputFiles(path)],
    ['two', async () => (await page.locator('input').elementHandle())!.setInputFiles([path])],
    ['three', async () => {
      const chooser = page.waitForEvent('filechooser');
      await page.locator('input').click();
      await (await chooser).setFiles(path);
    }],
  ] as const) {
    writeFileSync(file, text);
    await page.setContent(input);
    await set();
    await expect(page).toHaveTitle(text);
  }
});

test('a file that is not there', async ({ page }) => {
  await page.setContent(input);
  for (const path of ['files/none.txt', '/nowhere/none.txt'])
    await expect(page.locator('input').setInputFiles(path)).rejects.toThrow(/none\.txt/);
  expect(await page.evaluate(() => document.querySelector('input')!.files!.length)).toBe(0);
});
