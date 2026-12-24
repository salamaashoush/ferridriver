import assert from 'node:assert/strict';
import { test } from '@ferridriver/test';
import { passed, run, workspace } from './support.mjs';

/** How many commands of each method a run of `clicks` clicks sends. */
async function commandsFor(clicks) {
  const cwd = await workspace({});
  const source = `
    const browser = await chromium().launch();
    const page = await browser.newPage();
    await page.setContent('<button id=go onclick="window.n = (window.n || 0) + 1">go</button>');
    for (let i = 0; i < ${clicks}; i++) await page.locator('#go').click();
    const clicked = await page.evaluate(() => window.n);
    await browser.close();
    return clicked;`;
  const result = await run(['run', '--no-inherit', '--json', '-e', source], {
    cwd,
    env: { FERRIDRIVER_RTT_STATS: '1' },
  });
  passed(result);
  assert.equal(JSON.parse(result.stdout).value, clicks, result.text);
  // The table is printed for the connection and again at exit.
  const [, table = ''] = result.stderr.split('CDP RTT stats');
  const counts = {};
  for (const [, method, count] of table.matchAll(/^\s+([A-Z]\w+\.\w+)\s+(\d+)\s/gm))
    counts[method] = (counts[method] ?? 0) + Number(count);
  assert.ok(counts['Input.dispatchMouseEvent'], result.text);
  return counts;
}

test('a click that goes nowhere sends five commands: look, move, press, release, check', async () => {
  const [few, many] = [await commandsFor(2), await commandsFor(12)];
  const each = Object.fromEntries(
    Object.entries(many)
      .map(([method, count]) => [method, (count - (few[method] ?? 0)) / 10])
      .filter(([, count]) => count !== 0),
  );
  assert.deepEqual(each, { 'Runtime.evaluate': 2, 'Input.dispatchMouseEvent': 3 });
});
