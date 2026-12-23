import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { passed, quote, run, workspace } from './support.mjs';

const NO_CI = { GITHUB_ACTIONS: '', GITLAB_CI: '', JENKINS_URL: '' };

async function observe(config, { args = [], env = {}, git = false } = {}) {
  const cwd = await workspace({
    'ferridriver.config.ts': `export default ${JSON.stringify({ ...config, reporter: './reporter.mjs' })};`,
    'reporter.mjs': `import { writeFileSync } from 'node:fs';
      export default class Reporter {
        onBegin(config, suite) {
          writeFileSync('seen.json', JSON.stringify({ config, tests: suite.allTests().map(t => ({ title: t.title, tags: t.tags })) }));
        }
      }`,
    'a.spec.ts': `import { test } from '@playwright/test';
      test.describe.configure({ mode: 'parallel' });
      for (const name of ['one', 'two', 'three', 'four']) test(name, { tag: '@own' }, () => {});
`,
  });
  if (git) {
    const done = await commands.exec('probe', { command: `cd ${quote(cwd)} && git init -q -b trunk && git add . \
      && git -c user.name=sashoush -c user.email=sashoush@example.com -c commit.gpgsign=false commit -qm 'first words' \
      && echo '// changed' >> a.spec.ts` });
    assert.equal(done.exitCode, 0, done.stderr);
  }
  const result = await run(['test', '--no-inherit', ...args], { cwd, env: { ...NO_CI, ...env } });
  const seen = result.code === 0 ? JSON.parse(await readFile(join(cwd, 'seen.json'), 'utf8')) : undefined;
  return { ...result, seen };
}

test('every test has the tags of the run, which --grep sees', async () => {
  const result = await observe({ tag: ['@nightly', '@linux'] }, { args: ['--grep', '@nightly'] });
  passed(result);
  assert.deepEqual(result.seen.tests.map(t => t.tags), Array(4).fill(['@nightly', '@linux', '@own']));
  assert.deepEqual(result.seen.config.tags, ['@nightly', '@linux']);
  const wrong = await observe({ tag: 'nightly' });
  assert.notEqual(wrong.code, 0);
  assert.match(wrong.text, /Tag must start with "@" symbol, got "nightly" instead/);
});

test('shard splits the tests, and --shard wins over it', async () => {
  const titles = async (current, args) => {
    const result = await observe({ shard: { current, total: 2 } }, { args });
    passed(result);
    return result.seen.tests.map(t => t.title);
  };
  const [first, second] = [await titles(1), await titles(2)];
  assert.ok(first.length < 4 && second.length < 4);
  assert.deepEqual([...first, ...second].sort(), ['four', 'one', 'three', 'two']);
  assert.deepEqual(await titles(1, ['--shard', '2/2']), second);
  assert.match((await observe({ shard: { current: 3, total: 2 } })).text, /shard\.current must be between 1 and shard\.total/);
});

for (const [name, projects] of [['without projects', undefined], ['with projects', [{ name: 'one' }, { name: 'two' }]]]) {
  test(`the commit and the diff reach a reporter ${name}`, async () => {
    const { seen, ...result } = await observe({ projects, captureGitInfo: { commit: true, diff: true } }, { git: true });
    passed(result);
    const { gitCommit, gitDiff, ci } = seen.config.metadata;
    assert.equal(gitCommit.subject, 'first words');
    assert.equal(gitCommit.branch, 'trunk');
    assert.equal(gitCommit.author.name, 'sashoush');
    assert.match(gitDiff, /\+\/\/ changed/);
    assert.equal(ci, undefined);
  });
}

test('on CI the commit is captured unless turned off, elsewhere only when asked', async () => {
  const env = { GITLAB_CI: 'true', CI_COMMIT_SHA: 'abc', CI_PROJECT_URL: 'https://example.com/acme/shop' };
  const onCi = await observe({}, { git: true, env });
  passed(onCi);
  assert.equal(onCi.seen.config.metadata.ci.commitHref, 'https://example.com/acme/shop/-/commit/abc');
  assert.equal(onCi.seen.config.metadata.gitCommit.subject, 'first words');
  const off = await observe({ captureGitInfo: { commit: false } }, { git: true, env });
  assert.equal(off.seen.config.metadata.gitCommit, undefined);
  const local = await observe({}, { git: true });
  assert.equal(local.seen.config.metadata?.gitCommit, undefined);
});
