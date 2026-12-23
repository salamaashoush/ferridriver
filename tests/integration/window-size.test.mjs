// A viewport larger than the page area of its window is cut off on the screen, which nothing in
// the page can tell. These open real windows, so they run where there is a screen.
import assert from 'node:assert/strict';
import { platform } from 'node:os';
import { chromium, firefox, test } from '@ferridriver/test';
import { McpClient, dataUrl, ok } from './mcp-client.mjs';

const hasScreen = platform() === 'darwin' || Boolean(process.env.DISPLAY || process.env.WAYLAND_DISPLAY);

test('a Chromium window has room for the viewport of the page in it', async () => {
  test.skip(!hasScreen, 'needs a screen');
  const browser = await chromium().launch({ headless: false });
  try {
    const plain = await (await browser.newContext({ viewport: null })).newPage();
    const toolbars = await plain.evaluate(() => outerHeight - innerHeight);
    assert.ok(toolbars > 0);
    const context = await browser.newContext({ viewport: { width: 900, height: 600 } });
    const page = await context.newPage();
    const session = await context.newCDPSession(page);
    const pageArea = async () => {
      const { bounds } = await session.send('Browser.getWindowForTarget');
      return [bounds.width, bounds.height - toolbars];
    };
    assert.deepEqual(await pageArea(), [900, 600]);
    await page.setViewportSize({ width: 760, height: 480 });
    assert.deepEqual(await pageArea(), [760, 480]);
    await context.newPage();
    assert.deepEqual(await pageArea(), [900, 600]);
    await page.bringToFront();
    assert.deepEqual(await pageArea(), [760, 480]);
  } finally { await browser.close(); }
});

test('a Firefox window has room for the viewport of the page in it', async () => {
  test.skip(!hasScreen, 'needs a screen');
  const browser = await firefox().launch({ headless: false });
  const outer = {};
  try {
    const page = await (await browser.newContext({ viewport: { width: 900, height: 600 } })).newPage();
    const measure = async (width, height) => {
      const seen = await page.evaluate(() => [innerWidth, innerHeight, outerWidth, outerHeight]);
      assert.deepEqual(seen.slice(0, 3), [width, height, width]);
      const known = outer[`${width}x${height}`] ??= seen[3];
      assert.ok(Math.abs(seen[3] - known) <= 1, `${seen}, and ${known} high the last time`);
    };
    await measure(900, 600);
    for (const [width, height] of [[760, 480], [1000, 700], [760, 480]]) {
      await page.setViewportSize({ width, height });
      await measure(width, height);
    }
  } finally { await browser.close(); }
  // A page with a viewport says the size it was told. One that fills its window, as the ones MCP
  // opens do, says how much room there is.
  const client = await McpClient.launch();
  try {
    ok(await client.call('connect', { browser: 'firefox', headless: false, open_url: dataUrl('<title>room</title>') }));
    for (const [width, height] of [[900, 600], [760, 480], [1000, 700], [760, 480]]) {
      ok(await client.call('page', { action: 'resize', viewport: `${width}x${height}` }));
      const seen = await client.script('return page.evaluate(() => [innerWidth, innerHeight, outerHeight]);');
      assert.deepEqual(seen.slice(0, 2), [width, height], `in a window ${seen[2]} high`);
    }
  } finally { await client.close(); }
});
