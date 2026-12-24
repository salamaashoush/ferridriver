import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { run, workspace } from './support.mjs';

// `retryStrategy: 'isolated'` (Playwright 1.62) runs every retry after
// the rest of the suite, one at a time.
async function events(strategy) {
  const cwd = await workspace({
    'ferridriver.toml': `[test]\ntestMatch = ["*.test.mjs"]\nworkers = 3\nretries = 1\nfullyParallel = true\n${strategy ? `retryStrategy = "${strategy}"\n` : ''}`,
    'suite.test.mjs': `import { test, expect } from '@ferridriver/test';
      import { appendFile } from 'node:fs/promises';
      const mark = (kind, name) => appendFile('events.txt', kind + ':' + name + ':' + test.info().retry + '\\n');
      for (const name of ['flaky1', 'flaky2'])
        test(name, async () => {
          await mark('start', name);
          await new Promise(resolve => setTimeout(resolve, 150));
          await mark('end', name);
          expect(test.info().retry).toBe(1);
        });
      for (const name of ['slow1', 'slow2', 'slow3', 'slow4'])
        test(name, async () => {
          await mark('start', name);
          await new Promise(resolve => setTimeout(resolve, 400));
          await mark('end', name);
        });`,
  });
  const result = await run(['test', '--no-inherit', '--config', 'ferridriver.toml'], { cwd });
  assert.equal(result.code, 0, result.text);
  assert.match(result.text, /2 flaky/);
  return (await readFile(join(cwd, 'events.txt'), 'utf8')).trim().split('\n').map(line => {
    const [kind, name, retry] = line.split(':');
    return { kind, name, retry: Number(retry) };
  });
}

test('isolated retries wait for the suite and run one at a time', async () => {
  const log = await events('isolated');
  const firstRetry = log.findIndex(event => event.retry === 1);
  assert.ok(firstRetry > 0);
  // Nothing from a first attempt happens once the retries begin.
  assert.deepEqual(log.slice(firstRetry).filter(event => event.retry === 0), []);
  // The retries do not overlap: each ends before the next starts.
  assert.deepEqual(log.slice(firstRetry).map(event => event.kind), ['start', 'end', 'start', 'end']);
});

test('immediate retries, the default, run while the suite is still going', async () => {
  const log = await events('');
  const firstRetry = log.findIndex(event => event.retry === 1);
  assert.ok(log.slice(firstRetry).some(event => event.retry === 0), JSON.stringify(log));
});

async function order(strategy) {
  const cwd = await workspace({
    'ferridriver.toml': `[test]\ntestMatch = ["*.test.mjs"]\nworkers = 1\nretries = 1\nfullyParallel = true\nretryStrategy = "${strategy}"\n`,
    'suite.test.mjs': `import { test, expect } from '@ferridriver/test';
      import { appendFile } from 'node:fs/promises';
      const mark = name => appendFile('order.txt', name + test.info().retry + '\\n');
      test('flaky', async () => { await mark('flaky'); expect(test.info().retry).toBe(1); });
      for (const name of ['a', 'b', 'c', 'd'])
        test(name, async () => {
          await mark(name);
          await new Promise(resolve => setTimeout(resolve, 100));
        });`,
  });
  const result = await run(['test', '--no-inherit', '--config', 'ferridriver.toml'], { cwd });
  assert.equal(result.code, 0, result.text);
  return (await readFile(join(cwd, 'order.txt'), 'utf8')).trim().split('\n');
}

test('an immediate retry goes ahead of the tests still queued', async () => {
  const ran = await order('immediate');
  assert.ok(ran.indexOf('flaky1') <= 2, JSON.stringify(ran));
});

test('a deferred retry waits for the tests that have not run yet', async () => {
  assert.deepEqual(await order('deferred'), ['flaky0', 'a0', 'b0', 'c0', 'd0', 'flaky1']);
});

const conditional = `import { test, expect } from '@ferridriver/test';
  import { appendFile } from 'node:fs/promises';
  const mark = name => appendFile('order.txt', name + test.info().retry + '\\n');
  test('crash', async () => { await mark('crash'); throw new Error('Target crashed'); });
  test('wrong', async () => { await mark('wrong'); expect(1).toBe(2); });`;

async function attempts(files, args) {
  const cwd = await workspace(files);
  const result = await run(['test', '--no-inherit', ...args], { cwd });
  assert.equal(result.code, 1, result.text);
  const ran = (await readFile(join(cwd, 'order.txt'), 'utf8')).trim().split('\n');
  return { crash: ran.filter(name => name.startsWith('crash')).length, wrong: ran.filter(name => name.startsWith('wrong')).length };
}

test('the largest count whose condition matches the error applies', async () => {
  assert.deepEqual(await attempts({
    'ferridriver.config.ts': `export default { testMatch: ['*.test.mjs'], retries: [{ count: 1 }, { count: 3, condition: /target CRASHED/i }] };`,
    'suite.test.mjs': conditional,
  }, ['--config', 'ferridriver.config.ts']), { crash: 4, wrong: 2 });
});

test('describe.configure takes conditional retries', async () => {
  assert.deepEqual(await attempts({
    'ferridriver.toml': '[test]\ntestMatch = ["*.test.mjs"]\nretries = 2\n',
    'suite.test.mjs': conditional.replace("test('crash'", "test.describe.configure({ retries: [{ count: 1, condition: /Target crashed/ }] });\n  test('crash'"),
  }, ['--config', 'ferridriver.toml']), { crash: 2, wrong: 1 });
});

test('a condition the runner cannot match is refused', async () => {
  const cwd = await workspace({
    'ferridriver.toml': '[test]\ntestMatch = ["*.test.mjs"]\nretries = [{ count = 1, condition = { regExp = "(?=crash)" } }]\n',
    'suite.test.mjs': conditional,
  });
  const result = await run(['test', '--no-inherit', '--config', 'ferridriver.toml'], { cwd });
  assert.notEqual(result.code, 0);
  assert.match(result.text, /condition \/\(\?=crash\)\/ cannot be used/);
});
