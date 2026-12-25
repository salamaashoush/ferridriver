import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { passed, run, workspace } from './support.mjs';

test('native playwright-bdd module supports createBdd(), $-fixtures, lifecycle aliases, and helpers', async () => {
  const cwd = await workspace({
    'features/pbdd.feature': `@suite
Feature: Native playwright-bdd
  @smoke @tag-a:1
  Scenario: Zero-arg createBdd and built-in dollar fixtures
    Given I inspect the built-in fixtures
    Then the step title and tags were observed
    And the config helpers return playwright-bdd values
`,
    'steps/pbdd.steps.ts': `import { expect } from '@ferridriver/test';
import {
  createBdd,
  DataTable,
  defineBddConfig,
  cucumberReporter,
} from 'playwright-bdd';

const {
  Given,
  Then,
  BeforeWorker,
  AfterWorker,
  BeforeScenario,
  AfterScenario,
  BeforeStep,
  AfterStep,
} = createBdd();

const trace: string[] = [];

BeforeWorker(async ({ $workerInfo }) => {
  expect(typeof $workerInfo.workerIndex).toBe('number');
  trace.push('beforeWorker');
});

AfterWorker(async ({ $workerInfo }) => {
  expect(typeof $workerInfo.workerIndex).toBe('number');
  trace.push('afterWorker');
});

BeforeScenario(async ({ $tags, $uri, $testInfo }) => {
  expect($tags).toContain('@smoke');
  expect($tags).toContain('@tag-a:1');
  expect($uri).toContain('pbdd.feature');
  expect($testInfo.title).toContain('Zero-arg createBdd');
  trace.push('beforeScenario');
});

AfterScenario(async ({ $tags }) => {
  expect($tags).toContain('@suite');
  trace.push('afterScenario');
});

BeforeStep(async ({ $step }) => {
  trace.push('beforeStep:' + $step.title);
});

AfterStep(async ({ $step }) => {
  trace.push('afterStep:' + $step.title);
});

Given('I inspect the built-in fixtures', async ({ $tags, $uri, $step, $testInfo, $test, $workerInfo }) => {
  expect($tags).toContain('@suite');
  expect($tags).toContain('@smoke');
  expect($uri).toContain('pbdd.feature');
  expect($step.title).toBe('I inspect the built-in fixtures');
  expect($testInfo.title).toContain('Zero-arg createBdd');
  expect(typeof $test.skip).toBe('function');
  expect(typeof $workerInfo.parallelIndex).toBe('number');
});

Then('the step title and tags were observed', async ({ $step }) => {
  expect($step.title).toBe('the step title and tags were observed');
  expect(trace).toContain('beforeWorker');
  expect(trace).toContain('beforeScenario');
  expect(trace).toContain('beforeStep:I inspect the built-in fixtures');
  expect(trace).toContain('afterStep:I inspect the built-in fixtures');
});

Then('the config helpers return playwright-bdd values', async () => {
  expect(defineBddConfig({ outputDir: '.gen' })).toBe('.gen');
  expect(defineBddConfig({})).toBe('.features-gen');
  expect(cucumberReporter('json', { outputFile: 'out.json' })).toEqual([
    'cucumber-json',
    { outputFile: 'out.json' },
  ]);
  expect(cucumberReporter('message', { outputFile: 'out.ndjson' })).toEqual([
    'messages',
    { outputFile: 'out.ndjson' },
  ]);
  expect(typeof DataTable).toBe('function');
});
`,
    'ferridriver.toml': `[test]
workers = 1
features = "features/**/*.feature"
steps = "steps/**/*.ts"
[test.browser]
executablePath = "/nonexistent/ferridriver-browser-probe"
headless = true
`,
  });

  passed(await run(['bdd', '--no-inherit'], { cwd }));
});

test('createBdd(test, { worldFixture }) binds this to the named fixture with positional Cucumber args', async () => {
  const cwd = await workspace({
    'features/world.feature': `Feature: worldFixture
  Scenario: Bound world fixture receives positional arguments
    Given the counter starts at 10
    When I add 5
    Then the counter value is 15
`,
    'steps/world.steps.ts': `import { expect, test as base } from '@ferridriver/test';
import { createBdd } from 'playwright-bdd';

class CounterWorld {
  count = 0;
  add(n: number) { this.count += n; }
}

const test = base.extend<{ world: CounterWorld }>({
  world: async ({}, use) => {
    await use(new CounterWorld());
  },
});

const { Given, When, Then } = createBdd(test, { worldFixture: 'world' });

Given('the counter starts at {int}', function (this: CounterWorld, start: number) {
  this.count = start;
});

When('I add {int}', function (this: CounterWorld, delta: number) {
  this.add(delta);
});

Then('the counter value is {int}', function (this: CounterWorld, expected: number) {
  expect(this.count).toBe(expected);
});
`,
    'ferridriver.toml': `[test]
workers = 1
features = "features/**/*.feature"
steps = "steps/**/*.ts"
[test.browser]
executablePath = "/nonexistent/ferridriver-browser-probe"
headless = true
`,
  });

  passed(await run(['bdd', '--no-inherit'], { cwd }));
});

