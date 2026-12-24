import { writeFileSync } from 'node:fs';
import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

// The loop from a pin to a checked fix, the same in every browser. What a person can do in the HUD
// beyond it is in annotate.test.ts, which needs Chromium to send input the HUD takes for theirs.

const DOCUMENT = `<!doctype html><title>annotate</title>
<style>
  body { margin: 0; height: 2000px; font: 16px sans-serif }
  #cta { position: absolute; left: 70px; top: 70px; width: 140px; height: 50px; background: #eee }
  iframe { position: absolute; left: 600px; top: 40px; width: 300px; height: 200px; border: 5px solid #ccc }
</style>
<button id="cta">Pay now</button>
<iframe srcdoc="<style>body{margin:0}</style><button id=inner style='width:200px;height:80px'>Inside</button>"></iframe>`;

const CTA = { x: 140, y: 95 };
const INNER = { x: 700, y: 85 };

/**
 * Input as a person's. The HUD lets a script's through to the page for a while, told so before
 * the first of a burst: this ends that while right away, then acts within the burst.
 */
class Hand {
  private burst = 0;

  constructor(private readonly page: Page) {}

  private async take(at?: { x: number; y: number }): Promise<void> {
    const since = Date.now() - this.burst;
    if (since < 120 && !at) return;
    if (since < 330) await this.page.waitForTimeout(330 - since);
    await this.page.mouse.move(at?.x ?? 1200, at?.y ?? 700);
    this.burst = Date.now();
    for (const frame of this.page.frames()) {
      await frame.evaluate(() => document.documentElement.setAttribute('data-fd-yield', `${Math.random()}:0`));
    }
    await this.page.waitForTimeout(10);
  }

  async click(at: { x: number; y: number }): Promise<void> {
    await this.take(at);
    await this.page.mouse.down();
    await this.page.mouse.up();
  }

  async type(text: string): Promise<void> {
    await this.take();
    await this.page.keyboard.type(text);
  }

  async press(key: string): Promise<void> {
    await this.take();
    await this.page.keyboard.press(key);
  }

  async drop(at: { x: number; y: number }, note: string): Promise<void> {
    await this.click(at);
    await this.type(note);
    await this.press('Enter');
  }

  async send() {
    const before = (await this.page.annotations()).length;
    await this.press('Control+Enter');
    await expect.poll(async () => (await this.page.annotations()).length, { timeout: 15_000 }).toBe(before + 1);
    return (await this.page.annotations())[before];
  }
}

async function open(page: Page): Promise<Hand> {
  await page.setViewportSize({ width: 1280, height: 720 });
  await page.setContent(DOCUMENT);
  await page.enableAnnotations({ resolveSources: true });
  return new Hand(page);
}

