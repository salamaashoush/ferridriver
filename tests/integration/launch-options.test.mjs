import assert from 'node:assert/strict';
import { readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { binary, passed, quote, run, workspace } from './support.mjs';

const REPORT = `import { test } from '@playwright/test';
test('report', async ({ page, channel, launchOptions }) => {
  const seen = await page.evaluate(() => [navigator.userAgent, Intl.DateTimeFormat().resolvedOptions().timeZone]);
  console.log('SEEN ' + JSON.stringify({ agent: seen[0], zone: seen[1], channel, launchOptions }));
});`;

async function report(config) {
  const cwd = await workspace({
    'ferridriver.config.ts': `export default ${JSON.stringify({ testMatch: ['*.spec.ts'], ...config })};`,
    'report.spec.ts': REPORT,
  });
  const result = await run(['test', '--no-inherit'], { cwd });
  return { ...result, seen: [...result.text.matchAll(/SEEN (\{.*\})/g)].map(line => JSON.parse(line[1])) };
}

test('launchOptions in use start the browser, and a project replaces them', async () => {
  const env = { TZ: 'Asia/Tokyo' };
  const result = await report({
    use: { launchOptions: { args: ['--user-agent=acme-one'], env } },
    projects: [{ name: 'one' }, { name: 'two', use: { launchOptions: { args: ['--user-agent=acme-two'] } } }],
  });
  passed(result);
  const [one, two] = result.seen.sort((a, b) => a.agent.localeCompare(b.agent));
  assert.deepEqual([one.agent, one.zone], ['acme-one', 'Asia/Tokyo']);
  assert.deepEqual(one.launchOptions, { args: ['--user-agent=acme-one'], env });
  assert.equal(two.agent, 'acme-two');
  assert.notEqual(two.zone, 'Asia/Tokyo');
});

test('a channel is launched, or the run says which it could not', async () => {
  const known = await report({ use: { launchOptions: { channel: 'acme' }, channel: 'chromium' } });
  passed(known);
  assert.equal(known.seen[0].channel, 'chromium');

  const unknown = await report({ use: { channel: 'acme' } });
  assert.notEqual(unknown.code, 0, unknown.text);
  assert.match(unknown.text, /Unsupported chromium channel "acme"/);

  const missing = await report({ use: { launchOptions: { executablePath: '/nowhere/acme-browser' } } });
  assert.notEqual(missing.code, 0, missing.text);
  assert.match(missing.text, /Failed to launch \/nowhere\/acme-browser/);
});

test('a launch option that is not one is an error', async () => {
  const result = await report({ use: { launchOptions: { slowmo: 5 } } });
  assert.notEqual(result.code, 0, result.text);
  assert.match(result.text, /unknown field `slowmo`/);
});

test('connectOptions run the suite on a browser that is already there', async () => {
  test.setTimeout(120000);
  await commands.start('ui', { command: `exec ${quote(binary)} browser serve --token acme-grid` });
  try {
    const wsEndpoint = (await commands.waitForOutput('ui', '\n', 60000)).trim();
    passed(await report({ use: { connectOptions: { wsEndpoint } } }));
    const refused = await report({ use: { connectOptions: { wsEndpoint: wsEndpoint.replace('acme-grid', 'wrong') } } });
    assert.notEqual(refused.code, 0, refused.text);
  } finally {
    await commands.stop('ui');
  }
});

test('a spec that asks for another browser gets a worker of its own', async () => {
  test.setTimeout(120000);
  const spec = use => `import { test } from '@playwright/test';
${use ? `test.use(${JSON.stringify(use)});` : ''}
for (const n of [1, 2]) test('t' + n, async ({ page, browserName }, info) => {
  const [agent, zone] = await page.evaluate(() => [navigator.userAgent, Intl.DateTimeFormat().resolvedOptions().timeZone]);
  console.log('SEEN ' + JSON.stringify({ file: info.file.split('/').pop(), agent, zone, browserName, worker: info.workerIndex, slot: info.parallelIndex }));
});`;
  const cwd = await workspace({
    'ferridriver.config.ts': `export default { testMatch: ['*.spec.ts'], workers: 1, use: { launchOptions: { args: ['--user-agent=acme-shared'] } } };`,
    'a.spec.ts': spec(),
    'b.spec.ts': spec({ launchOptions: { args: ['--user-agent=acme-own'], env: { TZ: 'Asia/Tokyo' } }, trace: 'on' }),
    'c.spec.ts': spec(),
    'd.spec.ts': spec({ browserName: 'firefox' }),
  });
  const result = await run(['test', '--no-inherit'], { cwd });
  passed(result);
  assert.match(result.text, /8 passed/);
  const seen = [...result.text.matchAll(/SEEN (\{.*\})/g)].map(line => JSON.parse(line[1]));
  const of = file => seen.filter(one => one.file === file);
  for (const one of [...of('a.spec.ts'), ...of('c.spec.ts')]) assert.equal(one.agent, 'acme-shared');
  for (const one of of('b.spec.ts')) assert.deepEqual([one.agent, one.zone], ['acme-own', 'Asia/Tokyo']);
  for (const one of of('d.spec.ts')) assert.match(one.agent, /Firefox/);
  assert.equal(new Set(seen.map(one => one.worker)).size, 3, 'one worker for each kind of browser');
  assert.deepEqual([...new Set(seen.map(one => one.slot))], [0]);
  const traces = (await readdir(join(cwd, 'test-results'), { recursive: true })).filter(name => name.endsWith('trace.zip'));
  assert.equal(traces.length, 2);
  assert.ok(traces.every(name => name.startsWith('b-')), traces.join());
});

test('a spec option that is not a browser fails the run', async () => {
  const cwd = await workspace({
    'bad.spec.ts': `import { test } from '@playwright/test'; test.use({ browserName: 'acme' }); test('x', () => {});`,
  });
  const result = await run(['test', '--no-inherit', 'bad.spec.ts'], { cwd });
  assert.notEqual(result.code, 0, result.text);
  assert.match(result.text, /acme/);
});
