// `ferridriver annotate` opens a window on the screen, so this runs where there is one.
import assert from 'node:assert/strict';
import { platform } from 'node:os';
import { chromium, test } from '@ferridriver/test';
import { McpClient, ok, payload } from './mcp-client.mjs';
import { binary, quote, workspace } from './support.mjs';

const hasScreen = platform() === 'darwin' || Boolean(process.env.DISPLAY || process.env.WAYLAND_DISPLAY);

test('`annotate wait` finds a window opened by `ferridriver annotate`', async () => {
  test.skip(!hasScreen, 'needs a screen');
  const cwd = await workspace({ 'index.html': '<h1>Shop</h1>' });
  const { stdout, stderr } = await commands.exec('probe', {
    command: `cd ${quote(cwd)}
      ${quote(binary)} annotate --no-inherit "file://$PWD/index.html" > window.log 2>&1 & window=$!
      for i in $(seq 100); do grep -q "Toggle annotation" window.log && break; sleep 0.1; done
      ${quote(binary)} annotate wait --session window --timeout 1; kill -INT $window; wait $window; cat window.log`,
  });
  assert.match(stdout + stderr, /Timed out waiting for annotation batch/, stdout + stderr);
});

test('an agent attached to an annotated window neither sees nor hits the HUD', async () => {
  const server = await chromium().launchServer({ headless: true });
  const window = await chromium().connectOverCDP(server.wsEndpoint());
  const client = await McpClient.launch('cdp-raw');
  try {
    const page = await window.contexts()[0].newPage();
    await page.setContent('<title>before</title><button style="width:200px;height:60px">Pay</button>');
    await page.evaluate(() => document.querySelector('button').addEventListener('click', () => (document.title = 'clicked')));
    ok(await client.call('connect', { url: server.wsEndpoint() }));
    const seen = async () => {
      const source = `const found = [];
        for (const open of context.pages()) if ((await open.title()) === 'before') found.push(open);
        return (await found[0].screenshot()).toString('base64');`;
      return payload(ok(await client.call('run_script', { source }))).value;
    };
    const before = await seen();
    await page.enableAnnotations({ resolveSources: false });
    await page.waitForTimeout(300);
    assert.equal(await seen(), before);
    const listed = JSON.stringify(ok(await client.call('page', { action: 'list' })));
    const index = Number(/Page (\d+)[^\\]*before/.exec(listed)[1]);
    ok(await client.call('page', { action: 'select', page_index: index }));
    ok(await client.call('run_script', { source: 'await page.mouse.click(100, 30);' }));
    await page.waitForTimeout(200);
    assert.equal(await page.title(), 'clicked');
  } finally {
    await client.close();
    await window.close();
    await server.close();
  }
});
