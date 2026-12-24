import { test, describe, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

const PAGE = `<div id="root"><p>one</p></div><iframe srcdoc="<p>in</p>"></iframe>`;

// Only the engine in the page can tell that these are wrong.
const INVALID = ['div[', 'xpath=//[', 'role=button[', 'text=/(/', 'css=p >> nth=0 >> css=]'];

const LOCATOR_CALLS: Record<string, (page: Page, selector: string) => Promise<unknown>> = {
  count: (page, selector) => page.locator(selector).count(),
  all: (page, selector) => page.locator(selector).all(),
  isVisible: (page, selector) => page.locator(selector).isVisible(),
  isHidden: (page, selector) => page.locator(selector).isHidden(),
  isEnabled: (page, selector) => page.locator(selector).isEnabled(),
  isChecked: (page, selector) => page.locator(selector).isChecked(),
  innerText: (page, selector) => page.locator(selector).innerText(),
  textContent: (page, selector) => page.locator(selector).first().textContent(),
  allInnerTexts: (page, selector) => page.locator(selector).allInnerTexts(),
  allTextContents: (page, selector) => page.locator(selector).allTextContents(),
  boundingBox: (page, selector) => page.locator(selector).boundingBox(),
  evaluate: (page, selector) => page.locator(selector).evaluate(el => el.id),
  evaluateAll: (page, selector) => page.locator(selector).evaluateAll(list => list.length),
  elementHandle: (page, selector) => page.locator(selector).elementHandle(),
  elementHandles: (page, selector) => page.locator(selector).elementHandles(),
  'waitFor visible': (page, selector) => page.locator(selector).waitFor(),
  'waitFor hidden': (page, selector) => page.locator(selector).waitFor({ state: 'hidden' }),
  'waitFor detached': (page, selector) => page.locator(selector).waitFor({ state: 'detached' }),
  click: (page, selector) => page.locator(selector).click(),
  dblclick: (page, selector) => page.locator(selector).dblclick(),
  hover: (page, selector) => page.locator(selector).hover(),
  check: (page, selector) => page.locator(selector).check(),
  fill: (page, selector) => page.locator(selector).fill('x'),
  press: (page, selector) => page.locator(selector).press('a'),
  focus: (page, selector) => page.locator(selector).focus(),
  blur: (page, selector) => page.locator(selector).blur(),
  selectOption: (page, selector) => page.locator(selector).selectOption('x'),
  dispatchEvent: (page, selector) => page.locator(selector).dispatchEvent('click'),
  screenshot: (page, selector) => page.locator(selector).screenshot(),
  ariaSnapshot: (page, selector) => page.locator(selector).ariaSnapshot(),
  'count inside a frame': (page, selector) => page.frameLocator('iframe').locator(selector).count(),
  'count inside any frame': (page, selector) => page.frameLocator().locator(selector).count(),
  'filter with has': (page, selector) => page.locator('div').filter({ has: page.locator(selector) }).count(),
};

const SELECTOR_CALLS: Record<string, (page: Page, selector: string) => Promise<unknown>> = {
  'page.$': (page, selector) => page.$(selector),
  'page.$$': (page, selector) => page.$$(selector),
  'page.$eval': (page, selector) => page.$eval(selector, el => el.id),
  'page.$$eval': (page, selector) => page.$$eval(selector, list => list.length),
  'page.isVisible': (page, selector) => page.isVisible(selector),
  'page.isHidden': (page, selector) => page.isHidden(selector),
  'page.click': (page, selector) => page.click(selector),
  'page.waitForSelector': (page, selector) => page.waitForSelector(selector),
  'page.waitForSelector hidden': (page, selector) => page.waitForSelector(selector, { state: 'hidden' }),
  'frame.isVisible': (page, selector) => page.frames()[1]!.isVisible(selector),
  'frame.$': (page, selector) => page.frames()[1]!.$(selector),
  'handle.$': async (page, selector) => (await page.$('#root'))!.$(selector),
  'handle.$$': async (page, selector) => (await page.$('#root'))!.$$(selector),
  'handle.$eval': async (page, selector) => (await page.$('#root'))!.$eval(selector, el => el.id),
  'handle.$$eval': async (page, selector) => (await page.$('#root'))!.$$eval(selector, list => list.length),
  'handle.waitForSelector': async (page, selector) => (await page.$('#root'))!.waitForSelector(selector),
  'a masked screenshot': (page, selector) => page.screenshot({ mask: [page.locator(selector)] }),
};

const refusal = (call: Promise<unknown>) =>
  call.then(value => `answered ${JSON.stringify(value)}`, error => String(error.message));

describe('a selector the engine cannot run', () => {
  test.beforeEach(async ({ page }) => {
    page.setDefaultTimeout(1_500);
    await page.setContent(PAGE);
    await page.frameLocator('iframe').locator('p').waitFor();
  });

  for (const [name, call] of Object.entries({ ...LOCATOR_CALLS, ...SELECTOR_CALLS })) {
    test(`${name} refuses it`, async ({ page }) => {
      expect(await refusal(call(page, 'div['))).toContain('nvalid selector');
    });
  }

  for (const selector of INVALID) {
    test(`${selector} is refused with the reason`, async ({ page }) => {
      const message = await refusal(page.locator(selector).count());
      expect(message).toContain('nvalid selector');
      expect(message).not.toContain('\n');
      expect(await refusal(page.locator(selector).click())).toBe(message);
    });
  }

  test('an assertion on it fails at once, negated or not', async ({ page }) => {
    const started = Date.now();
    for (const assertion of [
      () => expect(page.locator('div[')).toHaveCount(0, { timeout: 5_000 }),
      () => expect(page.locator('div[')).toBeHidden({ timeout: 5_000 }),
      () => expect(page.locator('div[')).not.toBeVisible({ timeout: 5_000 }),
      () => expect(page.locator('div[')).not.toBeAttached({ timeout: 5_000 }),
      () => expect(page.locator('div[')).toHaveText('x', { timeout: 5_000 }),
    ])
      expect(await refusal(assertion())).toContain('nvalid selector');
    expect(Date.now() - started).toBeLessThan(5_000);
  });

  test('a highlight of it does not stay', async ({ page }) => {
    expect(await refusal(page.locator('div[').highlight())).toContain('nvalid selector');
    await page.locator('p').highlight();
  });
});

test('a text selector takes a regular expression', async ({ page }) => {
  await page.setContent('<p>Total: 12</p><p>total</p><p>a/b</p>');
  expect(await page.locator('text=/^total: \\d+$/i').count()).toBe(1);
  expect(await page.locator('text=/TOTAL/').count()).toBe(0);
  expect(await page.locator('text=a/b').count()).toBe(1);
});

test('a handle takes every kind of selector below it', async ({ page }) => {
  await page.setContent('<p>out</p><div id="root"><p>one</p><button>Save</button></div>');
  const root = (await page.$('#root'))!;
  expect(await (await root.$('text=one'))!.textContent()).toBe('one');
  expect(await root.$('text=out')).toBeNull();
  expect(await root.$$('p')).toHaveLength(1);
  expect(await root.$eval('role=button[name="Save"]', el => el.tagName)).toBe('BUTTON');
  expect(await root.$$eval('p >> text=one', list => list.length)).toBe(1);
  expect(await (await root.waitForSelector('xpath=.//button'))!.textContent()).toBe('Save');
});
