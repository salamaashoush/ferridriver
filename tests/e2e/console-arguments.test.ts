// What a console message says of its arguments, and which worker it came
// from (playwright-core/src/server/console.ts, client/consoleMessage.ts).
import { test, expect } from '@ferridriver/test';
import { overBidi } from './helpers/projects';

const ORIGIN = 'http://127.0.0.1:47831';

const logged = async (page: any, run: () => void) => {
  const [message] = await Promise.all([page.waitForEvent('console'), page.evaluate(run)]);
  return message;
};

// Playwright's Firefox does not say what an object holds.
const bare = (browserName: string) => browserName === 'firefox' && !overBidi();

test('objects and arrays read as what they hold', async ({ page, browserName }) => {
  const message = await logged(page, () => console.log('hi', { a: 1, b: 'x' }, [1, 'two', null], null, undefined, NaN, -0, true));
  const [object, array] = bare(browserName) ? ['JSHandle@object', 'Array'] : ['{a: 1, b: x}', '[1, two, null]'];
  expect(message.text()).toBe(`hi ${object} ${array} null undefined NaN -0 true`);
  expect(message.args()).toHaveLength(8);
  expect(await message.args()[1].jsonValue()).toEqual({ a: 1, b: 'x' });
  expect(await message.args()[2].jsonValue()).toEqual([1, 'two', null]);
  expect(await message.args()[5].jsonValue()).toBeNaN();
  expect(Object.is(await message.args()[6].jsonValue(), -0)).toBe(true);
  expect(message.worker()).toBeNull();
  expect(message.page()).toBe(page);
});

test('big integers and sets say what they are', async ({ page, browserName }) => {
  test.skip(bare(browserName), "Playwright's Firefox loses a message with a big integer in it");
  expect((await logged(page, () => console.log(5n, new Set([1, 2])))).text()).toMatch(/^5n Set/);
});

test('the same message again is heard again', async ({ page }) => {
  const heard: string[] = [];
  page.on('console', message => heard.push(message.text()));
  await page.evaluate(() => { for (let i = 0; i < 4; i++) console.log('same'); });
  await page.evaluate(() => console.log('same'));
  await page.evaluate(() => console.log('other'));
  await expect.poll(() => heard).toEqual(['same', 'same', 'same', 'same', 'same', 'other']);
});

test('a message has its type, its place counted from zero, and its time', async ({ page }) => {
  const before = Date.now();
  const messages: any[] = [];
  page.on('console', message => messages.push(message));
  // Navigated to: Firefox counts one line more in a script that
  // `setContent` writes into the page.
  const html = '<script>\nconsole.log("a");\nconsole.table([1]);\n  console.error("b");\n</script>';
  await page.goto(`data:text/html,${encodeURIComponent(html)}`);
  await expect.poll(() => messages.map(message => message.type())).toEqual(['log', 'table', 'error']);
  expect(messages.map(message => message.location().lineNumber)).toEqual([1, 2, 3]);
  for (const message of messages) {
    expect(message.timestamp()).toBeGreaterThan(before - 5000);
    expect(message.timestamp()).toBeLessThan(Date.now() + 5000);
  }
});

const start = (page: any, script: string) =>
  page.evaluate((source: string) => {
    (window as any).worker = new Worker(URL.createObjectURL(new Blob([source], { type: 'application/javascript' })));
  }, script);

test('a worker is heard on itself, its page and its context', async ({ page, context, browserName }) => {
  const heard: string[] = [];
  const object = bare(browserName) ? 'JSHandle@object' : '{n: 1}';
  const note = (where: string) => (message: any) => heard.push(`${where} ${message.text()}`);
  page.on('console', note('page'));
  context.on('console', note('context'));
  const [worker] = await Promise.all([
    page.waitForEvent('worker'),
    start(page, "onmessage = () => console.log('from the worker', { n: 1 });"),
  ]);
  worker.on('console', note('worker'));
  const [message] = await Promise.all([
    worker.waitForEvent('console'),
    page.evaluate(() => (window as any).worker.postMessage(0)),
  ]);
  expect(message.worker()).toBe(worker);
  expect(message.page()).toBe(page);
  await expect.poll(() => [...heard].sort()).toEqual(
    ['context', 'page', 'worker'].map(where => `${where} from the worker ${object}`));
});

test('what a worker logs as it starts is not lost', async ({ page }) => {
  const heard: string[] = [];
  page.on('console', message => heard.push(message.text()));
  await start(page, "console.log('first'); console.log('second');");
  await expect.poll(() => heard).toEqual(['first', 'second']);
});

test('waiting on a worker that closes, or for what it never emits, fails', async ({ page }) => {
  const [worker] = await Promise.all([page.waitForEvent('worker'), start(page, 'onmessage = () => {};')]);
  await expect(worker.waitForEvent('message' as any)).rejects.toThrow(/close.*console/);
  const waiting = expect(worker.waitForEvent('console')).rejects.toThrow(/closed/);
  await page.evaluate(() => (window as any).worker.terminate());
  await waiting;
});

test('a service worker is heard once by its context and by the pages in its scope', async ({ browser, browserName }) => {
  test.skip(browserName !== 'chromium', 'service workers are reported by Chromium only');
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(`${ORIGIN}/fx/landed`);
  const [worker] = await Promise.all([
    context.waitForEvent('serviceworker'),
    page.evaluate(() => navigator.serviceWorker.register('/fx/service-worker.js').then(() => null)),
  ]);
  const heard: string[] = [];
  context.on('console', message => heard.push(`context ${message.text()} ${message.worker() === worker} ${message.page()}`));
  page.on('console', message => heard.push(`page ${message.text()}`));
  await worker.evaluate(() => console.log('served'));
  await expect.poll(() => [...heard].sort()).toEqual(['context served true null', 'page served']);
  await context.close();
});
