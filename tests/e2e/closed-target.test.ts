// What a page answers once it is closed, by itself or with its context or
// browser, and what becomes of a call that was waiting when it was. Playwright
// rejects every one with "Target page, context or browser has been closed".
import { test, describe, expect } from '@ferridriver/test';
import type { Browser, BrowserContext, ElementHandle, Frame, JSHandle, Page } from '@ferridriver/test';

const PAGE = `
  <button id="button">go</button><input id="input"><div id="hidden" style="display:none"></div>
  <iframe name="child" srcdoc="<p>in</p>"></iframe>`;

interface Subject {
  page: Page;
  frame: Frame;
  element: ElementHandle;
  value: JSHandle;
}

async function open(owner: Browser | BrowserContext): Promise<Subject> {
  const page = await owner.newPage();
  await page.setContent(PAGE);
  await page.frameLocator('iframe').locator('p').waitFor();
  return {
    page,
    frame: page.frame({ name: 'child' })!,
    element: (await page.$('#button'))!,
    value: await page.evaluateHandle(() => ({ a: 1 })),
  };
}

type Calls = Record<string, (subject: Subject) => Promise<unknown>>;

const CALLS: Calls = {
  'page.goto': ({ page }) => page.goto('about:blank'),
  'page.reload': ({ page }) => page.reload(),
  'page.goBack': ({ page }) => page.goBack(),
  'page.goForward': ({ page }) => page.goForward(),
  'page.title': ({ page }) => page.title(),
  'page.content': ({ page }) => page.content(),
  'page.setContent': ({ page }) => page.setContent('<p>x</p>'),
  'page.evaluate': ({ page }) => page.evaluate(() => 1),
  'page.evaluateHandle': ({ page }) => page.evaluateHandle(() => 1),
  'page.screenshot': ({ page }) => page.screenshot(),
  'page.$': ({ page }) => page.$('#button'),
  'page.$$': ({ page }) => page.$$('#button'),
  'page.$eval': ({ page }) => page.$eval('#button', el => el.id),
  'page.click': ({ page }) => page.click('#button'),
  'page.waitForSelector': ({ page }) => page.waitForSelector('#button'),
  'page.waitForFunction': ({ page }) => page.waitForFunction(() => true),
  'page.waitForTimeout': ({ page }) => page.waitForTimeout(3_000),
  'page.waitForEvent': ({ page }) => page.waitForEvent('console'),
  'page.setViewportSize': ({ page }) => page.setViewportSize({ width: 300, height: 300 }),
  'page.emulateMedia': ({ page }) => page.emulateMedia({ media: 'print' }),
  'page.addInitScript': ({ page }) => page.addInitScript('1'),
  'page.addStyleTag': ({ page }) => page.addStyleTag({ content: 'p {}' }),
  'page.exposeFunction': ({ page }) => page.exposeFunction('late', () => 1),
  'page.setExtraHTTPHeaders': ({ page }) => page.setExtraHTTPHeaders({ a: 'b' }),
  'page.bringToFront': ({ page }) => page.bringToFront(),
  'keyboard.press': ({ page }) => page.keyboard.press('a'),
  'keyboard.type': ({ page }) => page.keyboard.type('a'),
  'keyboard.insertText': ({ page }) => page.keyboard.insertText('a'),
  'mouse.move': ({ page }) => page.mouse.move(5, 5),
  'mouse.click': ({ page }) => page.mouse.click(5, 5),
  'mouse.wheel': ({ page }) => page.mouse.wheel(0, 5),
  'locator.click': ({ page }) => page.locator('#button').click(),
  'locator.dblclick': ({ page }) => page.locator('#button').dblclick(),
  'locator.hover': ({ page }) => page.locator('#button').hover(),
  'locator.fill': ({ page }) => page.locator('#input').fill('x'),
  'locator.pressSequentially': ({ page }) => page.locator('#input').pressSequentially('x'),
  'locator.press': ({ page }) => page.locator('#input').press('a'),
  'locator.focus': ({ page }) => page.locator('#input').focus(),
  'locator.blur': ({ page }) => page.locator('#input').blur(),
  'locator.setInputFiles': ({ page }) => page.locator('#input').setInputFiles([]),
  'locator.dragTo': ({ page }) => page.locator('#button').dragTo(page.locator('#input')),
  'locator.screenshot': ({ page }) => page.locator('#button').screenshot(),
  'locator.count': ({ page }) => page.locator('#button').count(),
  'locator.all': ({ page }) => page.locator('#button').all(),
  'locator.isVisible': ({ page }) => page.locator('#button').isVisible(),
  'locator.isHidden': ({ page }) => page.locator('#button').isHidden(),
  'locator.isEnabled': ({ page }) => page.locator('#button').isEnabled(),
  'locator.innerText': ({ page }) => page.locator('#button').innerText(),
  'locator.inputValue': ({ page }) => page.locator('#input').inputValue(),
  'locator.allInnerTexts': ({ page }) => page.locator('#button').allInnerTexts(),
  'locator.boundingBox': ({ page }) => page.locator('#button').boundingBox(),
  'locator.evaluate': ({ page }) => page.locator('#button').evaluate(el => el.id),
  'locator.evaluateAll': ({ page }) => page.locator('#button').evaluateAll(list => list.length),
  'locator.elementHandle': ({ page }) => page.locator('#button').elementHandle(),
  'locator.elementHandles': ({ page }) => page.locator('#button').elementHandles(),
  'locator.waitFor': ({ page }) => page.locator('#button').waitFor(),
  'locator.waitFor hidden': ({ page }) => page.locator('#button').waitFor({ state: 'hidden' }),
  'locator.ariaSnapshot': ({ page }) => page.locator('#button').ariaSnapshot(),
  'frameLocator count': ({ page }) => page.frameLocator('iframe').locator('p').count(),
  'frameLocator click': ({ page }) => page.frameLocator('iframe').locator('p').click(),
  'frame.evaluate': ({ frame }) => frame.evaluate(() => 1),
  'frame.title': ({ frame }) => frame.title(),
  'frame.content': ({ frame }) => frame.content(),
  'frame.setContent': ({ frame }) => frame.setContent('<p>x</p>'),
  'frame.$': ({ frame }) => frame.$('p'),
  'frame.waitForFunction': ({ frame }) => frame.waitForFunction(() => true),
  'element.click': ({ element }) => element.click(),
  'element.fill': ({ element }) => element.fill('x'),
  'element.type': ({ element }) => element.type('x'),
  'element.focus': ({ element }) => element.focus(),
  'element.textContent': ({ element }) => element.textContent(),
  'element.isVisible': ({ element }) => element.isVisible(),
  'element.boundingBox': ({ element }) => element.boundingBox(),
  'element.evaluate': ({ element }) => element.evaluate(el => el.id),
  'element.$': ({ element }) => element.$('p'),
  'element.$$': ({ element }) => element.$$('p'),
  'element.waitForSelector': ({ element }) => element.waitForSelector('p'),
  'element.waitForElementState': ({ element }) => element.waitForElementState('visible'),
  'element.screenshot': ({ element }) => element.screenshot(),
  'handle.jsonValue': ({ value }) => value.jsonValue(),
  'handle.evaluate': ({ value }) => value.evaluate(it => it),
  'handle.getProperties': ({ value }) => value.getProperties(),
  'expect visible': ({ page }) => expect(page.locator('#button')).toBeVisible(),
  'expect hidden': ({ page }) => expect(page.locator('#button')).toBeHidden(),
  'expect title': ({ page }) => expect(page).toHaveTitle('x'),
};

