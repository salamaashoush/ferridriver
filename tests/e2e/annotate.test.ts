import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';
import { runOnceAcrossProjects } from './helpers/projects';

// The HUD lives in a closed shadow root in an isolated world, so these drive it the way
// a person does, then read the batch the agent would. `Person` sends its input over a
// CDP session of its own: the HUD ignores input sent through `page`, which is a script's.

const DOCUMENT = `<!doctype html><title>annotate</title>
<style>
  body { margin: 0; height: 3000px; font: 16px sans-serif }
  #card { position: absolute; left: 40px; top: 40px; width: 300px; height: 160px; background: #eee }
  #cta { position: absolute; left: 30px; top: 30px; width: 140px; height: 50px }
  #form { position: absolute; left: 40px; top: 400px; width: 200px; height: 30px }
  iframe { position: absolute; left: 600px; top: 40px; width: 300px; height: 200px; border: 0 }
  #below { position: absolute; top: 1500px; left: 40px; width: 200px; height: 60px }
</style>
<div id="card"><button id="cta">Pay now</button></div>
<input id="form">
<iframe srcdoc="<style>body{margin:0}</style><button id=inner style='width:200px;height:80px'>Inside</button>"></iframe>
<div id="below">Far below</div>`;

const CTA = { x: 140, y: 95 };
const INNER = { x: 700, y: 80 };
const EMPTY = { x: 450, y: 560 };

type Point = { x: number; y: number };

const ALT = 1;
const META = 4;
const CTRL = 2;
const SHIFT = 8;

const KEYS: Record<string, { code: string; vk: number; text?: string }> = {
  Enter: { code: 'Enter', vk: 13, text: '\r' },
  ArrowUp: { code: 'ArrowUp', vk: 38 },
  r: { code: 'KeyR', vk: 82, text: 'r' },
  i: { code: 'KeyI', vk: 73, text: 'i' },
  A: { code: 'KeyA', vk: 65 },
  d: { code: 'KeyD', vk: 68, text: 'd' },
  f: { code: 'KeyF', vk: 70, text: 'f' },
  Tab: { code: 'Tab', vk: 9 },
  Backspace: { code: 'Backspace', vk: 8 },
  ArrowDown: { code: 'ArrowDown', vk: 40 },
  ArrowRight: { code: 'ArrowRight', vk: 39 },
};

class Person {
  private constructor(
    private readonly page: Page,
    readonly cdp: any,
  ) {}

  static async at(page: Page): Promise<Person> {
    return new Person(page, await (page.context() as any).newCDPSession(page));
  }

  async mouse(
    type: 'mouseMoved' | 'mousePressed' | 'mouseReleased',
    at: Point,
    buttons = 0,
    modifiers = 0,
  ): Promise<void> {
    const pressed = type !== 'mouseMoved';
    await this.cdp.send('Input.dispatchMouseEvent', {
      type, ...at, modifiers, buttons, button: pressed || buttons ? 'left' : 'none', clickCount: pressed ? 1 : 0,
    });
  }

  async click(at: Point, modifiers = 0): Promise<void> {
    await this.mouse('mouseMoved', at, 0, modifiers);
    await this.mouse('mousePressed', at, 1, modifiers);
    await this.mouse('mouseReleased', at, 0, modifiers);
  }

  async drag(points: Point[]): Promise<void> {
    await this.mouse('mouseMoved', points[0]);
    await this.mouse('mousePressed', points[0], 1);
    for (const point of points.slice(1)) await this.mouse('mouseMoved', point, 1);
    await this.mouse('mouseReleased', points[points.length - 1]);
  }

