import assert from 'node:assert/strict';
import { readFile, stat } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { passed, quote, run, workspace } from './support.mjs';

const spec = (...calls) => `import { test, expect } from '@playwright/test';
test.beforeEach(({ page }) => page.setContent('<ul><li>One</li><li>\`Two\`</li></ul>'));
${calls.map((call, i) => `test('t${i}', async ({ page }) => {
  ${call}
});`).join('\n')}
`;
const LIST = `\`
    - list:
      - listitem: One
      - listitem: "\\\`Two\\\`"
  \``;
const OLD = "await expect(page.locator('ul')).toMatchAriaSnapshot(`\n    - list:\n      - listitem: Three\n  `, { timeout: 300 });";
const NEW = `await expect(page.locator('ul')).toMatchAriaSnapshot(${LIST}, { timeout: 300 });`;

async function update(source, args, config = {}) {
  const cwd = await workspace({
    'ferridriver.config.ts': `export default ${JSON.stringify({ expect: { timeout: 300 }, ...config })};`,
    'a.spec.ts': source,
  });
  const result = await run(['test', '--no-inherit', ...args], { cwd });
  return { ...result, cwd, source: await readFile(join(cwd, 'a.spec.ts'), 'utf8') };
}

test('a template in the source is updated in place', async () => {
  const kept = `await expect(page).toMatchAriaSnapshot('- list');`;
  const result = await update(spec(OLD, kept), ['-u', '--update-source-method', 'overwrite']);
  passed(result);
  assert.equal(result.source, spec(NEW, kept));
  assert.match(result.text, /New baselines created for:\s+a\.spec\.ts/);
  passed(await run(['test', '--no-inherit'], { cwd: result.cwd }));
});

test('by default the update is a patch that git applies, one for all projects', async () => {
  const result = await update(spec(OLD), ['-u'], { projects: [{ name: 'one' }, { name: 'two' }] });
  passed(result);
  assert.equal(result.source, spec(OLD));
  assert.match(result.text, /git apply test-results\/rebaselines\.patch/);
  await commands.exec('probe', { command: `cd ${quote(result.cwd)} && git apply test-results/rebaselines.patch` });
  assert.equal(await readFile(join(result.cwd, 'a.spec.ts'), 'utf8'), spec(NEW));
});

test('3way leaves both versions in the source', async () => {
  const { source } = await update(spec(OLD), ['-u'], { updateSourceMethod: '3way' });
  assert.match(source, /<<<<<<< HEAD\n {6}- listitem: Three\n=======\n {6}- listitem: One\n[^]*?>>>>>>> SNAPSHOT\n/);
});

test('an empty template is filled in, and the test still fails that once', async () => {
  const result = await update(spec("await expect(page.locator('ul')).toMatchAriaSnapshot('');"), [], { updateSourceMethod: 'overwrite' });
  assert.notEqual(result.code, 0, result.text);
  assert.match(result.text, /A snapshot is not provided, generating new baseline/);
  assert.equal(result.source, spec(`await expect(page.locator('ul')).toMatchAriaSnapshot(${LIST});`));
});

test('nothing is written without being asked', async () => {
  for (const args of [[], ['-u', 'none'], ['-u', 'missing']]) {
    const result = await update(spec(OLD), args);
    assert.notEqual(result.code, 0, result.text);
    assert.equal(result.source, spec(OLD));
    await assert.rejects(stat(join(result.cwd, 'test-results/rebaselines.patch')));
  }
});

test('test files a .gitignore names are left out unless testDir or the config says otherwise', async () => {
  const files = {
    '.gitignore': 'built/\n',
    'kept.spec.ts': `import { test } from '@playwright/test'; test('kept', () => {});`,
    'built/copy.spec.ts': `import { test } from '@playwright/test'; test('copy', () => {});`,
  };
  const listed = async config => {
    const cwd = await workspace({ ...files, 'ferridriver.config.ts': `export default ${JSON.stringify(config)};` });
    const { text } = await run(['test', '--no-inherit', '--list'], { cwd });
    return ['kept', 'copy'].filter(name => new RegExp(`› ${name}|> ${name}`).test(text));
  };
  assert.deepEqual(await listed({}), ['kept']);
  assert.deepEqual(await listed({ respectGitIgnore: false }), ['kept', 'copy']);
  assert.deepEqual(await listed({ testDir: '.' }), ['kept', 'copy']);
  assert.deepEqual(await listed({ testDir: '.', respectGitIgnore: true }), ['kept']);
  assert.deepEqual(await listed({ build: { external: ['**/*.js'] } }), ['kept']);
});
