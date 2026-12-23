import assert from 'node:assert/strict';
import { test } from '@ferridriver/test';
import { McpClient, dataUrl, isError, ok, payload } from './mcp-client.mjs';
import { workspace } from './support.mjs';

const text = response => response.result.content.map(block => block.text ?? '').join('\n');
const pageOf = title => dataUrl(`<title>${title}</title><h1>${title}</h1>`);
const size = async (client, session) =>
  payload(ok(await client.call('run_script', { session, source: 'return page.evaluate(() => [innerWidth, innerHeight, devicePixelRatio]);' }))).value;
const configured = async toml => `${await workspace({ 'ferridriver.toml': toml })}/ferridriver.toml`;

test('a call on a session that is not open names the ones that are, and opens nothing', async () => {
  const client = await McpClient.launch();
  try {
    ok(await client.call('navigate', { url: pageOf('shop'), session: 'shop' }));
    for (const [tool, args] of [
      ['snapshot', { session: 'shpo' }],
      ['snapshot', {}],
      ['screenshot', {}],
      ['evaluate', { expression: '1' }],
      ['run_script', { source: 'return page.title();' }],
      ['page', { action: 'reload' }],
    ]) {
      const refused = await client.call(tool, args);
      assert.equal(isError(refused), true, tool);
      assert.match(JSON.stringify(refused), /session: \\+"shop\\+" at data:/, tool);
    }
    const listed = text(ok(await client.call('page', { action: 'list' })));
    assert.equal(listed.match(/Page \d+/g).length, 1, listed);
  } finally { await client.close(); }
});

test('a script that names a new session opens it, and one that needs no browser runs anywhere', async () => {
  const client = await McpClient.launch();
  try {
    ok(await client.call('navigate', { url: pageOf('shop'), session: 'shop' }));
    const source = `await page.goto(args[0]); return page.title();`;
    const opened = ok(await client.call('run_script', { source, args: [pageOf('mail')], session: 'mail' }));
    assert.equal(payload(opened).value, 'mail');
    assert.equal(await client.script('return 1 + 1;'), 2);
  } finally { await client.close(); }
});

test('replies name the other open sessions, and nothing when there are none', async () => {
  const client = await McpClient.launch();
  try {
    const alone = text(ok(await client.call('navigate', { url: pageOf('shop'), session: 'shop' })));
    assert.doesNotMatch(alone, /Also open/);
    const both = text(ok(await client.call('navigate', { url: pageOf('mail'), session: 'mail' })));
    assert.match(both, /Session: "mail"\. Also open: "shop"\./);
    ok(await client.call('page', { action: 'close_context', session: 'shop' }));
    assert.doesNotMatch(text(ok(await client.call('snapshot', { session: 'mail' }))), /Also open/);
  } finally { await client.close(); }
});

test('a headless browser nobody uses is closed, and the next call says where it was', async () => {
  const client = await McpClient.launch('cdp-pipe', await configured('[mcp]\nbrowserIdleTimeoutSecs = 1\n'));
  try {
    ok(await client.call('navigate', { url: pageOf('shop'), session: 'shop' }));
    await new Promise(resolve => setTimeout(resolve, 2500));
    assert.match(text(ok(await client.call('page', { action: 'instances' }))), /No live browser instances/);
    const closed = await client.call('snapshot', { session: 'shop' });
    assert.equal(isError(closed), true);
    assert.match(JSON.stringify(closed), /was closed after 1 seconds without use; it was at data:/);
    ok(await client.call('navigate', { url: pageOf('shop'), session: 'shop' }));
    ok(await client.call('snapshot', { session: 'shop' }));
  } finally { await client.close(); }
});

test('a browser in use is not closed however long a call takes', async () => {
  const client = await McpClient.launch('cdp-pipe', await configured('[mcp]\nbrowserIdleTimeoutSecs = 1\n'));
  try {
    ok(await client.call('navigate', { url: pageOf('shop') }));
    assert.equal(await client.script('await page.waitForTimeout(2500); return page.title();'), 'shop');
  } finally { await client.close(); }
});

