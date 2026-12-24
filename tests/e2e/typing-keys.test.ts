import { test, describe, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

const FORM = `
  <input id="field"><input id="other"><textarea id="area"></textarea><div id="rich" contenteditable></div>
  <script>
    window.seen = [];
    for (const type of ['keydown', 'keypress', 'input', 'keyup'])
      document.addEventListener(type, event => seen.push(type + ':' + event.target.id));
  </script>`;

const A_KEY = ['keydown:field', 'keypress:field', 'input:field', 'keyup:field'];

const seen = (page: Page) => page.evaluate(() => (window as unknown as { seen: string[] }).seen);

describe('typing into an element', () => {
  const ways: Record<string, (page: Page, selector: string, text: string, delay?: number) => Promise<void>> = {
    'locator.pressSequentially': (page, selector, text, delay) =>
      page.locator(selector).pressSequentially(text, { delay }),
    'locator.type': (page, selector, text, delay) => page.locator(selector).type(text, { delay }),
    'page.type': (page, selector, text, delay) => page.type(selector, text, { delay }),
    'frame.type': (page, selector, text, delay) => page.mainFrame().type(selector, text, { delay }),
    'elementHandle.type': async (page, selector, text, delay) => {
      const handle = await page.$(selector);
      await handle!.type(text, { delay });
    },
  };

  for (const [name, type] of Object.entries(ways)) {
    for (const delay of [undefined, 5]) {
      test(`${name} sends every key to it${delay ? ' with a delay' : ''}`, async ({ page }) => {
        await page.setContent(FORM);
        await page.locator('#other').focus();
        await type(page, '#field', 'ab', delay);
        expect(await page.inputValue('#field')).toBe('ab');
        expect(await page.inputValue('#other')).toBe('');
        expect(await seen(page)).toEqual([...A_KEY, ...A_KEY]);
      });
    }
  }

  test('starts before the value of an input that had no focus', async ({ page }) => {
    await page.setContent('<input id="field" value="tail">');
    await page.locator('#field').pressSequentially('ab');
    expect(await page.inputValue('#field')).toBe('abtail');
    await page.locator('#field').pressSequentially('cd');
    expect(await page.inputValue('#field')).toBe('abcdtail');
    await page.setContent('<input id="field" value="tail">');
    await page.locator('#field').press('x');
    expect(await page.inputValue('#field')).toBe('xtail');
  });

  test('presses Enter for a line break and inserts what no key types', async ({ page }) => {
    await page.setContent(FORM);
    await page.locator('#area').pressSequentially('a\né');
    expect(await page.inputValue('#area')).toBe('a\né');
    expect(await seen(page)).toEqual([
      'keydown:area', 'keypress:area', 'input:area', 'keyup:area',
      'keydown:area', 'keypress:area', 'input:area', 'keyup:area',
      'input:area',
    ]);
  });

  test('moves the focus out of an editable element', async ({ page }) => {
    await page.setContent(FORM);
    await page.locator('#rich').pressSequentially('one', { delay: 5 });
    await page.locator('#field').pressSequentially('two', { delay: 5 });
    expect(await page.locator('#rich').textContent()).toBe('one');
    expect(await page.inputValue('#field')).toBe('two');
  });

  test('works on a handle from a child frame', async ({ page }) => {
    await page.setContent(`<input id="field"><iframe name="inside" srcdoc='<input id="inner">'></iframe>`);
    const inner = page.frameLocator('iframe').locator('#inner');
    await inner.waitFor();
    const handle = (await inner.elementHandle())!;
    expect((await handle.ownerFrame())!.name()).toBe('inside');
    await handle.click({ timeout: 3_000 });
    await handle.type('ab', { delay: 5, timeout: 3_000 });
    await handle.press('c', { timeout: 3_000 });
    expect(await inner.inputValue()).toBe('abc');
    await handle.fill('new', { timeout: 3_000 });
    expect(await inner.inputValue()).toBe('new');
    expect(await page.inputValue('#field')).toBe('');
  });

  test('clear waits for the element to be editable, as fill does', async ({ page }) => {
    page.setDefaultTimeout(300);
    for (const state of ['disabled', 'readonly']) {
      await page.setContent(`<input id="field" value="kept" ${state}>`);
      const failure = await page
        .locator('#field')
        .clear()
        .then(() => null, error => error);
      expect(failure?.name).toBe('TimeoutError');
      expect(await page.inputValue('#field')).toBe('kept');
    }
  });
});