  async type(text: string, delay = 0): Promise<void> {
    for (const char of text) {
      await this.cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: char, text: char });
      await this.cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: char });
      if (delay) await this.page.waitForTimeout(delay);
    }
  }

  async press(key: string, modifiers = 0): Promise<void> {
    const { code, vk, text } = KEYS[key];
    const event = { key, code, windowsVirtualKeyCode: vk, modifiers };
    await this.cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', ...event, ...(modifiers || !text ? {} : { text }) });
    await this.cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', ...event });
  }

  /** The box of the HUD's element with this class. */
  private async box(name: string): Promise<{ x: number; y: number; width: number; height: number }> {
    const { root } = await this.cdp.send('DOM.getDocument', { depth: -1, pierce: true });
    const find = (node: any): any => {
      const classes: string[] = node.attributes?.[node.attributes.indexOf('class') + 1]?.split(' ') ?? [];
      if (classes.includes(name)) return node;
      for (const child of [...(node.shadowRoots ?? []), ...(node.children ?? [])]) {
        const found = find(child);
        if (found) return found;
      }
      return undefined;
    };
    const { model } = await this.cdp.send('DOM.getBoxModel', { nodeId: find(root).nodeId });
    return { x: model.border[0], y: model.border[1], width: model.width, height: model.height };
  }

  /** Where the note composer is on the screen. */
  async composer(): Promise<Point> {
    const { x, y } = await this.box('fd-popover');
    return { x, y };
  }

  /** The box the note is typed in, and the corner it is resized by. */
  async noteBox(): Promise<{ corner: Point; height: number }> {
    const { x, y, width, height } = await this.box('fd-textarea');
    return { corner: { x: x + width - 5, y: y + height - 5 }, height };
  }

  async drop(at: Point, note: string): Promise<void> {
    await this.click(at);
    await this.type(note);
    await this.press('Enter');
  }

  async send() {
    const before = (await this.page.annotations()).length;
    await this.press('Enter', CTRL);
    await expect.poll(async () => (await this.page.annotations()).length, { timeout: 15_000 }).toBe(before + 1);
    return (await this.page.annotations())[before];
  }
}

async function open(page: Page, options: Record<string, unknown> = {}): Promise<Person> {
  await page.setViewportSize({ width: 1280, height: 720 });
  await page.setContent(DOCUMENT);
  await page.enableAnnotations({ resolveSources: false, ...options });
  return Person.at(page);
}