for (const backend of ['cdp-pipe', 'juggler', 'bidi', 'webkit']) {
  test(`${backend}: connect opens a session at a size, and page resizes it`, async () => {
    const client = await McpClient.launch(backend);
    try {
      ok(await client.call('connect', { viewport: '900x700', open_url: pageOf('sized'), session: 'sized' }));
      assert.deepEqual((await size(client, 'sized')).slice(0, 2), [900, 700]);
      ok(await client.call('page', { action: 'resize', viewport: 'laptop', session: 'sized' }));
      assert.deepEqual((await size(client, 'sized')).slice(0, 2), [1440, 900]);
      ok(await client.call('page', { action: 'new', session: 'sized' }));
      assert.deepEqual((await size(client, 'sized')).slice(0, 2), [1440, 900]);
      ok(await client.call('navigate', { url: pageOf('other'), session: 'other' }));
      assert.deepEqual((await size(client, 'other')).slice(0, 2), [1280, 720]);
      const wrong = await client.call('page', { action: 'resize', viewport: 'huge', session: 'sized' });
      assert.match(JSON.stringify(wrong), /expected WIDTHxHEIGHT/);
    } finally { await client.close(); }
  });
}

test('one connection drives several browsers and windows, each at its own size', async () => {
  const client = await McpClient.launch();
  try {
    ok(await client.call('connect', { session: 'shop', viewport: '1440x900', open_url: pageOf('shop') }));
    ok(await client.call('connect', { session: 'phone', device: 'iPhone 15', open_url: pageOf('phone') }));
    ok(await client.call('connect', { session: 'fox:main', browser: 'firefox', viewport: 'tablet', open_url: pageOf('fox') }));
    ok(await client.call('connect', { session: 'kit:main', browser: 'webkit', viewport: '700x500', open_url: pageOf('kit') }));
    const sizes = {};
    for (const session of ['shop', 'fox:main', 'kit:main']) sizes[session] = (await size(client, session)).slice(0, 2);
    assert.deepEqual(sizes, { shop: [1440, 900], 'fox:main': [820, 1180], 'kit:main': [700, 500] });
    assert.equal((await size(client, 'phone'))[2], 3);

    ok(await client.call('page', { action: 'new', session: 'shop', new_window: true, viewport: '900x700' }));
    assert.deepEqual((await size(client, 'shop')).slice(0, 2), [900, 700]);
    ok(await client.call('page', { action: 'select', session: 'shop', page_index: 0 }));
    assert.deepEqual((await size(client, 'shop')).slice(0, 2), [1440, 900]);

    const windows = payload(ok(await client.call('run_script', { session: 'shop', source: `
      const ids = [];
      for (const open of context.pages()) {
        const session = await context.newCDPSession(open);
        ids.push((await session.send('Browser.getWindowForTarget')).windowId);
      }
      return new Set(ids).size;` }))).value;
    assert.equal(windows, 2);
    const instances = text(ok(await client.call('page', { action: 'instances' })));
    for (const engine of ['chromium', 'firefox', 'webkit']) assert.match(instances, new RegExp(`browser=${engine}`));
  } finally { await client.close(); }
});

test('connect opens a session on a device', async () => {
  const client = await McpClient.launch();
  try {
    ok(await client.call('connect', { device: 'iPhone 15', session: 'phone' }));
    ok(await client.call('navigate', { url: dataUrl('<meta name="viewport" content="width=device-width">'), session: 'phone' }));
    assert.deepEqual(await size(client, 'phone'), [393, 659, 3]);
    const wrong = await client.call('connect', { device: 'Nokia 3310', session: 'phone' });
    assert.match(JSON.stringify(wrong), /unknown device 'Nokia 3310'/);
  } finally { await client.close(); }
});

test('the config takes a size by name', async () => {
  const client = await McpClient.launch('cdp-pipe', await configured('[mcp.browser]\nviewport = "tablet"\n'));
  try {
    ok(await client.call('navigate', { url: pageOf('tablet') }));
    assert.deepEqual((await size(client)).slice(0, 2), [820, 1180]);
  } finally { await client.close(); }
});
