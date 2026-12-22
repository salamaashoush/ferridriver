import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { binary, passed, quote, run, workspace } from './support.mjs';

const shell = async command => {
  const { exitCode, stdout, stderr } = await commands.exec('probe', { command });
  assert.equal(exitCode, 0, stderr);
  return stdout.trim();
};
const freePort = () =>
  shell(`node -e "const s = require('net').createServer().listen(0, () => { console.log(s.address().port); s.close(); })"`);

const spec = (...titles) =>
  `import { test } from '@playwright/test';\n${titles.map(title => `test('${title}', () => {});`).join('\n')}\n`;

test('testMatch, testIgnore and grep take regular expressions at the top and in a project', async () => {
  const cwd = await workspace({
    'playwright.config.ts': `import { defineConfig } from '@playwright/test';
      export default defineConfig({
        testMatch: [/LOG\\.spec\\.ts$/i, 'deep/**/*.{check,verify}.ts'],
        testIgnore: /slow/,
        projects: [
          { name: 'all' },
          { name: 'smoke', testMatch: /log\\.spec/, grep: /@smoke/ },
          { name: 'rest', testMatch: /log\\.spec/, grepInvert: [/@smoke/, /@later/] },
        ],
      });`,
    'log.spec.ts': spec('one @smoke', 'two @later', 'three'),
    'other.spec.ts': spec('unmatched'),
    'slow/log.spec.ts': spec('ignored'),
    'a/deep/b/x.check.ts': spec('braces'),
    'a/deep/x.verify.ts': spec('braces again'),
  });
  const result = await run(['test', '--no-inherit', '--reporter', 'json'], { cwd });
  passed(result);
  const report = JSON.parse(await readFile(join(cwd, 'test-results', 'results.json'), 'utf8'));
  const ran = [];
  const walk = suite => {
    for (const { title, tests } of suite.specs ?? []) for (const { projectName } of tests) ran.push(`${projectName}: ${title}`);
    (suite.suites ?? []).forEach(walk);
  };
  report.suites.forEach(walk);
  assert.deepEqual(ran.sort(), [
    'all: braces',
    'all: braces again',
    'all: one @smoke',
    'all: three',
    'all: two @later',
    'rest: three',
    'smoke: one @smoke',
  ]);
});

test('a top-level grep in a Playwright config selects tests', async () => {
  const cwd = await workspace({
    'playwright.config.ts': `export default { grep: /@smoke/ };`,
    'a.spec.ts': spec('kept @smoke', 'left out'),
  });
  const result = await run(['test', '--no-inherit', '--reporter', 'list'], { cwd });
  passed(result);
  assert.match(result.stdout, /kept @smoke/);
  assert.doesNotMatch(result.stdout, /left out/);
});

test('console output of a passing test is printed on the stream it went to', async () => {
  const cwd = await workspace({
    'a.spec.ts': `import { test } from '@playwright/test';
      test('says something', () => {
        console.log('hello from the test');
        console.error('and on stderr');
      });`,
  });
  for (const reporter of ['list', 'line', 'dot']) {
    const result = await run(['test', '--no-inherit', '--reporter', reporter], { cwd });
    passed(result);
    assert.equal(result.stdout.split('hello from the test').length, 2, `${reporter}: ${result.text}`);
    assert.match(result.stderr, /and on stderr/, `${reporter}: ${result.text}`);
  }
  const quiet = await run(['test', '--no-inherit', '--reporter', 'list', '--quiet'], { cwd });
  passed(quiet);
  assert.doesNotMatch(quiet.text, /hello from the test/);
});

const server = `require('node:http').createServer((request, response) => response.end('from ' + process.cwd())).listen(process.env.PORT)`;
const serverSpec = address => `import { expect, test } from '@playwright/test';
  test('the server answers', async ({ request, baseURL }) => {
    expect(await (await request.get('${address}')).text()).toMatch(/app$/);
    expect(baseURL).toBe('${address}');
  });`;

for (const [how, wrap] of [['one server', it => it], ['a list', it => `[${it}]`]])
  for (const by of ['port', 'url'])
    test(`webServer takes ${how} waited for by ${by}`, async () => {
      const port = await freePort();
      const address = `http://localhost:${port}`;
      const cwd = await workspace({
        'playwright.config.ts': `export default { webServer: ${wrap(`{ command: 'node server.cjs', cwd: 'app',
          env: { PORT: '${port}' }, ${by === 'port' ? `port: ${port}` : `url: '${address}'`} }`)} };`,
        'app/server.cjs': server,
        'a.spec.ts': serverSpec(address),
      });
      passed(await run(['test', '--no-inherit'], { cwd }));
    });

test('a port in use is an error, or is reused when asked', async () => {
  for (const reuse of [false, true]) {
    const port = await freePort();
    const address = `http://localhost:${port}`;
    const cwd = await workspace({
      'a.spec.ts': serverSpec(address),
      'app/server.cjs': server,
      'playwright.config.ts': `export default { webServer: { command: 'sleep 60', port: ${port}, reuseExistingServer: ${reuse} } };`,
    });
    // The server lives as long as the command that starts it, so the run is part of that command.
    const { exitCode, stdout, stderr } = await commands.exec('probe', {
      command: `cd ${quote(join(cwd, 'app'))}; PORT=${port} node server.cjs & server=$!; cd ..
        for i in $(seq 100); do curl -s ${address} > /dev/null && break; sleep 0.05; done
        ${quote(binary)} test --no-inherit; code=$?; kill $server; exit $code`,
    });
    if (reuse) assert.equal(exitCode, 0, stdout + stderr);
    else assert.match(stdout + stderr, /is already used/);
  }
});

test('an invalid config names the option', async () => {
  const cwd = await workspace({
    'playwright.config.ts': `export default { webServer: { command: 'x', port: 'eighty' } };`,
    'a.spec.ts': spec('x'),
  });
  const result = await run(['test', '--no-inherit'], { cwd });
  assert.notEqual(result.code, 0);
  assert.match(result.text, /webServer/);
});
