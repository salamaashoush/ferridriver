import assert from 'node:assert/strict';
import { test } from '@ferridriver/test';
import { McpClient, dataUrl, isError, ok, payload } from './mcp-client.mjs';
import { workspace } from './support.mjs';

const text = response => response.result.content.map(block => block.text ?? '').join('\n');
const pageOf = title => dataUrl(`<title>${title}</title><button>${title}</button>`);
const staging = async () =>
  `${await workspace({ 'ferridriver.toml': '[browser.instances.default]\nheadless = true\n[browser.instances.staging]\nheadless = true\n' })}/ferridriver.toml`;
const scriptIn = async (client, session, source) => {
  const value = payload(ok(await client.call('run_script', { session, source })));
  assert.equal(value.status, 'ok', JSON.stringify(value));
  return value.value;
};

async function withSilentServer(body) {
  const listen = "const s=require('net').createServer(()=>{}).listen(0,'127.0.0.1',()=>console.log('port '+s.address().port+';'))";
  await commands.start('stdio', { command: `exec node -e "${listen}"` });
  try {
    const [, port] = (await commands.waitForOutput('stdio', ';')).match(/port (\d+);/);
    return await body(port);
  } finally { await commands.stop('stdio'); }
}

test('a session is the same one under each of its names', async () => {
  const client = await McpClient.launch('cdp-pipe', await staging());
  try {
    ok(await client.call('navigate', { url: pageOf('shop'), session: 'staging' }));
    await scriptIn(client, 'staging', "globalThis.kept = 'yes'; vars.set('who', 'staging'); return page.title();");
    const listed = text(ok(await client.call('page', { action: 'list' })));
    assert.match(listed, /\*\*staging:default\*\*/);
    assert.deepEqual(await scriptIn(client, 'staging:default', "return [globalThis.kept, vars.get('who')];"), ['yes', 'staging']);
    assert.doesNotMatch(text(ok(await client.call('snapshot', { session: 'staging' }))), /Also open/);
  } finally { await client.close(); }
});

test('calls on one session take turns whichever name they use', async () => {
  const client = await McpClient.launch('cdp-pipe', await staging());
  try {
    ok(await client.call('navigate', { url: pageOf('shop'), session: 'staging' }));
    const slow = "await page.evaluate(() => { window.busy = true; }); await new Promise(done => setTimeout(done, 1500)); await page.evaluate(() => { window.busy = false; }); return null;";
    const running = client.call('run_script', { session: 'staging', source: slow });
    await new Promise(done => setTimeout(done, 400));
    const seen = text(ok(await client.call('evaluate', { session: 'staging:default', expression: 'String(window.busy)' })));
    ok(await running);
    assert.match(seen, /false/);
  } finally { await client.close(); }
});

test('closing one browser leaves the calls on another in turn', async () => {
  const client = await McpClient.launch('cdp-pipe', await staging());
  try {
    ok(await client.call('navigate', { url: pageOf('shop') }));
    ok(await client.call('navigate', { url: pageOf('other'), session: 'staging' }));
    const slow = "await page.evaluate(() => { window.busy = true; }); await new Promise(done => setTimeout(done, 2500)); await page.evaluate(() => { window.busy = false; }); return null;";
    const running = client.call('run_script', { source: slow });
    await new Promise(done => setTimeout(done, 400));
    ok(await client.call('page', { action: 'close_instance', session: 'staging' }));
    const seen = text(ok(await client.call('evaluate', { expression: 'String(window.busy)' })));
    ok(await running);
    assert.match(seen, /false/);
  } finally { await client.close(); }
});

test('connecting to a browser that does not answer holds up nobody else', async () => {
  const client = await McpClient.launch('cdp-pipe', await staging());
  try {
    ok(await client.call('navigate', { url: pageOf('shop') }));
    ok(await client.call('navigate', { url: pageOf('kept'), session: 'staging' }));
    let connecting;
    await withSilentServer(async port => {
      connecting = client.call('connect', { url: `http://127.0.0.1:${port}`, session: 'staging' });
      await new Promise(done => setTimeout(done, 300));
      const started = performance.now();
      ok(await client.call('page', { action: 'new', url: pageOf('second') }));
      const elapsed = performance.now() - started;
      assert.ok(elapsed < 5000, `another session waited ${elapsed} ms`);
    });
    assert.equal(isError(await connecting), true);
    assert.equal(await scriptIn(client, 'staging', 'return page.title();'), 'kept');
  } finally { await client.close(); }
});

test('a script that needed no browser leaves its globals to the ones that do', async () => {
  const client = await McpClient.launch();
  try {
    await client.script('globalThis.total = 41; return null;');
    ok(await client.call('navigate', { url: pageOf('shop') }));
    assert.deepEqual(await client.script('return [++globalThis.total, await page.title()];'), [42, 'shop']);
  } finally { await client.close(); }
});

test('reading a resource of a session that is not open opens nothing', async () => {
  const client = await McpClient.launch();
  try {
    ok(await client.call('navigate', { url: pageOf('shop'), session: 'shop' }));
    const refused = await client.request('resources/read', { uri: 'browser://session/shpo/page-info' });
    assert.equal(isError(refused), true);
    assert.match(JSON.stringify(refused), /shop/);
    const listed = text(ok(await client.call('page', { action: 'list' })));
    assert.equal(listed.match(/Page \d+/g).length, 1, listed);
  } finally { await client.close(); }
});