test.describe('annotation in every browser', () => {
  test('says what it can do', async ({ page }) => {
    expect(page.annotateSupport()).toBe('full');
  });

  test('a pin carries its note, element, rect and picture', async ({ page }) => {
    const hand = await open(page);
    await hand.drop(CTA, 'make it bolder');
    const batch = await hand.send();
    const [pin] = batch.pins;
    expect(pin.note).toBe('make it bolder');
    expect(pin.target.exactSelector).toBe('#cta');
    expect(pin.target.rect).toEqual({ x: 70, y: 70, width: 140, height: 50 });
    expect(pin.target.accessibleName).toBe('Pay now');
    expect(pin.trustedHumanInput).toBe(true);
    expect(pin.baseline).toBeTruthy();
  });

  test('a pin in an iframe says where the iframe is', async ({ page }) => {
    const hand = await open(page);
    await hand.drop(CTA, 'outside');
    await hand.drop(INNER, 'inside');
    const batch = await hand.send();
    const inner = batch.pins.find(pin => pin.note === 'inside')!;
    expect(inner.target.framePath).toEqual(['iframe']);
    expect(inner.target.rect).toEqual({ x: 605, y: 45, width: 200, height: 80 });
  });

  test('pictures show nothing of the HUD', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.setContent(DOCUMENT);
    await page.mouse.move(400, 600);
    const before = await page.screenshot();
    await page.enableAnnotations({ resolveSources: false });
    await page.waitForTimeout(300);
    expect(before.equals(await page.screenshot())).toBe(true);
  });

  test('a script drives the page as if the HUD were not there', async ({ page }) => {
    await page.setContent(DOCUMENT);
    await page.evaluate(() => document.querySelector('#cta')!.addEventListener('click', () => (document.title = 'clicked')));
    await page.enableAnnotations({ resolveSources: false });
    await page.locator('#cta').click();
    expect(await page.title()).toBe('clicked');
  });

  test('unsent pins and the HUD survive a navigation', async ({ page, baseURL }) => {
    await page.goto(`${baseURL}/empty.html`);
    await page.enableAnnotations({ resolveSources: false });
    const hand = new Hand(page);
    await hand.drop({ x: 200, y: 200 }, 'kept');
    await page.waitForTimeout(500);
    await page.goto(`${baseURL}/empty.html?again`);
    await page.waitForTimeout(500);
    expect((await hand.send()).pins.map(pin => pin.note)).toEqual(['kept']);
  });

  test('changes tried on the page are sent as values and undone', async ({ page }) => {
    const hand = await open(page);
    await hand.click(CTA);
    await hand.type('try this');
    await hand.press('Tab');
    await hand.press('Enter');
    await hand.press('Tab');
    for (let i = 0; i < 'Pay now'.length; i++) await hand.press('Backspace');
    await hand.type('Buy it');
    await hand.press('Enter');
    expect(await page.locator('#cta').textContent()).toBe('Buy it');
    const [pin] = (await hand.send()).pins;
    expect(pin.edits).toEqual([{ property: 'text', before: 'Pay now', after: 'Buy it' }]);
    await expect.poll(() => page.locator('#cta').textContent()).toBe('Pay now');
  });

  test('a check tells a fix from a regression', async ({ page }) => {
    const hand = await open(page);
    await hand.drop(CTA, 'bolder');
    const batch = await hand.send();
    expect((await page.verifyAnnotations(batch)).pins[0].status).toBe('unchanged');
    await page.evaluate(() => (document.querySelector<HTMLElement>('#cta')!.style.fontWeight = '800'));
    const report = await page.verifyAnnotations(batch);
    expect(report.passed).toBe(true);
    expect(report.pins[0].status).toBe('verified');
  });

  test('a frozen page holds its timers', async ({ page }) => {
    await page.setContent('<p id="n">0</p>');
    await page.enableAnnotations({ resolveSources: false });
    await page.evaluate(() => {
      let n = 0;
      setInterval(() => (document.querySelector('#n')!.textContent = String(++n)), 20);
    });
    const hand = new Hand(page);
    await expect.poll(async () => Number(await page.locator('#n').textContent())).toBeGreaterThan(3);
    await page.mouse.move(500, 500);
    await hand.press('f');
    await page.waitForTimeout(300);
    const held = await page.locator('#n').textContent();
    await page.waitForTimeout(300);
    expect(await page.locator('#n').textContent()).toBe(held);
    await hand.press('f');
    await expect.poll(async () => page.locator('#n').textContent()).not.toBe(held);
  });

  test('a component that knows its file is named with it', async ({ page }) => {
    const hand = await open(page);
    await page.evaluate(() => {
      const source = { fileName: '/work/src/PayButton.tsx', lineNumber: 12, columnNumber: 5 };
      function PayButton() {}
      const owner = { type: PayButton, return: null };
      (document.querySelector('#cta') as any).__reactFiber$x = { type: 'button', _debugSource: source, _debugOwner: owner, return: owner };
    });
    await hand.drop(CTA, 'whose is this');
    const [pin] = (await hand.send()).pins;
    expect(pin.source?.framework).toBe('react');
    expect(pin.source?.component?.component).toBe('PayButton');
    expect(pin.source?.component?.line).toBe(12);
  });

  test('a recorded flow says what was done, and a check whether it still goes wrong', async ({ page }, testInfo) => {
    const shop = testInfo.outputPath('shop.html');
    const write = (price: string) =>
      writeFileSync(shop, `<!doctype html><title>shop</title><style>body{margin:0}button,input{position:absolute;left:40px}</style>
        <input id="name" aria-label="Name" style="top:20px;width:200px;height:30px">
        <button id="add" style="top:70px;width:120px;height:40px">Add to cart</button>
        <button id="pay" style="top:130px;width:120px;height:40px">Pay now</button>
        <p id="total" style="margin-top:200px">Total: 0</p>
        <script>
          add.onclick = () => { total.textContent = 'Total: ' + ${price}; };
          pay.onclick = () => { total.textContent = 'Paid by ' + document.querySelector('#name').value; };
        </script>`);
    write('NaN');
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.goto(`file://${shop}`);
    await page.enableAnnotations({ resolveSources: false });
    const hand = new Hand(page);

    await hand.press('Alt+Shift+S');
    await page.waitForTimeout(400);
    await hand.click({ x: 140, y: 35 });
    await hand.type('Ada');
    await hand.click({ x: 100, y: 90 });
    await page.waitForTimeout(1200);
    await hand.click({ x: 100, y: 150 });
    await page.waitForTimeout(1200);
    await hand.press('Alt+Shift+S');
    await page.waitForTimeout(1500);
    await hand.type('The total is wrong');
    // It is done again in the background meanwhile.
    await page.waitForTimeout(8000);
    const batch = await hand.send();

    const [pin] = batch.pins;
    expect(pin.kind).toBe('flow');
    expect(pin.note).toBe('The total is wrong');
    const flow = pin.flow!;
    expect(flow.url).toBe(`file://${shop}`);
    expect(flow.proof?.happensAgain).toBe(true);
    expect(flow.proof?.enough).toEqual([1, 3]);
    expect(flow.steps.map(step => step.action.type)).toEqual(['fill', 'click', 'click']);
    expect(flow.steps[0].action.value).toBe('Ada');
    expect(flow.steps[1].after?.changes?.join()).toContain('Total: NaN');

    const before = await page.verifyAnnotations(batch);
    expect(before.pins[0].status).toBe('unchanged');
    expect(before.passed).toBe(false);

    write('12');
    const fixed = await page.verifyAnnotations(batch);
    expect(fixed.pins[0].replay?.firstDifference?.step).toBe(2);
    expect(fixed.pins[0].replay?.firstDifference?.now).toContain('Total: 12');
    expect(fixed.pins[0].status).toBe('verified');
    expect(fixed.passed).toBe(true);
    expect(await page.locator('#total').textContent()).toBe('Paid by Ada');
  });

  test('a password typed in a flow is nowhere in what is sent', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.setContent(`<style>body{margin:0}input,button{position:absolute;left:40px;width:200px;height:40px}</style>
      <input type="password" aria-label="Password" style="top:20px"><button style="top:80px">Sign in</button>`);
    await page.enableAnnotations({ resolveSources: false });
    const hand = new Hand(page);
    await hand.press('Alt+Shift+S');
    await page.waitForTimeout(400);
    await hand.click({ x: 140, y: 40 });
    await hand.type('hunt');
    // Long enough for the page to be looked at half way.
    await page.waitForTimeout(1200);
    await hand.type('er2secret');
    await page.waitForTimeout(1200);
    await hand.click({ x: 140, y: 100 });
    await page.waitForTimeout(1200);
    await hand.press('Alt+Shift+S');
    await page.waitForTimeout(1500);
    const batch = await hand.send();
    const [pin] = batch.pins;
    expect(pin.flow!.steps.map(step => step.action.type)).toEqual(['fill', 'click']);
    expect(pin.flow!.steps[0].action.secret).toBe('PASSWORD');
    expect(pin.flow!.secrets).toEqual(['PASSWORD']);
    expect(JSON.stringify(batch)).not.toContain('hunt');
    expect(JSON.stringify(batch)).not.toContain('er2secret');
  });
});

test.describe('the phone check', () => {
  test.use({ viewport: { width: 1000, height: 700 }, deviceScaleFactor: 2 });

  test('sees the page at 390px and gives it back its size and scale', async ({ page }) => {
    await page.setContent(`${DOCUMENT}<script>
      globalThis.widths = [];
      addEventListener('resize', () => widths.push(innerWidth));
    </script>`);
    await page.enableAnnotations();
    const hand = new Hand(page);
    await hand.drop(CTA, 'Wider');
    const batch = await hand.send();
    const report = await page.verifyAnnotations(batch, { checkMobileOverflow: true, settleTimeoutMs: 200 });
    expect(report.guardrails.mobileHorizontalOverflow).toBe(true);
    const shown = await page.evaluate(() => ({
      widths: (globalThis as unknown as { widths: number[] }).widths,
      size: [innerWidth, innerHeight, devicePixelRatio],
    }));
    expect(shown.widths).toContain(390);
    expect(shown.size).toEqual([1000, 700, 2]);
  });
});
