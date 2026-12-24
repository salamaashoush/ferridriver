// What runs around a test, and how the run ends, for each way a test can
// end: the same questions of a TypeScript spec and of a Gherkin scenario
// with JavaScript steps. Rust tests and Rust steps answer them in
// `ferridriver-test/tests/lifecycle.rs` and `ferridriver-bdd/tests/lifecycle.rs`.

import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { passed, run, workspace } from './support.mjs';

const NOTE = `import { appendFileSync } from 'node:fs';
const note = event => appendFileSync('events.log', event + '\\n');
`;

const config = extra => `[test]
testMatch = ["*.spec.ts"]
features = ["*.feature"]
steps = ["steps.ts"]
workers = 1
retries = 0
reporter = [{ name = "list" }]
${extra}`;

async function runIn(command, files, { settings = '', args = [] } = {}) {
  const cwd = await workspace({ 'ferridriver.toml': config(settings), ...files });
  const result = await run([command, '--no-inherit', '--headless', ...args], { cwd });
  const events = await readFile(join(cwd, 'events.log'), 'utf8').catch(() => '');
  return { ...result, cwd, events: events.split('\n').filter(Boolean) };
}

const spec = (source, options) => runIn('test', { 'case.spec.ts': NOTE + source }, options);

const scenarios = (steps, feature, options) =>
  runIn('bdd', { 'steps.ts': NOTE + steps, 'case.feature': feature }, options);

const FEATURE = 'Feature: f\n  Scenario: one\n    Given it runs\n';

test('a selection without tests fails unless it may be empty', async () => {
  const empty = { args: ['--grep', 'nobody'] };
  const allowed = { args: ['--grep', 'nobody', '--pass-with-no-tests'] };
  const body = `import { test } from '@ferridriver/test'; test('one', () => {});`;
  const steps = `Given('it runs', () => {});`;
  assert.equal((await spec(body, empty)).code, 1);
  passed(await spec(body, allowed));
  assert.equal((await scenarios(steps, FEATURE, empty)).code, 1);
  passed(await scenarios(steps, FEATURE, allowed));

  const nobody = { args: ['--tags', '@nobody'] };
  const missed = await scenarios(steps, FEATURE, nobody);
  assert.equal(missed.code, 1, missed.text);
  assert.match(missed.text, /No tests found/);
  passed(await scenarios(steps, FEATURE, { settings: 'passWithNoTests = true', ...nobody }));
});

const WORKER_FIXTURE = `const test = base.extend({
  pool: [async ({}, use) => { await use(1); throw new Error('pool would not drain'); }, { scope: 'worker' }],
});`;

test('a worker fixture that fails to tear down fails the run', async () => {
  const fromSpec = await spec(`import { test as base } from '@ferridriver/test';
    ${WORKER_FIXTURE}
    test('uses it', ({ pool }) => { note('ran ' + pool); });`);
  const fromScenario = await scenarios(`const base = ferridriver.test;
    ${WORKER_FIXTURE}
    bindSteps(test).Given('it runs', async ({ pool }) => { note('ran ' + pool); });`, FEATURE);
  for (const result of [fromSpec, fromScenario]) {
    assert.deepEqual(result.events, ['ran 1'], result.text);
    assert.notEqual(result.code, 0, result.text);
    assert.match(result.text, /pool would not drain/);
  }
});

for (const isolate of ['worker', 'feature', 'scenario']) {
  test(`an AfterAll hook that throws fails the run with isolate = ${isolate}`, async () => {
    const result = await runIn('bdd', {
      'steps.ts': `${NOTE}
        Given('it runs', () => note('ran'));
        AfterAll(() => { throw new Error('nothing to stop'); });`,
      'a.feature': FEATURE,
      'b.feature': 'Feature: g\n  Scenario: two\n    Given it runs\n',
    }, { settings: `isolate = "${isolate}"` });
    assert.deepEqual(result.events, ['ran', 'ran'], result.text);
    assert.notEqual(result.code, 0, result.text);
    assert.match(result.text, /nothing to stop/);
  });
}