// Each of these waits for what never comes.
const WAITS: Calls = {
  'locator.click': ({ page }) => page.locator('#none').click(),
  'locator.click on a hidden element': ({ page }) => page.locator('#hidden').click(),
  'locator.fill': ({ page }) => page.locator('#none').fill('x'),
  'locator.press': ({ page }) => page.locator('#none').press('a'),
  'locator.innerText': ({ page }) => page.locator('#none').innerText(),
  'locator.waitFor': ({ page }) => page.locator('#none').waitFor(),
  'locator.waitFor hidden': ({ page }) => page.locator('#button').waitFor({ state: 'hidden' }),
  'locator.dragTo': ({ page }) => page.locator('#button').dragTo(page.locator('#none')),
  'locator.screenshot': ({ page }) => page.locator('#none').screenshot(),
  'frameLocator click': ({ page }) => page.frameLocator('iframe').locator('#none').click(),
  'frameLocator without a frame': ({ page }) => page.frameLocator('#none').locator('p').click(),
  'page.waitForSelector': ({ page }) => page.waitForSelector('#none'),
  'page.waitForFunction': ({ page }) => page.waitForFunction(() => false),
  'page.waitForFunction polling': ({ page }) => page.waitForFunction(() => false, null, { polling: 50 }),
  'page.waitForURL': ({ page }) => page.waitForURL('**/never'),
  'page.waitForTimeout': ({ page }) => page.waitForTimeout(30_000),
  'page.waitForEvent': ({ page }) => page.waitForEvent('download'),
  'page.waitForRequest': ({ page }) => page.waitForRequest('**/never'),
  'page.waitForResponse': ({ page }) => page.waitForResponse('**/never'),
  'page.evaluate': ({ page }) => page.evaluate(() => new Promise(() => {})),
  'frame.evaluate': ({ frame }) => frame.evaluate(() => new Promise(() => {})),
  'frame.waitForFunction': ({ frame }) => frame.waitForFunction(() => false),
  'element.waitForSelector': ({ element }) => element.waitForSelector('#none'),
  'element.waitForElementState': ({ element }) => element.waitForElementState('hidden'),
  'element.evaluate': ({ element }) => element.evaluate(() => new Promise(() => {})),
  'handle.evaluate': ({ value }) => value.evaluate(() => new Promise(() => {})),
  'expect visible': ({ page }) => expect(page.locator('#none')).toBeVisible({ timeout: 20_000 }),
  'expect title': ({ page }) => expect(page).toHaveTitle('never', { timeout: 20_000 }),
};