test('playwright-bdd @retries:N tag retries failing scenarios with clean scenario isolation', async () => {
  const cwd = await workspace({
    'features/retries.feature': `Feature: Retries tag
  @retries:2
  Scenario: Flaky scenario passes on retry
    Given a flaky step succeeds on attempt 2
`,
    'steps/retries.steps.ts': `import { createBdd } from 'playwright-bdd';

const { Given } = createBdd();

Given('a flaky step succeeds on attempt {int}', async ({ $testInfo }, target: number) => {
  if ($testInfo.retry + 1 < target) {
    throw new Error('transient failure on attempt ' + ($testInfo.retry + 1));
  }
});
`,
    'ferridriver.toml': `[test]
workers = 1
isolate = "scenario"
features = "features/**/*.feature"
steps = "steps/**/*.ts"
[test.browser]
executablePath = "/nonexistent/ferridriver-browser-probe"
headless = true
`,
  });

  passed(await run(['bdd', '--no-inherit'], { cwd }));
});

test('Cucumber runtime parity: RegExp flags, param types, bigint/bigdecimal, world attach/link, skip, and hook cleanup', async () => {
  const cwd = await workspace({
    'features/parity.feature': `Feature: Cucumber parity
  Scenario: Expressions, world methods, and DataTable
    Given a case-insensitive HELLO greeting
    And coordinates 12,34 with big 9007199254740993 and decimal 19.95
    And a two-column table:
      | key   | value |
      | alpha | beta  |
    Then world attachments and links work

  Scenario: Skipped step halts remaining steps and reports SKIPPED to After
    Given this step skips dynamically
    Then this step must never execute
`,
    'steps/parity.steps.ts': `import {
  Given,
  Then,
  After,
  defineParameterType,
  setWorldConstructor,
  World,
} from '@cucumber/cucumber';
import { expect } from '@ferridriver/test';

class CustomWorld extends World<{ env?: string }> {
  greeting = '';
}

setWorldConstructor(CustomWorld);

defineParameterType({
  name: 'coords',
  regexp: [/(\\d+),(\\d+)/, /\\((\\d+);(\\d+)\\)/],
  transformer(x: string, y: string) {
    expect(this).toBeInstanceOf(CustomWorld);
    return { x: Number(x), y: Number(y) };
  },
});

const afterStatuses: string[] = [];

After(function ({ result }) {
  afterStatuses.push(result?.status ?? 'NONE');
});

Given(/^a case-insensitive (hello) greeting$/i, function (this: CustomWorld, word: string) {
  this.greeting = word;
});

Given(
  'coordinates {coords} with big {biginteger} and decimal {bigdecimal}',
  function (coords: { x: number; y: number }, big: bigint, dec: string) {
    expect(coords).toEqual({ x: 12, y: 34 });
    expect(big === 9007199254740993n).toBe(true);
    expect(dec).toBe('19.95');
  },
);

Given('a two-column table:', function (table: any) {
  expect(table.rows()).toEqual([['alpha', 'beta']]);
  expect(table.rowsHash()).toEqual({ key: 'value', alpha: 'beta' });
});

Then('world attachments and links work', async function (this: CustomWorld) {
  expect(this.greeting).toBe('HELLO');
  expect(this.parameters.env).toBe('test');
  await this.attach('payload', { mediaType: 'text/plain', fileName: 'note.txt' });
  this.link('https://example.com', 'Example');
});

Given('this step skips dynamically', function () {
  return 'skipped';
});

Then('this step must never execute', function () {
  throw new Error('should have been skipped');
});
`,
    'ferridriver.toml': `[test]
workers = 1
features = "features/**/*.feature"
steps = "steps/**/*.ts"
reporter = [{ name = "cucumber-json", outputFile = "report.json" }]
worldParameters = { env = "test" }
[test.browser]
headless = true
`,
  });

  passed(await run(['bdd', '--no-inherit'], { cwd }));
  const report = JSON.parse(await readFile(join(cwd, 'report.json'), 'utf8'));
  const elements = report[0].elements;
  assert.equal(elements.length, 2);
  const first = elements.find((e) => e.name.includes('Expressions'));
  assert.ok(first.steps.every((s) => s.result.status === 'passed'), JSON.stringify(first));
  const second = elements.find((e) => e.name.includes('Skipped step'));
  assert.ok(second, 'missing skipped scenario');
  assert.ok(
    second.steps.every((s) => s.result.status === 'skipped' || s.hidden),
    JSON.stringify(second),
  );
});

