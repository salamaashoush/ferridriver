import { test, expect } from '@ferridriver/test';

test('press sends the key as it was named', async ({ page }) => {
  await page.setContent(`<input><script>
    window.log = [];
    for (const type of ['keydown', 'keyup'])
      addEventListener(type, e => log.push([type, e.key, e.code, e.ctrlKey, e.shiftKey].join(' ')));
  </script>`);
  await page.locator('input').focus();
  await page.keyboard.press('Shift+a');
  await page.keyboard.press('Shift+A');
  await page.keyboard.press('Shift+1');
  await page.keyboard.press('Shift+KeyB');
  expect(await page.locator('input').inputValue()).toBe('aA1B');
  await page.keyboard.press('Control+Shift+z');
  const log = await page.evaluate(() => (window as any).log);
  expect(log.slice(0, 4)).toEqual([
    'keydown Shift ShiftLeft false true',
    'keydown a KeyA false true',
    'keyup a KeyA false true',
    'keyup Shift ShiftLeft false false',
  ]);
  expect(log.slice(-6)).toEqual([
    'keydown Control ControlLeft true false',
    'keydown Shift ShiftLeft true true',
    'keydown z KeyZ true true',
    'keyup z KeyZ true true',
    'keyup Shift ShiftLeft true false',
    'keyup Control ControlLeft false false',
  ]);
});

test('a key held with Shift reaches a frame of another site', async ({ page }) => {
  await page.route('**/*', route =>
    route.fulfill({
      contentType: 'text/html',
      body: route.request().url().includes('other') ? '<input>' : '<iframe src="https://other.example.org/"></iframe>',
    }));
  await page.goto('https://example.com/');
  const input = page.frameLocator('iframe').locator('input');
  await input.press('Shift+a');
  await expect(input).toHaveValue(/^a$/i);
});
