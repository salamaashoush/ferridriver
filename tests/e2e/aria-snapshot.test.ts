// `locator.ariaSnapshot()` — Playwright's accessibility YAML, rendered
// by the vendored injected renderer (tree -> JSON -> YAML since 1.63)
// and stitched across iframes by the Rust host.
//
// The stitch is the ferridriver-specific half: Playwright builds its
// injected options per frame and mints `f<seq>e<n>` refs inside the
// renderer, while ferridriver injects one script per page and prefixes
// a child frame's refs when it splices that frame's render under the
// parent's `- iframe [ref=...]` line. Both halves are asserted here.

import { test, describe, expect } from '@ferridriver/test';
import { setBody } from './helpers/html';

describe('locator.ariaSnapshot', () => {
  test('replacing a snapshotted document preserves nested iframe snapshots', async ({ page }) => {
    for (let iteration = 0; iteration < 10; iteration++) {
      await page.setContent('<button>Previous</button>');
      const previous = await page.snapshotForAI();
      expect(typeof previous.full).toBe('string');
      expect(previous.full.length).toBeGreaterThan(0);
      expect(typeof previous.refMap).toBe('object');
      await page.setContent('<main><h1>Heading</h1><p>FindThisText</p><button>PressMe</button></main>');
      const heading = await page.locator('h1').ariaSnapshot();
      expect(heading).toContain('Heading');
      expect(heading).not.toContain('FindThisText');
      expect(heading).not.toContain('PressMe');
      const paragraph = await page.locator('p').ariaSnapshot();
      expect(paragraph).toContain('FindThisText');
      expect(paragraph).not.toContain('Heading');
      const button = await page.locator('button').ariaSnapshot({ mode: 'ai' });
      expect(button).toContain('PressMe');
      expect(button).toMatch(/\[ref=/);
      await page.setContent(`<main><h1>Top</h1>
        <iframe srcdoc="<button>InnerBtn</button><iframe src='data:text/html,<b>DeepText</b>'></iframe>"></iframe>
        </main>`);
      const snapshot = await page.locator('main').ariaSnapshot({ mode: 'ai' });
      expect(snapshot).toMatch(/\[ref=/);
      expect(snapshot).toContain('Top');
      expect(snapshot).toContain('InnerBtn');
      expect(snapshot).toContain('DeepText');
      const plain = await page.locator('main').ariaSnapshot();
      expect(plain).not.toContain('InnerBtn');
      expect(plain).not.toContain('DeepText');
      expect(plain).not.toMatch(/\[ref=/);
    }
  });

  test('renders roles, names and text', async ({ page }) => {
    await setBody(
      page,
      `<main>
         <h1>Title</h1>
         <button>Go</button>
         <a href="https://example.com/">Link</a>
       </main>`,
    );
    const snapshot = await page.locator('main').ariaSnapshot();
    expect(snapshot).toContain('- heading "Title" [level=1]');
    expect(snapshot).toContain('- button "Go"');
    expect(snapshot).toContain('- link "Link"');
    // A link renders its href as a `/url` property line.
    expect(snapshot).toContain('- /url: https://example.com/');
  });

  test('refs are minted in ai mode only', async ({ page }) => {
    await setBody(page, '<button>Press</button>');
    const ai = await page.locator('body').ariaSnapshot({ mode: 'ai' });
    const dflt = await page.locator('body').ariaSnapshot();
    expect(ai).toMatch(/- button "Press" \[ref=e\d+\]/);
    expect(dflt).toContain('- button "Press"');
    expect(dflt).not.toContain('[ref=');
  });

  test('depth stops the render', async ({ page }) => {
    await setBody(
      page,
      `<main><section><article><button>Deep</button></article></section></main>`,
    );
    const shallow = await page.locator('main').ariaSnapshot({ depth: 1 });
    const full = await page.locator('main').ariaSnapshot();
    expect(full).toContain('Deep');
    expect(shallow).not.toContain('Deep');
  });

  test('an iframe subtree is spliced under its own line, with its own ref namespace', async ({ page }) => {
    await setBody(
      page,
      `<button>outer</button>
       <iframe id="f" srcdoc="<button>inner</button>"></iframe>`,
    );
    const snapshot = await page.locator('body').ariaSnapshot({ mode: 'ai' });
    const lines = snapshot.split('\n');

    const iframeIndex = lines.findIndex(l => /- iframe .*\[ref=/.test(l));
    expect(iframeIndex).toBeGreaterThanOrEqual(0);
    const innerIndex = lines.findIndex(l => l.includes('"inner"'));
    // The child's button is BELOW the iframe line and indented deeper —
    // i.e. spliced into the parent render, not appended after it.
    expect(innerIndex).toBeGreaterThan(iframeIndex);
    const indentOf = (l: string) => l.length - l.trimStart().length;
    expect(indentOf(lines[innerIndex])).toBeGreaterThan(indentOf(lines[iframeIndex]));

    // Every ref in the child frame carries the frame prefix, and no ref
    // is repeated across the two frames.
    const refs = [...snapshot.matchAll(/\[ref=([^\]]+)\]/g)].map(m => m[1]);
    expect(refs.length).toBeGreaterThan(2);
    expect(new Set(refs).size).toBe(refs.length);
    const innerRef = /\[ref=([^\]]+)\]/.exec(lines[innerIndex])?.[1];
    expect(innerRef).toMatch(/^f\d+e\d+$/);
    const outerRef = /\[ref=([^\]]+)\]/.exec(lines[iframeIndex])?.[1];
    expect(outerRef).toMatch(/^e\d+$/);
  });

  test('the element scopes the snapshot', async ({ page }) => {
    await setBody(page, '<div id="a"><button>in</button></div><button>out</button>');
    const scoped = await page.locator('#a').ariaSnapshot();
    expect(scoped).toContain('"in"');
    expect(scoped).not.toContain('"out"');
  });

  test('required controls say so', async ({ page }) => {
    await setBody(page, '<input required aria-label="Name"><input aria-required="true" aria-label="Mail"><input aria-label="Note">');
    const snapshot = await page.locator('body').ariaSnapshot();
    expect(snapshot).toContain('- textbox "Name" [required]');
    expect(snapshot).toContain('- textbox "Mail" [required]');
    expect(snapshot).toMatch(/- textbox "Note"$/m);
    await expect(page.locator('body')).toMatchAriaSnapshot('- textbox "Name" [required]');
    await expect(page.locator('body')).not.toMatchAriaSnapshot('- textbox "Note" [required]');
  });

  test('an ai snapshot shortens links and says what a frame resolves them against', async ({ page }) => {
    await page.context().route('https://shop.example.com/**', route => route.fulfill({
      contentType: 'text/html',
      body: route.request().url().endsWith('/frame/index.html')
        ? '<a href="deep/item.html">Item</a>'
        : '<a href="https://shop.example.com/cart?x=1">Cart</a><a href="https://other.example.com/">Other</a><iframe src="/frame/index.html"></iframe>',
    }));
    await page.goto('https://shop.example.com/');
    await expect(page.frameLocator('iframe').getByText('Item')).toBeVisible();
    const ai = await page.locator('body').ariaSnapshot({ mode: 'ai' });
    expect(ai).toContain('/url: cart?x=1');
    expect(ai).toContain('/url: https://other.example.com/');
    expect(ai).toContain('/baseURI: https://shop.example.com/frame/index.html');
    expect(ai).toContain('/url: /frame/deep/item.html');
    expect(await page.locator('body').ariaSnapshot()).toContain('/url: https://shop.example.com/cart?x=1');
  });

  test('boxes in a frame are measured from the page', async ({ page }) => {
    await setBody(
      page,
      `<style>body{margin:0}</style><iframe style="position:absolute;left:100px;top:50px;border:5px solid;padding:0" srcdoc="<style>body{margin:0}</style><button style='position:absolute;left:10px;top:20px;width:80px;height:30px'>inner</button>"></iframe>`,
    );
    await expect(page.frameLocator('iframe').getByRole('button')).toBeVisible();
    const box = /button "inner".*\[box=([^\]]+)\]/;
    const whole = await page.locator('body').ariaSnapshot({ mode: 'ai', boxes: true });
    expect(box.exec(whole)?.[1]).toBe('115,75,80,30');
    const scoped = await page.frameLocator('iframe').locator('body').ariaSnapshot({ mode: 'ai', boxes: true });
    expect(box.exec(scoped)?.[1]).toBe('115,75,80,30');
  });
});
