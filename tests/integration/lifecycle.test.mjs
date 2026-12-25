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

test('a hook and the body each set up the fixtures they ask for', async () => {
  const result = await spec(`import { test as base } from '@ferridriver/test';
    const fixture = (name, options = {}) => [async ({}, use) => {
      note(name + ' up');
      await use(name);
      note(name + ' down');
    }, options];
    const test = base.extend({
      auto: fixture('auto', { auto: true }),
      before: fixture('before'),
      both: fixture('both'),
      body: fixture('body'),
      after: fixture('after'),
      skipped: fixture('skipped'),
    });
    test.describe('one', () => {
      test.beforeEach(({ before, both }) => note('beforeEach'));
      test.afterEach(({ after }) => note('afterEach'));
      test('body', ({ body, both }) => note('test'));
    });
    test.describe('two', () => {
      test.beforeEach(() => { note('fails'); throw new Error('hook'); });
      test.afterEach(({ after }) => note('afterEach'));
      test('unreached', ({ skipped }) => note('never'));
    });`);
  assert.equal(result.code, 1, result.output);
  // As Playwright 1.60 runs the same file.
  assert.deepEqual(result.events, [
    ...['auto up', 'before up', 'both up', 'beforeEach', 'body up', 'test', 'after up', 'afterEach'],
    ...['after down', 'body down', 'both down', 'before down', 'auto down'],
    ...['auto up', 'fails', 'after up', 'afterEach', 'after down', 'auto down'],
  ]);
});

test('every beforeEach hook runs, though one before it failed', async () => {
  const hooks = second => `import { test } from '@ferridriver/test';
    test.beforeEach(() => { note('first'); throw new Error('first broke'); });
    test.beforeEach(() => { note('second'); ${second} });
    test.beforeEach(() => note('third'));
    test.afterEach(({}, info) => note(info.errors.map(error => error.message).join()));
    test('one', () => note('body'));`;
  const failed = await spec(hooks(`throw new Error('second broke');`));
  assert.equal(failed.code, 1, failed.output);
  assert.deepEqual(failed.events, ['first', 'second', 'third', 'first broke,second broke']);
  const skipped = await spec(hooks('test.skip();'));
  assert.equal(skipped.code, 1, skipped.output);
  assert.deepEqual(skipped.events, ['first', 'second', 'first broke']);
});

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

// `status` is the word `testInfo.status` has for it, `result` the one an
// `After` hook reads. A runaway loop never lets go of the VM it runs in.
const ENDS = [
  { name: 'passes', body: '', status: 'passed', result: 'PASSED', code: 0 },
  { name: 'fails', body: `throw new Error('no');`, status: 'failed', result: 'FAILED', code: 1 },
  { name: 'fails as expected', body: `throw new Error('no');`, status: 'failed', result: 'FAILED', code: 0, expected: true },
  { name: 'times out', body: 'await new Promise(() => {});', status: 'timedOut', result: 'FAILED', code: 1 },
  { name: 'runs away', body: 'for (;;);', status: 'timedOut', result: 'FAILED', code: 1 },
  { name: 'skips itself', body: 'test.skip();', status: 'skipped', result: 'SKIPPED', code: 0 },
];

for (const { name, body, status, result: verdict, code, expected } of ENDS) {
  test(`hooks and fixtures are left when a test ${name}`, async () => {
    const settings = 'timeout = 500';
    const fromSpec = await spec(`import { test as base } from '@ferridriver/test';
      const test = base.extend({ res: async ({}, use) => { note('up'); await use(1); note('down'); } });
      const each = scope => {
        test.beforeAll(() => note(scope + ' beforeAll'));
        test.afterAll(() => note(scope + ' afterAll'));
        test.beforeEach(({ res }) => note(scope + ' beforeEach'));
        test.afterEach(({}, info) => note(scope + ' afterEach ' + info.status));
      };
      each('file');
      test.describe('outer', () => {
        each('outer');
        test.describe('inner', () => {
          test${expected ? '.fail' : ''}('it', async ({ res }) => { note('body'); ${body} });
        });
      });`, { settings });
    assert.deepEqual(fromSpec.events, [
      'file beforeAll', 'outer beforeAll', 'up', 'file beforeEach', 'outer beforeEach', 'body',
      `outer afterEach ${status}`, `file afterEach ${status}`, 'down', 'outer afterAll', 'file afterAll',
    ], fromSpec.text);
    assert.equal(fromSpec.code, code, fromSpec.text);

    const fromScenario = await scenarios(`
      const test = ferridriver.test.extend({ res: async ({}, use) => { note('up'); await use(1); note('down'); } });
      BeforeAll(() => note('beforeAll'));
      AfterAll(() => note('afterAll'));
      Before(() => note('before'));
      After(({ result }) => note('after ' + result.status));
      bindSteps(test).Given('it runs', async ({ res }) => { note('body'); ${body} });`,
      expected ? FEATURE.replace('  Scenario', '  @fail\n  Scenario') : FEATURE, { settings });
    assert.deepEqual(
      fromScenario.events,
      ['beforeAll', 'up', 'before', 'body', `after ${verdict}`, 'down', 'afterAll'],
      fromScenario.text,
    );
    assert.equal(fromScenario.code, code, fromScenario.text);
  });
}

