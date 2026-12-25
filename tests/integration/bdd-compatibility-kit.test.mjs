import assert from 'node:assert/strict';
import { mkdir, readFile, readdir, writeFile } from 'node:fs/promises';
import { existsSync, readdirSync } from 'node:fs';
import { basename, join } from 'node:path';
import { test } from '@ferridriver/test';
import { repo, run, workspace } from './support.mjs';

const samples = join(repo, 'tests/integration/fixtures/compatibility-kit/samples');

// What a sample needs that neither cucumber-js nor ferridriver has.
const unsupported = {
  'pending-exception': 'a step is pending by returning "pending"',
  'skipped-exception': 'a step is skipped by returning "skipped" or by this.skip()',
  'test-run-exception': 'the option that makes the run itself fail is of the kit\'s own runner',
};

function kinds(envelopes) {
  const counts = {};
  for (const envelope of envelopes) for (const kind of Object.keys(envelope)) counts[kind] = (counts[kind] ?? 0) + 1;
  return counts;
}

function bytes({ body, contentEncoding }) {
  return contentEncoding === 'BASE64' ? body : Buffer.from(body).toString('base64');
}

function attached(attachment) {
  return { mediaType: attachment.mediaType, fileName: attachment.fileName, body: bytes(attachment) };
}

/** What happened in a run, with names in place of ids, times and places. */
function story(envelopes) {
  const of = (kind) => envelopes.filter((envelope) => envelope[kind]).map((envelope) => envelope[kind]);
  const byId = (kind) => new Map(of(kind).map((message) => [message.id, message]));
  const pickles = byId('pickle');
  const hooks = byId('hook');
  const cases = byId('testCase');
  const patterns = new Map(of('stepDefinition').map(({ id, pattern }) => [id, `${pattern.type} ${pattern.source}`]));
  const texts = new Map([...pickles.values()].flatMap(({ steps }) => steps.map(({ id, text }) => [id, text])));
  const hookName = ({ type, name, tagExpression }) => ({ type, name, tagExpression });

  const attempts = of('testCaseStarted').map((started) => {
    const testCase = cases.get(started.testCaseId);
    const pickle = pickles.get(testCase.pickleId);
    const mine = (kind) => of(kind).filter(({ testCaseStartedId }) => testCaseStartedId === started.id);
    const steps = testCase.testSteps.map((step) => ({
      hook: step.hookId && hookName(hooks.get(step.hookId)),
      text: texts.get(step.pickleStepId),
      definitions: step.stepDefinitionIds?.map((id) => patterns.get(id)).sort(),
      arguments: step.stepDefinitionIds?.length === 1
        ? step.stepMatchArgumentsLists[0].stepMatchArguments.map(({ group, parameterTypeName }) =>
            ({ start: group.start, value: group.value, parameterTypeName }))
        : undefined,
      results: mine('testStepFinished').filter(({ testStepId }) => testStepId === step.id)
        .map(({ testStepResult }) => testStepResult.status),
      attachments: mine('attachment').filter(({ testStepId }) => testStepId === step.id).map(attached),
    }));
    return {
      feature: basename(pickle.uri), scenario: pickle.name, attempt: started.attempt, steps,
      willBeRetried: mine('testCaseFinished').map((finished) => finished.willBeRetried),
    };
  });
  const runHooks = of('testRunHookStarted').map(({ id, hookId }) => ({
    ...hookName(hooks.get(hookId)),
    status: of('testRunHookFinished').find((finished) => finished.testRunHookStartedId === id).result.status,
    attachments: of('attachment').filter(({ testRunHookStartedId }) => testRunHookStartedId === id).map(attached),
  }));
  return JSON.parse(JSON.stringify({
    // Attempts at one scenario stay in order; scenarios may take turns.
    attempts: attempts.map((attempt, at) => [`${attempt.feature} ${pickleOrder(attempt)}`, at, attempt])
      .sort(([a, i], [b, j]) => (a < b ? -1 : a > b ? 1 : i - j)).map(([, , attempt]) => attempt),
    runHooks,
    success: of('testRunFinished').map(({ success }) => success),
    kinds: kinds(envelopes),
  }));
}

function pickleOrder(attempt) {
  return `${attempt.scenario} ${attempt.steps.map(({ text }) => text).join('\n')}`;
}

async function messages(path) {
  const lines = (await readFile(path, 'utf8')).split('\n').filter(Boolean);
  return lines.map((line) => JSON.parse(line));
}

/** Runs a sample as it stands and reads back the messages of the run. */
async function perform(sample) {
  const cwd = await workspace({
    'ferridriver.toml': '[test]\nscreenshot = "off"\n',
    'steps/none.ts': 'export {};\n',
  });
  await mkdir(join(cwd, 'samples'));
  for (const file of await readdir(join(samples, sample))) {
    const source = join(samples, sample, file);
    const steps = file.endsWith('.ts') && (await readFile(source, 'utf8'))
      .replaceAll('@cucumber/fake-cucumber', '@cucumber/cucumber')
      .replace('ParameterType }', 'defineParameterType }').replace('\nParameterType(', '\ndefineParameterType(')
      .replaceAll('fs.createReadStream(', 'fs.readFileSync(');
    await writeFile(join(cwd, 'samples', file), steps || await readFile(source));
  }
  const options = join(cwd, 'samples', `${sample}.arguments.txt`);
  const given = existsSync(options) ? (await readFile(options, 'utf8')).trim().replace('--retry', '--retries').split(/\s+/) : [];
  const result = await run([
    'bdd', '--no-inherit', '--workers', '1', ...given, '--steps', 'steps/*.ts', '--steps', 'samples/*.ts',
    '--reporter', 'messages=out.ndjson', 'samples/',
  ], { cwd });
  return { result, report: await messages(join(cwd, 'out.ndjson')).catch(() => assert.fail(result.text)) };
}

for (const sample of readdirSync(samples).filter((name) => !(name in unsupported) && name !== 'unknown-parameter-type')) {
  test(`compatibility kit: ${sample}`, async () => {
    const expected = story(await messages(join(samples, sample, `${sample}.ndjson`)));
    const { result, report } = await perform(sample);
    assert.deepEqual(story(report), expected);
    assert.equal(result.code === 0, expected.success[0], result.text);
  });
}

test('compatibility kit: a definition with an unknown parameter type stops the run', async () => {
  // Cucumber leaves the definition out and calls its steps undefined.
  const { result } = await perform('unknown-parameter-type');
  assert.notEqual(result.code, 0);
  assert.match(result.text, /airport/);
});
