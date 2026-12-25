// `page.on('error')` and `context.on('error')` take what a listener or a route
// handler of the same page or context fails with
// (`packages/playwright-core/src/client/eventEmitter.ts`, `network.ts`).

import { expect, test } from '@ferridriver/test';

test('what a listener of the page throws or rejects with goes to its error listeners', async ({ page }) => {
  const heard: string[] = [];
  page.on('error', error => { heard.push(error.message); });
  page.once('console', () => { throw new Error('thrown'); });
  await page.evaluate(() => console.log('one'));
  await expect.poll(() => heard).toEqual(['thrown']);
  page.once('console', async () => { throw new Error('rejected'); });
  await page.evaluate(() => console.log('two'));
  await expect.poll(() => heard).toEqual(['thrown', 'rejected']);
});

test('a route whose handler fails is aborted and its owner told', async ({ page, context, baseURL }) => {
  const heard: string[] = [];
  page.on('error', error => { heard.push(`page ${error.message}`); });
  context.on('error', error => { heard.push(`context ${error.message}`); });
  await page.goto(`${baseURL}/fx/landed`);
  await page.route('**/of-page', () => { throw new Error('a'); });
  await context.route('**/of-context', async () => { throw new Error('b'); });
  const load = (path: string) => page.evaluate(path => fetch(path).then(() => 'loaded', () => 'refused'), path);
  expect(await load('/of-page')).toBe('refused');
  expect(await load('/of-context')).toBe('refused');
  await expect.poll(() => heard).toEqual(['page a', 'context b']);
});