for (const [name, hang] of [['waits forever', 'await new Promise(() => {});'], ['runs away', 'for (;;);']]) {
  test(`a hook after a test that ${name} costs that test and no other`, async () => {
    const settings = 'timeout = 500';
    const fromSpec = await spec(`import { test as base } from '@ferridriver/test';
      const test = base.extend({ res: async ({}, use) => { await use(1); note('down'); } });
      test.afterEach(async ({ res }, info) => { if (info.title === 'one') { ${hang} } });
      test('one', () => note('one'));
      test('two', () => note('two'));`, { settings });
    const fromScenario = await scenarios(`
      const test = ferridriver.test.extend({ res: async ({}, use) => { await use(1); note('down'); } });
      After(async ({ pickle }) => { if (pickle.name === 'one') { ${hang} } });
      bindSteps(test).Given('{word} runs', async ({ res }, name) => note(name));`,
      'Feature: f\n  Scenario: one\n    Given one runs\n  Scenario: two\n    Given two runs\n', { settings });
    for (const result of [fromSpec, fromScenario]) {
      assert.deepEqual(result.events, ['one', 'down', 'two', 'down'], result.text);
      assert.equal(result.code, 1, result.text);
      assert.match(result.text, /1 passed/);
    }
  });
}

test('a test that skips before its hooks has none of them run', async () => {
  const result = await spec(`import { test } from '@ferridriver/test';
    test.beforeEach(() => note('beforeEach'));
    test.afterEach(() => note('afterEach'));
    test.describe('off', () => {
      test.skip(() => true, 'not here');
      test('one', () => note('one'));
    });`);
  passed(result);
  assert.deepEqual(result.events, []);
});

test('two describes with one title keep their own hooks', async () => {
  const result = await spec(`import { test } from '@ferridriver/test';
    for (const name of ['a', 'b']) {
      test.describe('twin', () => {
        test.beforeAll(() => note('beforeAll ' + name));
        test.beforeEach(() => note('beforeEach ' + name));
        test.afterAll(() => note('afterAll ' + name));
        test(name, () => note(name));
      });
    }`);
  passed(result);
  assert.deepEqual(result.events, [
    'beforeAll a', 'beforeEach a', 'a', 'afterAll a', 'beforeAll b', 'beforeEach b', 'b', 'afterAll b',
  ]);
});

test('a file is let go of before the next one starts', async () => {
  const file = name => `${NOTE}import { test } from '@ferridriver/test';
    test.beforeAll(() => note('${name} up'));
    test.afterAll(() => note('${name} down'));
    test('${name}', () => note('${name}'));`;
  const result = await runIn('test', { 'a.spec.ts': file('a'), 'b.spec.ts': file('b') });
  passed(result);
  assert.deepEqual(result.events, ['a up', 'a', 'a down', 'b up', 'b', 'b down']);
});

test('the tests of a file run in order unless the run is fully parallel', async () => {
  const wait = `const other = async (mine, theirs) => {
    note(mine);
    for (let i = 0; i < 40 && !readFileSync('events.log', 'utf8').includes(theirs); i += 1)
      await new Promise(done => setTimeout(done, 50));
    if (!readFileSync('events.log', 'utf8').includes(theirs)) throw new Error('ran alone');
  };`;
  const source = `import { readFileSync } from 'node:fs';
    import { test } from '@ferridriver/test';
    ${wait}
    test('one', () => other('one', 'two'));
    test('two', () => other('two', 'one'));`;
  const steps = `import { readFileSync } from 'node:fs';
    ${wait}
    Given('{word} waits for {word}', (mine, theirs) => other(mine, theirs));`;
  const feature = 'Feature: f\n  Scenario: a\n    Given one waits for two\n  Scenario: b\n    Given two waits for one\n';
  const together = { args: ['--workers', '2'], settings: 'fullyParallel = true' };
  const inOrder = { args: ['--workers', '2'] };
  for (const [ran, code] of [
    [await spec(source, inOrder), 1],
    [await spec(source, together), 0],
    [await scenarios(steps, feature, inOrder), 1],
    [await scenarios(steps, feature, together), 0],
  ]) assert.equal(ran.code, code, ran.text);
});