const CLOSED = 'has been closed';

interface Outcome {
  name: string;
  answer: string;
}

async function outcomes(calls: Calls, subject: Subject, start: () => Promise<void>): Promise<Outcome[]> {
  const settled = Object.entries(calls).map(async ([name, call]) => {
    const answer = await Promise.resolve()
      .then(() => call(subject))
      .then(value => `answered ${typeof value}`, error => String(error.message));
    return { name, answer, at: Date.now() };
  });
  await start();
  const since = Date.now();
  return (await Promise.all(settled)).map(({ name, answer, at }) => ({
    name,
    answer: at - since > 3_000 ? `${at - since}ms: ${answer}` : answer,
  }));
}

const wrong = (all: Outcome[]) =>
  all.filter(({ answer }) => !answer.includes(CLOSED) || /^\d+ms/.test(answer)).map(({ name, answer }) => `${name}: ${answer.split('\n')[0]}`);

const nothing = async () => {};

describe('a closed page', () => {
  test('refuses every call at once', async ({ context }) => {
    const subject = await open(context);
    await subject.page.close();
    const failures: string[] = [];
    for (const [name, call] of Object.entries(CALLS))
      failures.push(...wrong(await outcomes({ [name]: call }, subject, nothing)));
    expect(failures).toEqual([]);
  });

  for (const [name, call] of Object.entries(WAITS)) {
    test(`ends ${name} that was waiting`, async ({ context }) => {
      const subject = await open(context);
      const found = await outcomes({ [name]: call }, subject, async () => {
        await new Promise(resolve => setTimeout(resolve, 150));
        await subject.page.close();
      });
      expect(wrong(found)).toEqual([]);
    });
  }

  test('says why it was closed', async ({ context }) => {
    const subject = await open(context);
    const waiting = subject.page.locator('#none').click().then(() => '', error => error.message);
    await subject.page.close({ reason: 'the shop shut' });
    expect(await waiting).toContain('the shop shut');
    expect(await subject.page.title().then(() => '', error => error.message)).toContain('the shop shut');
  });

  test('keeps what it knows without the browser', async ({ context }) => {
    const { page } = await open(context);
    const url = page.url();
    await page.close();
    expect(page.isClosed()).toBe(true);
    expect(page.url()).toBe(url);
    expect(page.context()).toBe(context);
    await page.close();
  });
});

async function closeUnder(owner: BrowserContext, close: () => Promise<void>) {
  const subject = await open(owner);
  const waited = await outcomes(WAITS, subject, async () => {
    await new Promise(resolve => setTimeout(resolve, 150));
    await close();
  });
  expect(wrong(waited)).toEqual([]);
  const { 'page.title': title, 'page.goto': goto, 'locator.click': click, 'locator.count': count } = CALLS;
  const refused = { title: title!, goto: goto!, click: click!, count: count! };
  expect(wrong(await outcomes(refused, subject, nothing))).toEqual([]);
  expect(subject.page.isClosed()).toBe(true);
}

test('a closed context ends what waited in its pages', async ({ browser }) => {
  const context = await browser.newContext();
  await closeUnder(context, () => context.close());
});

describe('a closed browser', () => {
  test.describe.configure({ lock: 'browser-launch' });

  test('ends what waited in its pages', async ({ browserName }) => {
    const factory = browserName === 'firefox' ? firefox() : browserName === 'webkit' ? webkit() : chromium();
    const browser = await factory.launch({ headless: true });
    await closeUnder(await browser.newContext(), () => browser.close());
  });
});
