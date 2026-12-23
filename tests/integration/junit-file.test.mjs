import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { run, workspace } from './support.mjs';

async function cases(options) {
  const cwd = await workspace({
    'ferridriver.config.ts': `export default {
      testMatch: ['e2e/**/*.spec.ts'],
      reporter: [['junit', { outputFile: 'junit.xml', ...${JSON.stringify(options)} }]],
    };`,
    'e2e/shop/cart.spec.ts': `import { test } from '@playwright/test'; test('adds', () => {});`,
  });
  const result = await run(['test', '--no-inherit'], { cwd });
  assert.equal(result.code, 0, result.text);
  const xml = await readFile(join(cwd, 'junit.xml'), 'utf8').catch(() => readFile(join(cwd, 'test-results/junit.xml'), 'utf8'));
  return xml.match(/<testcase [^>]*>/)[0];
}

test('a testcase names its file when asked to', async () => {
  assert.doesNotMatch(await cases({}), / file=/);
  assert.match(await cases({ addFileAttribute: true }), / file="e2e\/shop\/cart\.spec\.ts"/);
  assert.match(await cases({ addFileAttribute: true, fileRoot: 'e2e' }), / file="shop\/cart\.spec\.ts"/);
});
