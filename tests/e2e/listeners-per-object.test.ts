// Listeners belong to the object they were added to, however many pages,
// contexts and browsers a script has.
import { test, expect } from '@ferridriver/test';

const settle = (page: any) => page.evaluate(() => new Promise(done => setTimeout(done, 50)));

test('each page hears only itself', async ({ context }) => {
  const pages = [await context.newPage(), await context.newPage(), await context.newPage()];
  const heard: string[] = [];
  pages.forEach((page, i) => page.on('console', message => heard.push(`${i}:${message.text()}`)));
  for (const [i, page] of pages.entries()) {
    await page.evaluate(n => console.log(`from ${n}`), i);
    await settle(page);
  }
  await expect.poll(() => heard).toEqual(['0:from 0', '1:from 1', '2:from 2']);
});

test('removing listeners of one page leaves the others', async ({ context }) => {
  const [a, b] = [await context.newPage(), await context.newPage()];
  const heard: string[] = [];
  const shared = (message: any) => heard.push(message.text());
  a.on('console', shared);
  b.on('console', shared);
  a.off('console', shared);
  expect(a.listeners('console')).toHaveLength(0);
  expect(b.listeners('console')).toEqual([shared]);
  a.on('console', () => heard.push('unwanted'));
  a.removeAllListeners('console');
  a.on('console', () => heard.push('unwanted'));
  a.removeAllListeners();
  await a.evaluate(() => console.log('a'));
  await b.evaluate(() => console.log('b'));
  await settle(b);
  await expect.poll(() => heard).toEqual(['b']);
});

test('each context hears only itself', async ({ browser }) => {
  const contexts = [await browser.newContext(), await browser.newContext()];
  const heard: string[] = [];
  contexts.forEach((context, i) => context.on('page', () => heard.push(`context ${i}`)));
  await contexts[0].newPage();
  await expect.poll(() => heard).toEqual(['context 0']);
  await contexts[1].newPage();
  await expect.poll(() => heard).toEqual(['context 0', 'context 1']);
  for (const context of contexts) await context.close();
});

test('each browser hears only itself', async ({ browser: shared }) => {
  // The runner's own contexts are announced on the shared one, if late.
  const launch = () => shared.browserType().launch({ headless: true });
  const [browser, other] = [await launch(), await launch()];
  const heard: string[] = [];
  browser.on('context', () => heard.push('browser'));
  other.on('context', () => heard.push('unwanted'));
  other.off('context');
  await browser.newContext();
  await expect.poll(() => heard).toEqual(['browser']);
  await browser.close();
  await other.close();
});