test('ferridriver bdd --list-steps, --grep, and init --bdd work end-to-end', async () => {
  const cwd = await workspace({
    'features/filter.feature': `Feature: CLI filters
  Scenario: Alpha target
    Given step alpha runs

  Scenario: Beta ignored
    Given step beta runs
`,
    'steps/filter.steps.ts': `import { createBdd } from 'playwright-bdd';
const { Given } = createBdd();
Given('step alpha runs', async () => {});
Given('step beta runs', async () => { throw new Error('beta should be filtered out'); });
`,
    'ferridriver.toml': `[test]
workers = 1
builtinSteps = false
features = "features/**/*.feature"
steps = "steps/**/*.ts"
[test.browser]
executablePath = "/nonexistent/ferridriver-browser-probe"
headless = true
`,
  });

  const listed = await run(['bdd', '--no-inherit', '--list-steps', '--format', 'json'], { cwd });
  passed(listed);
  const parsed = JSON.parse(listed.stdout);
  assert.ok(Array.isArray(parsed), listed.stdout);
  assert.equal(parsed.length, 2, listed.stdout);
  assert.ok(parsed.some((s) => s.expression === 'step alpha runs'));
  assert.ok(parsed.every((s) => s.file.includes('filter.steps.ts') && s.line > 0), JSON.stringify(parsed));

  passed(await run(['bdd', '--no-inherit', '--grep', 'Alpha'], { cwd }));

  const scaffoldDir = await workspace({});
  passed(await run(['init', '--bdd'], { cwd: scaffoldDir }));
  passed(await run(['bdd', '--no-inherit', '--dry-run'], { cwd: scaffoldDir }));
});

test('ambiguous step against built-in reports remapped TS source location and builtinSteps hint', async () => {
  const cwd = await workspace({
    'features/ambig.feature': `Feature: Ambiguity hint
  Scenario: Redefines built-in
    Given I navigate to "https://example.com"
`,
    'steps/ambig.steps.ts': `import { createBdd } from 'playwright-bdd';
const { Given } = createBdd();
Given('I navigate to {string}', async () => {});
`,
    'ferridriver.toml': `[test]
workers = 1
features = "features/**/*.feature"
steps = "steps/**/*.ts"
[test.browser]
executablePath = "/nonexistent/ferridriver-browser-probe"
headless = true
`,
  });

  const result = await run(['bdd', '--no-inherit'], { cwd });
  assert.notEqual(result.code, 0, result.text);
  assert.match(result.text, /ambiguous step/i);
  assert.match(result.text, /ambig\.steps\.ts/);
  assert.match(result.text, /builtinSteps = false/);
});

test('auto-discovers untouched playwright.config.ts with defineBddConfig and test from playwright-bdd', async () => {
  const cwd = await workspace({
    'playwright.config.ts': `import { defineConfig } from '@playwright/test';
import { defineBddConfig, cucumberReporter } from 'playwright-bdd';

const testDir = defineBddConfig({
  features: 'features/*.feature',
  steps: 'features/steps/*.ts',
});

export default defineConfig({
  testDir,
  workers: 1,
  reporter: [cucumberReporter('json', { outputFile: 'report.json' })],
  use: {
    baseURL: 'https://example.test',
  },
});
`,
    'features/sample.feature': `Feature: Untouched playwright-bdd config
  Scenario: Uses test exported from playwright-bdd and baseURL from playwright.config.ts
    Given I navigate to "/dashboard"
    Then the target URL is "https://example.test/dashboard"
`,
    'features/steps/fixtures.ts': `import { test as base, createBdd } from 'playwright-bdd';

export const test = base.extend<{ nav: { url: string } }>({
  nav: async ({}, use) => {
    await use({ url: '' });
  },
});

export const { Given, Then } = createBdd(test);
`,
    'features/steps/index.ts': `import { expect } from '@playwright/test';
import { Given, Then } from './fixtures.js';

Given('I navigate to {string}', async ({ nav, baseURL }, path: string) => {
  nav.url = (baseURL ?? '') + path;
});

Then('the target URL is {string}', async ({ nav }, expected: string) => {
  expect(nav.url).toBe(expected);
});
`,
  });

  // Zero flags beyond --no-inherit: auto-discovers playwright.config.ts,
  // wires defineBddConfig features/steps, disables builtinSteps so `I navigate to {string}`
  // does not collide with built-ins, and writes cucumber-json report.
  passed(await run(['bdd', '--no-inherit'], { cwd }));
  const report = JSON.parse(await readFile(join(cwd, 'report.json'), 'utf8'));
  assert.equal(report.length, 1);
  assert.equal(report[0].elements[0].steps.every((s) => s.result.status === 'passed'), true);
});

