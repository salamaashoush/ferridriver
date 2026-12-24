// What a flag does to a config whose projects say otherwise, and what one
// flag must not do to another.

import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { passed, run, workspace } from './support.mjs';

const NOTE = `import { appendFileSync } from 'node:fs';
const note = event => appendFileSync('events.log', event + '\\n');
`;

async function suite(files) {
  const cwd = await workspace(files);
  let read = 0;
  return async (command, ...args) => {
    const result = await run([command, '--no-inherit', '--headless', ...args], { cwd });
    const log = await readFile(join(cwd, 'events.log'), 'utf8').catch(() => '');
    const events = log.slice(read).split('\n').filter(Boolean);
    read = log.length;
    return { ...result, cwd, events };
  };
}

test('a flag goes over what a project sets, and a project over the suite', async () => {
  const ran = await suite({
    'ferridriver.toml': `[test]
testMatch = ["*.spec.ts"]
workers = 1
timeout = 11000
reporter = [{ name = "list" }]

[test.browser.use]
hasTouch = true
offline = true
javaScriptEnabled = false

[[test.projects]]
name = "own"
retries = 1
timeout = 22000
outputDir = "own-results"
[test.projects.use]
baseURL = "http://project.example.com"
trace = "off"
hasTouch = false
javaScriptEnabled = true
`,
    'case.spec.ts': `${NOTE}import { basename } from 'node:path';
import { test } from '@ferridriver/test';
test('reads', ({ baseURL, hasTouch, offline, javaScriptEnabled }, info) => {
  const { retries, timeout, outputDir, use } = info.project;
  note(JSON.stringify({ retries, timeout, outputDir: basename(outputDir), trace: use.trace?.mode ?? use.trace, baseURL, hasTouch, offline, javaScriptEnabled }));
});`,
  });
  const own = await ran('test');
  passed(own);
  assert.deepEqual(JSON.parse(own.events[0]), {
    retries: 1,
    timeout: 22000,
    outputDir: 'own-results',
    trace: 'off',
    baseURL: 'http://project.example.com',
    hasTouch: false,
    offline: true,
    javaScriptEnabled: true,
  });

  const flagged = await ran('test', '--retries', '2', '--timeout', '33000');
  passed(flagged);
  const { retries, timeout } = JSON.parse(flagged.events[0]);
  assert.deepEqual({ retries, timeout }, { retries: 2, timeout: 33000 });
});

const TWO_PROJECTS = `[test]
testMatch = ["*.spec.ts"]
workers = 1
reporter = [{ name = "list" }]

[[test.projects]]
name = "setup"
testMatch = ["setup.spec.ts"]

[[test.projects]]
name = "main"
testMatch = ["main.spec.ts"]
dependencies = ["setup"]
outputDir = "main-results"
`;

test('--repeat-each repeats the project, not what it depends on', async () => {
  const ran = await suite({
    'ferridriver.toml': TWO_PROJECTS,
    'setup.spec.ts': `${NOTE}import { test } from '@ferridriver/test'; test('s', () => note('setup'));`,
    'main.spec.ts': `${NOTE}import { test } from '@ferridriver/test'; test('m', () => note('main'));`,
  });
  const result = await ran('test', '--project', 'main', '--repeat-each', '3');
  passed(result);
  assert.deepEqual(result.events, ['setup', 'main', 'main', 'main']);
});

for (const flag of [['--grep', 'm'], ['--shard', '1/1'], ['--tag', '@x']]) {
  test(`${flag[0]} leaves the project another depends on whole`, async () => {
    const ran = await suite({
      'ferridriver.toml': TWO_PROJECTS,
      'setup.spec.ts': `${NOTE}import { test } from '@ferridriver/test';
for (const title of ['a', 'b']) test(title, () => note(title));`,
      'main.spec.ts': `${NOTE}import { test } from '@ferridriver/test';
test('m', { tag: '@x' }, () => note('main'));`,
    });
    const result = await ran('test', ...flag);
    passed(result);
    assert.deepEqual(result.events, ['a', 'b', 'main'], result.text);
  });
}

test('--last-failed finds what failed in a project with its own outputDir', async () => {
  const ran = await suite({
    'ferridriver.toml': TWO_PROJECTS,
    'setup.spec.ts': `${NOTE}import { test } from '@ferridriver/test'; test('s', () => note('setup'));`,
    'main.spec.ts': `${NOTE}import { test } from '@ferridriver/test';
test('good', () => note('good'));
test('bad', () => { note('bad'); throw new Error('no'); });`,
  });
  assert.deepEqual((await ran('test')).events, ['setup', 'good', 'bad']);
  const again = await ran('test', '--last-failed');
  assert.equal(again.code, 1, again.text);
  assert.deepEqual(again.events, ['setup', 'bad'], again.text);
});

const BDD = `[test]
features = ["*.feature"]
steps = ["steps.ts"]
workers = 1
fullyParallel = true
reporter = [{ name = "list" }]
`;

test('--step-timeout limits a step and leaves its scenario the time it had', async () => {
  const ran = await suite({
    'ferridriver.toml': BDD,
    'steps.ts': `Given('a wait of {int} ms', ms => new Promise(done => setTimeout(done, ms)));`,
    'a.feature': `Feature: f
  Scenario: many
    Given a wait of 250 ms
    And a wait of 250 ms
    And a wait of 250 ms
  Scenario: long
    Given a wait of 3000 ms
`,
  });
  const result = await ran('bdd', '--step-timeout', '600');
  assert.equal(result.code, 1, result.text);
  assert.match(result.text, /1 passed/);
  assert.match(result.text, /1 failed/);
  assert.match(result.text, /600/);
  assert.doesNotMatch(result.text, /Test timeout/);
});

test('a random order stays what its seed makes it once durations are known', async () => {
  const scenarios = Array.from({ length: 8 }, (_, i) => `  Scenario: s${i}\n    Given ${i} runs for ${i * 40} ms\n`);
  const ran = await suite({
    'ferridriver.toml': BDD,
    'steps.ts': `${NOTE}Given('{int} runs for {int} ms', (n, ms) => {
      note(n);
      return new Promise(done => setTimeout(done, ms));
    });`,
    'a.feature': `Feature: f\n${scenarios.join('')}`,
  });
  const first = await ran('bdd', '--order', 'random:7');
  const second = await ran('bdd', '--order', 'random:7');
  passed(first);
  passed(second);
  assert.notDeepEqual(first.events, ['0', '1', '2', '3', '4', '5', '6', '7']);
  assert.deepEqual(second.events, first.events);
});
