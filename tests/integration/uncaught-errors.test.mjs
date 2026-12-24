import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { run, workspace } from './support.mjs';

// Each spec below would outlast its timeout if the failure were not what
// ended it.
const spec = `import { test } from '@ferridriver/test';

const hang = () => new Promise(() => {});

let request;
test.afterEach(async ({}, { title }) => {
  if (request) console.log('request of ' + title + ': ' + await request);
  request = undefined;
});

for (const [how, handler] of [
  ['throwing', () => { throw new Error('boom in route'); }],
  ['rejecting', async () => { throw new Error('boom in route'); }],
]) {
  test(how + ' route handler', async ({ page }) => {
    await page.route('**/*', route => route.fulfill({ contentType: 'text/html', body: 'mocked' }));
    await page.goto('http://mocked.test/');
    await page.route('**/api', handler);
    request = page.evaluate(() => fetch('/api').then(() => 'let through', () => 'aborted'));
    await hang();
  });
}

test('a route handler that fails after answering', async ({ page }) => {
  await page.route('**/*', async route => {
    await route.fulfill({ contentType: 'text/html', body: 'mocked' });
    throw new Error('boom after the answer');
  });
  request = page.goto('http://mocked.test/').then(response => response.status());
  await hang();
});

test('a listener', async ({ page }) => {
  page.on('console', () => { throw new Error('boom in listener'); });
  await page.evaluate(() => console.log('hello'));
  await hang();
});

test('an async listener', async ({ page }) => {
  page.on('console', async () => { throw new Error('boom in async listener'); });
  await page.evaluate(() => console.log('hello'));
  await hang();
});

test('a timer', async () => {
  setTimeout(() => { throw new Error('boom in timer'); }, 10);
  await hang();
});

test('a promise a listener returns', async ({ page }) => {
  page.on('console', () => Promise.reject(new Error('boom in returned promise')));
  await page.evaluate(() => console.log('hello'));
  await hang();
});

test('a listener told to be ignored', async ({ page }) => {
  let fail;
  page.on('console', () => new Promise((_, reject) => (fail = reject)));
  await page.evaluate(() => console.log('hello'));
  while (!fail) await new Promise(resolve => setTimeout(resolve, 10));
  await page.removeAllListeners('console', { behavior: 'ignoreErrors' });
  fail(new Error('ignored'));
  await new Promise(resolve => setTimeout(resolve, 50));
});

test('the next test', async () => {});
`;

test('a failure in a callback nothing awaits fails the running test', async () => {
  const root = await workspace({
    'uncaught.test.ts': spec,
    'ferridriver.toml': `[test]
      testMatch = ["*.test.ts"]
      timeout = 2500
      workers = 1
      reporter = [{ name = "json", outputFile = "report.json" }]`,
  });
  const ran = await run(['test', '--no-inherit', '--headless'], { cwd: root });
  const report = JSON.parse(await readFile(join(root, 'report.json'), 'utf8'));
  const results = {};
  const walk = suite => {
    for (const { title, tests } of suite.specs ?? []) {
      const [result] = tests[0].results;
      results[title] = [result.status, result.error?.message ?? ''];
    }
    (suite.suites ?? []).forEach(walk);
  };
  report.suites.forEach(walk);
  const failed = {
    'throwing route handler': 'boom in route',
    'rejecting route handler': 'boom in route',
    'a route handler that fails after answering': 'boom after the answer',
    'a listener': 'boom in listener',
    'an async listener': 'boom in async listener',
    'a promise a listener returns': 'boom in returned promise',
    'a timer': 'boom in timer',
  };
  for (const [title, message] of Object.entries(failed)) {
    assert.equal(results[title]?.[0], 'failed', `${title}: ${JSON.stringify(results)}`);
    assert.ok(results[title][1].includes(message), `${title}: ${results[title][1]}`);
  }
  for (const line of [
    'request of throwing route handler: aborted',
    'request of rejecting route handler: aborted',
    'request of a route handler that fails after answering: 200',
  ]) assert.ok(ran.text.includes(line), `${line}\n${ran.text}`);
  assert.equal(results['a listener told to be ignored'][0], 'passed');
  assert.equal(results['the next test'][0], 'passed');
});