test.describe('annotation HUD', () => {
  test.skip(({ browserName }) => browserName !== 'chromium', 'needs Chromium');

  test('a pin carries its note, element, and rect', async ({ page }) => {
    const person = await open(page);
    await person.drop(CTA, 'Make this green');
    const batch = await person.send();
    expect(batch.pins).toHaveLength(1);
    expect(batch.pins[0].note).toBe('Make this green');
    expect(batch.pins[0].target.exactSelector).toBe('#cta');
    expect(batch.pins[0].target.rect).toEqual({ x: 70, y: 70, width: 140, height: 50 });
  });

  test('typing goes on while the dropped pin is captured', async ({ page }) => {
    const person = await open(page);
    await person.click(CTA);
    await person.type('slow ', 60);
    await page.waitForTimeout(700);
    await person.type('typist', 60);
    const batch = await person.send();
    expect(batch.pins[0].note).toBe('slow typist');
  });

  test('a region keeps the rect that was dragged over an element', async ({ page }) => {
    const person = await open(page);
    await person.press('r');
    await person.mouse('mouseMoved', { x: 200, y: 120 });
    await person.mouse('mousePressed', { x: 200, y: 120 }, 1);
    await person.mouse('mouseMoved', { x: 260, y: 150 }, 1);
    await person.mouse('mouseMoved', { x: 300, y: 180 }, 1);
    await person.mouse('mouseReleased', { x: 300, y: 180 });
    await person.type('this area');
    await person.press('Enter');
    const batch = await person.send();
    expect(batch.pins[0].kind).toBe('region');
    expect(batch.pins[0].target.rect).toEqual({ x: 200, y: 120, width: 100, height: 60 });
  });

  test('pins dropped in an iframe are sent with the others', async ({ page }) => {
    const person = await open(page);
    await person.drop(CTA, 'top');
    await person.drop(INNER, 'inner');
    await person.drop({ x: 100, y: 180 }, 'card');
    const batch = await person.send();
    expect(batch.pins.map(pin => pin.note)).toEqual(['top', 'inner', 'card']);
    expect(batch.pins.map(pin => pin.number)).toEqual([1, 2, 3]);
    expect(new Set(batch.pins.map(pin => pin.id)).size).toBe(3);
    const inner = batch.pins[1].target;
    expect(inner.exactSelector).toBe('#inner');
    expect(inner.framePath).toHaveLength(1);
    expect(inner.rect).toEqual({ x: 600, y: 40, width: 200, height: 80 });
  });

  test('moving a pin to the parent resolves the parent', async ({ page }) => {
    const person = await open(page);
    await person.click(CTA);
    await person.press('ArrowUp', ALT);
    await person.type('the card');
    await person.press('Enter');
    const { target } = (await person.send()).pins[0];
    expect(target.exactSelector).toBe('#card');
    expect(target.role).not.toBe('button');
    expect(target.interactiveLocator).toBe('#card');
  });

  test('the composer stays put while the page changes around it', async ({ page }) => {
    const person = await open(page);
    await person.click(CTA);
    await page.waitForTimeout(300);
    const opened = await person.composer();
    await person.type('typing here');
    await page.evaluate(() => {
      const card = document.querySelector('#card') as HTMLElement;
      card.style.left = '700px';
      card.style.height = '420px';
    });
    await page.waitForTimeout(700);
    expect(await person.composer()).toEqual(opened);
    await page.evaluate(() => document.querySelector('#card')!.remove());
    await page.waitForTimeout(700);
    expect(await person.composer()).toEqual(opened);
  });

  test('the composer moves where it is dragged and keeps to it', async ({ page }) => {
    const person = await open(page);
    await person.click(CTA);
    await page.waitForTimeout(300);
    const { x, y } = await person.composer();
    // Its number is part of the bar it is dragged by.
    await person.drag([{ x: x + 25, y: y + 20 }, { x: x + 200, y: y + 90 }, { x: x + 325, y: y + 170 }]);
    const moved = await person.composer();
    expect([moved.x - x, moved.y - y]).toEqual([300, 150]);
    await page.evaluate(() => scrollTo(0, 200));
    await page.waitForTimeout(300);
    expect(await person.composer()).toEqual(moved);
  });

  test('the note box can be made taller by its corner', async ({ page }) => {
    const person = await open(page);
    await person.click(CTA);
    await page.waitForTimeout(300);
    const { corner, height } = await person.noteBox();
    await person.drag([corner, { x: corner.x, y: corner.y + 40 }, { x: corner.x, y: corner.y + 80 }]);
    expect((await person.noteBox()).height).toBe(height + 80);
    // It is still that tall for what is typed next.
    await person.type('roomy');
    expect((await person.noteBox()).height).toBe(height + 80);
  });

  test('pictures of the page show nothing of the HUD', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.setContent(DOCUMENT);
    const before = await page.screenshot();
    await page.enableAnnotations({ resolveSources: false });
    const person = await Person.at(page);
    await person.click(CTA);
    await person.type('covered?');
    // Off the button, which looks different under the pointer.
    await person.mouse('mouseMoved', EMPTY);
    await page.waitForTimeout(300);
    expect(before.equals(await page.screenshot())).toBe(true);
    // The person still has it, with what they typed.
    await person.press('Enter');
    expect((await person.send()).pins.map(pin => pin.note)).toEqual(['covered?']);
  });

  test('clicking outside closes the composer without a new pin', async ({ page }) => {
    const person = await open(page);
    await person.click(CTA);
    await person.type('one');
    await person.click(EMPTY);
    const batch = await person.send();
    expect(batch.pins.map(pin => pin.note)).toEqual(['one']);
  });

  test('drafts survive navigation and keep their page', async ({ page, baseURL }) => {
    const person = await open(page);
    await person.drop(CTA, 'before');
    await page.goto(`${baseURL}/fx/landed`);
    await person.drop({ x: 100, y: 20 }, 'after');
    const batch = await person.send();
    expect(batch.pins.map(pin => pin.note)).toEqual(['before', 'after']);
    expect(batch.pins[0].pageUrl).not.toBe(batch.pins[1].pageUrl);
    expect(batch.url).toBe(batch.pins[1].pageUrl);
  });

  test('a pin keeps the rect of its own screenshot after scrolling', async ({ page }) => {
    const person = await open(page);
    await person.drop(CTA, 'top');
    await page.waitForTimeout(700);
    await page.evaluate(() => window.scrollTo(0, 1200));
    await page.waitForTimeout(100);
    await person.drop({ x: 100, y: 320 }, 'bottom');
    const batch = await person.send();
    expect(batch.pins[0].target.rect.y).toBe(70);
    expect(batch.pins[1].target.exactSelector).toBe('#below');
    expect(batch.pins[1].target.rect.y).toBe(300);
  });

  test('text that ends in half an emoji still arrives', async ({ page }) => {
    const person = await open(page);
    await page.evaluate(() => {
      document.querySelector('#cta')!.setAttribute('id', 'long');
      document.querySelector('#long')!.textContent = 'x'.repeat(298) + '\u{1F600}'.repeat(5);
    });
    await person.drop(CTA, 'emoji');
    expect((await person.send()).pins.map(pin => pin.note)).toEqual(['emoji']);
  });

  test('a form in the page keeps its own shortcuts', async ({ page }) => {
    const person = await open(page);
    await person.drop(CTA, 'draft');
    await person.press('i');
    await person.click({ x: 100, y: 415 });
    await person.type('hifer');
    await person.press('Enter', CTRL);
    await page.waitForTimeout(300);
    expect(await page.locator('#form').inputValue()).toBe('hifer');
    expect(await page.annotations()).toHaveLength(0);
  });

  test('the tool chosen in one frame applies to all', async ({ page }) => {
    const person = await open(page);
    const clicks = () => page.frames()[1].evaluate(() => (window as any).clicks ?? 0);
    await page.frames()[1].evaluate(() => {
      document.querySelector('#inner')!.addEventListener('click', () => ((window as any).clicks = 1));
    });
    await person.press('i');
    await page.waitForTimeout(100);
    await person.click(INNER);
    expect(await clicks()).toBe(1);
  });

  test('a minimized HUD stays minimized in iframes and after navigation', async ({ page, baseURL }) => {
    const person = await open(page);
    await person.press('A', ALT | SHIFT);
    await page.waitForTimeout(150);
    await page.frames()[1].evaluate(() => {
      document.querySelector('#inner')!.addEventListener('click', () => ((window as any).clicks = 1));
    });
    await person.click(INNER);
    expect(await page.frames()[1].evaluate(() => (window as any).clicks)).toBe(1);

    await page.goto(`${baseURL}/fx/landed`);
    await page.waitForTimeout(150);
    await page.evaluate(() => document.addEventListener('click', () => ((window as any).clicks = 1)));
    await person.click({ x: 100, y: 20 });
    expect(await page.evaluate(() => (window as any).clicks)).toBe(1);
  });

  test('a script drives the page as if the HUD were not there', async ({ page }) => {
    const person = await open(page);
    await page.evaluate(() => {
      // Right where the dock sits.
      const buy = document.createElement('button');
      buy.style.cssText = 'position:fixed;left:560px;bottom:20px;width:160px;height:40px';
      buy.id = 'buy';
      buy.onclick = () => ((window as any).bought = true);
      document.body.append(buy);
      document.querySelector('#cta')!.addEventListener('click', () => ((window as any).paid = true));
    });
    await page.locator('#cta').click();
    await page.locator('#buy').click();
    await page.locator('#form').pressSequentially('hifer');
    expect(await page.evaluate(() => [(window as any).paid, (window as any).bought])).toEqual([true, true]);
    expect(await page.locator('#form').inputValue()).toBe('hifer');

    await page.waitForTimeout(1200);
    await person.drop({ x: 100, y: 180 }, 'mine');
    expect((await person.send()).pins.map(pin => pin.note)).toEqual(['mine']);
  });

  test('enabling again keeps the pins', async ({ page }) => {
    const person = await open(page);
    await person.drop(CTA, 'kept');
    await page.enableAnnotations({ resolveSources: false, prompt: 'Anything else?' });
    expect((await person.send()).pins.map(pin => pin.note)).toEqual(['kept']);
  });

  test('disabling drops staged pins for good', async ({ page }) => {
    const person = await open(page);
    await person.drop(CTA, 'stale');
    await page.waitForTimeout(500);
    await page.disableAnnotations();
    await page.enableAnnotations({ resolveSources: false });
    await person.drop(CTA, 'fresh');
    expect((await person.send()).pins.map(pin => pin.note)).toEqual(['fresh']);
  });

  test('annotate() resolves with the batch and unmounts', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.setContent(DOCUMENT);
    const person = await Person.at(page);
    const waiting = page.annotate({ resolveSources: false, prompt: 'What is wrong?', timeoutMs: 20_000 });
    await page.waitForTimeout(500);
    await person.drop(CTA, 'answer');
    await person.press('Enter', CTRL);
    const batch = await waiting;
    expect(batch.prompt).toBe('What is wrong?');
    expect(batch.pins.map(pin => pin.note)).toEqual(['answer']);
    await page.waitForTimeout(200);
    await page.evaluate(() => document.addEventListener('click', () => ((window as any).clicks = 1)));
    await person.click(EMPTY);
    expect(await page.evaluate(() => (window as any).clicks)).toBe(1);
  });

  test('a timed out annotate() leaves unsent pins with the person', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.setContent(DOCUMENT);
    const person = await Person.at(page);
    const failure = page.annotate({ resolveSources: false, timeoutMs: 2500 }).catch(error => String(error));
    await page.waitForTimeout(500);
    await person.drop(CTA, 'late');
    expect(await failure).toContain('1 unsent pin(s) kept');
    expect((await person.send()).pins.map(pin => pin.note)).toEqual(['late']);
  });

  test('after a reload pins are back on their elements', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.route('http://shop.test/', route => route.fulfill({ contentType: 'text/html', body: DOCUMENT }));
    await page.goto('http://shop.test/');
    await page.enableAnnotations({ resolveSources: false });
    const person = await Person.at(page);
    await person.drop(CTA, 'kept');
    await page.waitForTimeout(600);
    await page.reload();
    await page.waitForTimeout(900);
    // The badge opens the old note, which a new pin would not have.
    await person.click({ x: 210, y: 70 });
    await person.type(' and extended');
    await person.press('Enter');
    const batch = await person.send();
    expect(batch.pins.map(pin => pin.note)).toEqual(['kept and extended']);
  });

  test('one note covers several elements', async ({ page }) => {
    const person = await open(page);
    const add = (await page.evaluate(() => /mac/i.test(navigator.platform))) ? META : CTRL;
    await person.click(CTA);
    await person.click({ x: 100, y: 415 }, add);
    await person.click({ x: 50, y: 190 }, add);
    await person.click({ x: 50, y: 190 }, add);
    await person.type('make these match');
    await person.press('Enter');
    const [pin] = (await person.send()).pins;
    expect(pin.note).toBe('make these match');
    expect(pin.target.exactSelector).toBe('#cta');
    expect(pin.related!.map(related => related.target.exactSelector)).toEqual(['#form']);
  });

  test('a drawing becomes a pin on the area it covers', async ({ page }) => {
    const person = await open(page);
    await person.press('d');
    await person.drag([{ x: 200, y: 120 }, { x: 240, y: 150 }, { x: 300, y: 180 }]);
    await person.drag([{ x: 300, y: 120 }, { x: 250, y: 150 }, { x: 200, y: 180 }]);
    await page.waitForTimeout(1200);
    await person.type('crossed out');
    await person.press('Enter');
    const [pin] = (await person.send()).pins;
    expect(pin.kind).toBe('region');
    expect(pin.strokes).toHaveLength(2);
    expect(pin.target.rect).toEqual({ x: 200, y: 120, width: 100, height: 60 });
  });

  test('changes tried on the page are sent as values and undone', async ({ page }) => {
    const person = await open(page);
    await person.click(CTA);
    await person.type('try this');
    // Past the note: the panel's heading, which Enter opens, then its first field, the text.
    await person.press('Tab');
    await person.press('Enter');
    await person.press('Tab');
    for (let i = 0; i < 'Pay now'.length; i++) await person.press('Backspace');
    await person.type('Buy it');
    await person.press('Enter');
    expect(await page.locator('#cta').textContent()).toBe('Buy it');
    const [pin] = (await person.send()).pins;
    expect(pin.note).toBe('try this');
    expect(pin.edits).toEqual([{ property: 'text', before: 'Pay now', after: 'Buy it' }]);
    await expect.poll(() => page.locator('#cta').textContent()).toBe('Pay now');
  });

  test('a frozen page holds its timers and open menus', async ({ page }) => {
    const person = await open(page);
    await page.evaluate(() => {
      const w = window as any;
      const style = document.createElement('style');
      style.textContent = '#menu { display: none } #card:hover #menu { display: block }';
      document.head.append(style);
      const menu = document.createElement('div');
      menu.id = 'menu';
      menu.textContent = 'Open';
      document.querySelector('#card')!.append(menu);
      w.ticks = 0;
      setInterval(() => w.ticks++, 20);
      document.querySelector('#card')!.addEventListener('mouseleave', () => (w.left = true));
    });
    await person.mouse('mouseMoved', { x: 300, y: 180 });
    await person.press('f');
    await page.waitForTimeout(400);
    await page.evaluate(() => ((window as any).timedOut = false, setTimeout(() => ((window as any).timedOut = true), 30)));
    const ticks = await page.evaluate(() => (window as any).ticks);
    await person.mouse('mouseMoved', EMPTY);
    await page.waitForTimeout(300);
    const held = await page.evaluate(() => ({
      ticks: (window as any).ticks,
      timedOut: (window as any).timedOut,
      left: (window as any).left,
      menu: getComputedStyle(document.querySelector('#menu')!).display,
    }));
    expect(held).toEqual({ ticks, timedOut: false, left: undefined, menu: 'block' });

    await person.press('f');
    await expect.poll(() => page.evaluate(() => (window as any).timedOut)).toBe(true);
    await expect.poll(() => page.evaluate(() => (window as any).ticks)).toBeGreaterThan(ticks);
  });

  test('works inside a modal dialog and after it closes', async ({ page }) => {
    const person = await open(page);
    await page.evaluate(() => {
      const dialog = document.createElement('dialog');
      dialog.style.cssText = 'left:300px;top:300px;margin:0;width:300px;height:120px;padding:0';
      dialog.innerHTML = '<button id="ok" style="width:120px;height:40px">OK</button>';
      document.body.append(dialog);
      dialog.showModal();
    });
    await page.waitForTimeout(700);
    await person.drop({ x: 350, y: 320 }, 'in the dialog');
    await page.evaluate(() => document.querySelector('dialog')!.remove());
    await page.waitForTimeout(700);
    await person.drop(CTA, 'after it');
    const batch = await person.send();
    expect(batch.pins.map(pin => [pin.note, pin.target.exactSelector])).toEqual([
      ['in the dialog', '#ok'],
      ['after it', '#cta'],
    ]);
    expect(batch.tampered).toBeFalsy();
  });

  test('the keyboard alone can pick and pin', async ({ page }) => {
    const person = await open(page);
    await person.press('ArrowDown');
    await person.press('ArrowDown');
    await person.press('Enter');
    await person.type('by keyboard');
    await person.press('Enter');
    const [pin] = (await person.send()).pins;
    expect(pin.target.exactSelector).toBe('#cta');
  });

  test('Enter that picks an input method candidate does not save the note', async ({ page }) => {
    const person = await open(page);
    await person.click(CTA);
    await person.cdp.send('Input.imeSetComposition', { text: 'かん', selectionStart: 2, selectionEnd: 2 });
    await person.cdp.send('Input.dispatchKeyEvent', {
      type: 'rawKeyDown',
      key: 'Enter',
      code: 'Enter',
      windowsVirtualKeyCode: 229,
    });
    await person.cdp.send('Input.insertText', { text: '漢字' });
    await person.type(' ok');
    await person.press('Enter');
    const [pin] = (await person.send()).pins;
    expect(pin.note).toBe('漢字 ok');
  });

  test('a frozen page pauses its media and resumes only what was playing', async ({ page }) => {
    const person = await open(page);
    await page.evaluate(async () => {
      const w = window as any;
      const canvas = document.createElement('canvas');
      canvas.width = canvas.height = 8;
      const paint = canvas.getContext('2d')!;
      setInterval(() => paint.fillRect(0, 0, Math.random() * 8, 8), 20);
      for (const id of ['playing', 'paused']) {
        const video = document.createElement('video');
        video.id = id;
        video.muted = true;
        video.srcObject = canvas.captureStream();
        video.style.cssText = 'position:absolute;left:600px;top:400px;width:8px';
        document.body.append(video);
        w[id] = video;
      }
      await w.playing.play();
    });
    const paused = () => page.evaluate(() => [(window as any).playing.paused, (window as any).paused.paused]);
    expect(await paused()).toEqual([false, true]);
    await person.press('f');
    await expect.poll(paused).toEqual([true, true]);
    await person.press('f');
    await expect.poll(paused).toEqual([false, true]);
  });

  test('the agent asks, the person answers on the pin', async ({ page }) => {
    const person = await open(page);
    await person.drop(CTA, 'wrong colour');
    const batch = await person.send();
    await page.answerAnnotation(batch.id, 1, 'Which blue do you mean?', { status: 'question' });
    await page.waitForTimeout(500);
    // The badge on the button opens the thread with the reply box focused.
    await person.click({ x: 210, y: 70 });
    await page.waitForTimeout(200);
    await person.type('The brand one');
    await person.press('Enter');
    await expect.poll(async () => (await page.annotations())[0].pins[0].thread?.length).toBe(2);
    const replies = await page.annotationReplies();
    expect(replies.map(reply => reply.pin.thread!.at(-1)!.text)).toEqual(['The brand one']);
    expect(await page.annotationReplies()).toHaveLength(0);
    expect((await page.annotations())[0].pins[0].status).toBe('open');

    await page.answerAnnotation(batch.id, batch.pins[0].id, 'Uses --brand now', { status: 'resolved' });
    expect((await page.annotations())[0].pins[0].status).toBe('resolved');
  });

  test('a tab opened from the page can be annotated too', async ({ page, baseURL, context }) => {
    await page.goto(`${baseURL}/fx/landed`);
    await page.enableAnnotations({ resolveSources: false });
    const opening = context.waitForEvent('page');
    await page.evaluate(url => void window.open(url), `${baseURL}/fx/iframe`);
    const tab = (await opening) as Page;
    await tab.waitForLoadState();
    await tab.waitForTimeout(500);
    const person = await Person.at(tab);
    await person.drop({ x: 30, y: 30 }, 'in the new tab');
    await person.press('Enter', CTRL);
    await expect.poll(async () => (await page.annotations()).length, { timeout: 15_000 }).toBe(1);

    await page.disableAnnotations();
    await tab.evaluate(() => document.addEventListener('click', () => ((window as any).clicked = true)));
    await person.click({ x: 30, y: 30 });
    expect(await tab.evaluate(() => (window as any).clicked)).toBe(true);
  });

  test('a check fails when content spills over what is beside it', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.setContent(`<style>body { margin: 0 } #box { height: 100px; background: #eee }</style>
      <div id="box"><div id="art" style="height: 60px; background: teal"></div></div><p id="name">Name</p>`);
    await page.enableAnnotations({ resolveSources: false });
    const person = await Person.at(page);
    await person.drop({ x: 300, y: 85 }, 'taller picture');
    const batch = await person.send();
    const resize = (height: number) =>
      page.evaluate(height => {
        document.querySelector<HTMLElement>('#art')!.style.height = `${height}px`;
        document.querySelector<HTMLElement>('#box')!.style.borderRadius = '8px';
      }, height);
    await resize(90);
    const fitting = await page.verifyAnnotations(batch);
    expect(fitting.guardrails.contentSpills).toBeFalsy();
    expect(fitting.passed).toBe(true);
    await resize(150);
    const report = await page.verifyAnnotations(batch);
    expect(report.guardrails.contentSpills).toBe(true);
    expect(report.passed).toBe(false);
  });

  test('of two HUDs on one page only the newer takes input', async () => {
    runOnceAcrossProjects();
    // `ferridriver annotate` opens a window and an MCP server attaches to it: two
    // processes, each with a HUD of its own.
    const server = await chromium().launchServer({ headless: true });
    const [window, agent] = [
      await chromium().connectOverCDP(server.wsEndpoint()),
      await chromium().connectOverCDP(server.wsEndpoint()),
    ];
    try {
      const page = await window.contexts()[0].newPage();
      const older = await open(page);
      await page.evaluate(() => (document.title = 'shared'));
      let same: any;
      await expect.poll(async () => {
        for (const candidate of agent.contexts()[0].pages()) {
          if ((await candidate.title()) === 'shared') same = candidate;
        }
        return same !== undefined;
      }).toBe(true);

      await same.enableAnnotations({ resolveSources: false });
      await page.waitForTimeout(300);
      const newer = await Person.at(same);
      await newer.drop(CTA, 'newer');
      expect((await newer.send()).pins.map(pin => pin.note)).toEqual(['newer']);
      expect(await page.annotations()).toHaveLength(0);

      await same.disableAnnotations();
      await page.waitForTimeout(300);
      await older.drop(CTA, 'older');
      expect((await older.send()).pins.map(pin => pin.note)).toEqual(['older']);
    } finally {
      await agent.close();
      await window.close();
      await server.close();
    }
  });
});
