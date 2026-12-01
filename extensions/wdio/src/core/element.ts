// A WebdriverIO element over a Playwright locator.
//
// WebdriverIO hands back the FIRST match and never complains about others, so
// an element is `collection.first()` (or `.nth(i)` from `$$`), never the bare
// locator: Playwright's strict mode would throw where WebdriverIO acted. Each
// element remembers the frame it was found in, as a WebDriver element
// reference belongs to its browsing context.

import type { ElementHandle, Frame, Locator, Page } from '@ferridriver/test';

import { buttonName, movePointer, pointerDown, pointerUp, sendKeys, type Point } from './actions';
import { chainable } from './chain';
import { lowerSelector } from './selector';
import {
  clickPoint,
  isElementClickable,
  isElementDisplayed,
  isElementFocused,
  isElementInViewport,
  renderedText,
} from './scripts';
import { config, currentPage, currentRoot, waitUntil, type WaitOptions } from './state';
import type {
  ClickOptions,
  ClickVerdict,
  DragAndDropOptions,
  DragTarget,
  ElementArrayOrigin,
  MoveToOptions,
  ProbeAnswer,
  RectReturn,
  Size,
  TimeoutOption,
} from './types';

export type Selector = string | WdioElement;

let nextId = 1;

// WebDriver element references, for the protocol commands that address an
// element by id. Weak, so an element nothing else holds can be collected.
const byId = new Map<string, WeakRef<WdioElement>>();
const collected = new FinalizationRegistry<string>((id) => byId.delete(id));

export function elementById(id: string): WdioElement {
  const el = byId.get(id)?.deref();
  if (!el) throw new Error(`no such element: no element with id "${id}"`);
  return el;
}

export interface WaitForOptions extends WaitOptions {
  reverse?: boolean;
}

function timeoutOf(options?: TimeoutOption): number {
  return options?.timeout ?? config.waitforTimeout;
}

export class WdioElement {
  readonly selector: string;
  readonly parent: WdioElement | undefined;
  readonly index: number | undefined;
  readonly elementId: string;
  readonly root: Page | Frame;
  private readonly collection: Locator;

  constructor(selector: string, parent: WdioElement | undefined, root: Page | Frame, collection: Locator, index?: number) {
    this.selector = selector;
    this.parent = parent;
    this.root = root;
    this.collection = collection;
    this.index = index;
    this.elementId = `wdio-element-${nextId++}`;
    byId.set(this.elementId, new WeakRef(this));
    collected.register(this, this.elementId);
  }

  /** The Playwright locator this element acts through. */
  get locator(): Locator {
    return this.index === undefined ? this.collection.first() : this.collection.nth(this.index);
  }

  // ── finding ───────────────────────────────────────────────────────────

  $(selector: Selector | ((...a: never[]) => unknown)): WdioElement {
    return findElement(selector, this);
  }

  $$(selector: string | ((...a: never[]) => unknown)): ElementArray {
    return findElements(selector, this);
  }

  parentElement(): WdioElement {
    return new WdioElement(`${this.selector} >> ..`, this, this.root, this.locator.locator('xpath=..'));
  }

  nextElement(): WdioElement {
    return new WdioElement(
      `${this.selector} >> following-sibling`,
      this,
      this.root,
      this.locator.locator('xpath=following-sibling::*[1]'),
    );
  }

  previousElement(): WdioElement {
    return new WdioElement(
      `${this.selector} >> preceding-sibling`,
      this,
      this.root,
      this.locator.locator('xpath=preceding-sibling::*[1]'),
    );
  }

  // ── state ─────────────────────────────────────────────────────────────

  async isExisting(): Promise<boolean> {
    return (await this.collection.count()) > (this.index ?? 0);
  }

  /**
   * One round trip: `evaluateAll` answers at once, with no element as
   * readily as with one, so existence and the probe are a single call.
   */
  private async probe<R>(check: Probe, fallback: R): Promise<R> {
    let answer: ProbeAnswer<R>;
    try {
      const arg = [this.index ?? 0, check];
      answer = (await this.collection.evaluateAll(PROBE_CALL as never, arg)) as typeof answer;
      if ('install' in answer) {
        await this.root.evaluate(installFunction() as never, []);
        answer = (await this.collection.evaluateAll(PROBE_CALL as never, arg)) as typeof answer;
        if ('install' in answer) throw new Error('the WebdriverIO probe scripts did not install');
      }
    } catch (e) {
      // A frame navigating away mid-probe: WebdriverIO's state commands answer
      // `false` for an element that went stale rather than failing the step.
      if (check === 'text') throw e;
      return fallback;
    }
    return answer.found ? answer.value : fallback;
  }

  async isDisplayed(): Promise<boolean> {
    return this.probe('displayed', false);
  }

  async isDisplayedInViewport(): Promise<boolean> {
    return this.probe('displayedInViewport', false);
  }

  async isClickable(): Promise<boolean> {
    return this.probe('clickable', false);
  }

  async isEnabled(): Promise<boolean> {
    await this.ensureExists('isEnabled');
    return this.locator.evaluate((el) => !(el as HTMLButtonElement).disabled);
  }

  async isSelected(): Promise<boolean> {
    await this.ensureExists('isSelected');
    return this.locator.evaluate((el) => {
      if (el instanceof HTMLOptionElement) return el.selected;
      if (el instanceof HTMLInputElement && (el.type === 'checkbox' || el.type === 'radio')) return el.checked;
      return false;
    });
  }

  async isFocused(): Promise<boolean> {
    return this.probe('focused', false);
  }

  async isEqual(other: WdioElement): Promise<boolean> {
    const [a, b] = await Promise.all([this.handle(), other.handle()]);
    return this.locator.page().evaluate(([x, y]) => x === y, [a, b] as const);
  }

  // ── waiting ───────────────────────────────────────────────────────────

  private async waitForState(
    what: string,
    probe: () => Promise<boolean>,
    options: WaitForOptions = {},
  ): Promise<true> {
    const reverse = options.reverse === true;
    const timeout = timeoutOf(options);
    await waitUntil(async () => (await probe()) !== reverse, {
      timeout,
      interval: options.interval ?? config.waitforInterval,
      timeoutMsg:
        options.timeoutMsg ?? `element ("${this.selector}") still ${reverse ? '' : 'not '}${what} after ${timeout}ms`,
    });
    return true;
  }

  waitForExist(options?: WaitForOptions): Promise<true> {
    return this.waitForState('existing', () => this.isExisting(), options);
  }

  waitForDisplayed(options?: WaitForOptions): Promise<true> {
    return this.waitForState('displayed', () => this.isDisplayed(), options);
  }

  waitForClickable(options?: WaitForOptions): Promise<true> {
    return this.waitForState('clickable', () => this.isClickable(), options);
  }

  waitForEnabled(options?: WaitForOptions): Promise<true> {
    return this.waitForState(
      'enabled',
      async () => (await this.isExisting()) && (await this.isEnabled()),
      options,
    );
  }

  waitUntil<T>(condition: (this: WdioElement) => T | Promise<T>, options?: WaitOptions): Promise<T> {
    return waitUntil(() => condition.call(this), options);
  }

  private async ensureExists(command: string): Promise<void> {
    if (await this.isExisting()) return;
    try {
      await waitUntil(() => this.isExisting(), { timeout: config.waitforTimeout });
    } catch {
      throw new Error(`Can't call ${command} on element with selector "${this.selector}" because element wasn't found`);
    }
  }

  // ── reading ───────────────────────────────────────────────────────────

  async getText(): Promise<string> {
    const missing = Symbol('missing');
    const first = await this.probe<string | typeof missing>('text', missing);
    if (first !== missing) return first;
    await this.ensureExists('getText');
    return this.probe('text', '');
  }

  async getValue(): Promise<string> {
    await this.ensureExists('getValue');
    return this.locator.evaluate((el) => (el as HTMLInputElement).value);
  }

  /** WebDriver's Get Element Attribute: a boolean attribute that is present reads `"true"`. */
  async getAttribute(name: string): Promise<string | null> {
    await this.ensureExists('getAttribute');
    const value = await this.locator.getAttribute(name, { timeout: config.waitforTimeout });
    if (value !== null && BOOLEAN_ATTRIBUTES.has(name.toLowerCase())) return 'true';
    return value;
  }

  async getProperty(name: string): Promise<unknown> {
    await this.ensureExists('getProperty');
    return this.locator.evaluate((el, n) => (el as unknown as Record<string, unknown>)[n], name);
  }

  async getHTML(includeSelectorTag = true): Promise<string> {
    await this.ensureExists('getHTML');
    return this.locator.evaluate((el, outer) => (outer ? el.outerHTML : el.innerHTML), includeSelectorTag);
  }

  async getTagName(): Promise<string> {
    await this.ensureExists('getTagName');
    return this.locator.evaluate((el) => el.tagName.toLowerCase());
  }

  async getCSSProperty(property: string): Promise<CSSProperty> {
    await this.ensureExists('getCSSProperty');
    const longhands = SHORTHANDS[property];
    if (!longhands) {
      return parseCSS(await this.locator.evaluate(computedStyle, property), property);
    }
    let values: string[] = [];
    for (const p of longhands) values.push(await this.locator.evaluate(computedStyle, p));
    while (values.length % 2 === 0) {
      const half = values.length / 2;
      if (values.slice(0, half).join(' ') !== values.slice(half).join(' ')) break;
      values = values.slice(0, half);
    }
    return parseCSS(values.join(' '), property);
  }

  async getSize(prop?: keyof Size): Promise<Size | number> {
    const rect = await this.rect('getSize');
    const size: Size = { width: rect.width, height: rect.height };
    return prop ? size[prop] : size;
  }

  async getLocation(prop?: keyof Point): Promise<Point | number> {
    const rect = await this.rect('getLocation');
    const location: Point = { x: rect.x, y: rect.y };
    return prop ? location[prop] : location;
  }

  async getElementRect(): Promise<RectReturn> {
    return this.rect('getElementRect');
  }

  /** WebDriver's Get Element Rect: document coordinates. */
  private async rect(command: string): Promise<RectReturn> {
    await this.ensureExists(command);
    return this.locator.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return { x: r.x + window.scrollX, y: r.y + window.scrollY, width: r.width, height: r.height };
    });
  }

  // ── acting ────────────────────────────────────────────────────────────

  /**
   * WebDriver's Element Click, not Playwright's: no waiting for the element to
   * stop moving (an element on a looping animation never does) or to become
   * clickable. When something else is at its centre the click fails with
   * chromedriver's "element click intercepted" rather than landing elsewhere.
   */
  async click(options?: ClickOptions): Promise<void> {
    await this.ensureExists('click');
    if (options === undefined) {
      const point = await this.probe<ClickVerdict | null>('clickPoint', null);
      if (point === null) throw new Error(`no such element: element ("${this.selector}") is gone`);
      if ('error' in point) {
        throw new Error(
          point.error === 'intercepted'
            ? `element click intercepted: element ("${this.selector}") is not clickable at its centre. Other element would receive the click: ${point.by ?? 'none'}`
            : `element not interactable: element ("${this.selector}") has no size`,
        );
      }
      await this.locator.click({ force: true, timeout: config.waitforTimeout });
      return;
    }
    const page = currentPage();
    const c = await this.center();
    await movePointer(page, { x: Math.floor(c.x + (options.x ?? 0)), y: Math.floor(c.y + (options.y ?? 0)) });
    await pointerDown(page, buttonName(options.button));
    await pointerUp(page, buttonName(options.button));
  }

  async doubleClick(): Promise<void> {
    await this.ensureExists('doubleClick');
    await this.locator.dblclick({ timeout: config.waitforTimeout });
  }

  async moveTo(options: MoveToOptions = {}): Promise<void> {
    await this.ensureExists('moveTo');
    await this.locator.scrollIntoViewIfNeeded({ timeout: config.waitforTimeout });
    const box = await this.box();
    await movePointer(currentPage(), {
      x: Math.floor(box.x + (options.xOffset ?? box.width / 2)),
      y: Math.floor(box.y + (options.yOffset ?? box.height / 2)),
    });
  }

  async scrollIntoView(options: boolean | ScrollIntoViewOptions = true): Promise<void> {
    await this.ensureExists('scrollIntoView');
    await this.locator.evaluate((el, o) => el.scrollIntoView(o), options);
  }

  async dragAndDrop(target: WdioElement | DragTarget, options: DragAndDropOptions = {}): Promise<void> {
    await this.ensureExists('dragAndDrop');
    const page = currentPage();
    const from = await this.center();
    const to = target instanceof WdioElement ? await target.center() : { x: from.x + target.x, y: from.y + target.y };
    await movePointer(page, from);
    await pointerDown(page, 0);
    await movePointer(page, to, options.duration ?? 100);
    await pointerUp(page, 0);
  }

  async clearValue(): Promise<void> {
    await this.ensureExists('clearValue');
    await this.locator.clear({ timeout: config.waitforTimeout });
  }

  async setValue(value: unknown): Promise<void> {
    await this.ensureExists('setValue');
    if (await this.isFileInput()) {
      await this.locator.setInputFiles(String(value), { timeout: config.waitforTimeout });
      return;
    }
    await this.clearValue();
    await this.addValue(value);
  }

  async addValue(value: unknown): Promise<void> {
    await this.ensureExists('addValue');
    if (await this.isFileInput()) {
      await this.locator.setInputFiles(String(value), { timeout: config.waitforTimeout });
      return;
    }
    await this.locator.focus({ timeout: config.waitforTimeout });
    await sendKeys(currentPage(), value);
  }

  async selectByVisibleText(text: string): Promise<void> {
    await this.ensureExists('selectByVisibleText');
    const value = await this.locator.evaluate((el, t) => {
      const wanted = t.trim().replace(/\s+/g, ' ');
      const option = Array.from((el as HTMLSelectElement).options).find(
        (o) => o.text.trim().replace(/\s+/g, ' ') === wanted,
      );
      return option ? option.value : null;
    }, String(text));
    if (value === null) throw new Error(`Option with text "${text}" not found.`);
    await this.locator.selectOption({ value }, { timeout: config.waitforTimeout });
  }

  async selectByIndex(index: number): Promise<void> {
    await this.ensureExists('selectByIndex');
    await this.locator.selectOption({ index }, { timeout: config.waitforTimeout });
  }

  async selectByAttribute(attribute: string, value: string | number): Promise<void> {
    await this.ensureExists('selectByAttribute');
    const optionValue = await this.locator.evaluate(
      (el, [attr, v]) => {
        const option = Array.from((el as HTMLSelectElement).options).find((o) => o.getAttribute(attr) === v);
        return option ? option.value : null;
      },
      [attribute, String(value)] as const,
    );
    if (optionValue === null) throw new Error(`Option with attribute "${attribute}=${value}" not found.`);
    await this.locator.selectOption({ value: optionValue }, { timeout: config.waitforTimeout });
  }

  async saveScreenshot(path: string): Promise<Uint8Array> {
    await this.ensureExists('saveScreenshot');
    return this.locator.screenshot({ path, timeout: config.waitforTimeout });
  }

  // ── plumbing ──────────────────────────────────────────────────────────

  /** A handle on the matched element, for `execute` arguments. */
  async handle(): Promise<ElementHandle> {
    await this.ensureExists('execute');
    return this.locator.elementHandle({ timeout: config.waitforTimeout });
  }

  private async box(): Promise<RectReturn> {
    const box = await this.locator.boundingBox({ timeout: config.waitforTimeout });
    if (!box) throw new Error(`element ("${this.selector}") has no layout box`);
    return box;
  }

  /** The element's centre in main-frame viewport coordinates, after scrolling it into view. */
  async center(): Promise<Point> {
    await this.ensureExists('center');
    await this.locator.scrollIntoViewIfNeeded({ timeout: config.waitforTimeout });
    const box = await this.box();
    return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  }

  private isFileInput(): Promise<boolean> {
    return this.locator.evaluate((el) => el instanceof HTMLInputElement && el.type === 'file');
  }

  toString(): string {
    return `WdioElement(${this.selector})`;
  }
}

// https://w3c.github.io/webdriver/#dfn-boolean-attribute, the list Selenium's
// getAttribute atom and every driver apply.
const BOOLEAN_ATTRIBUTES = new Set([
  'allowfullscreen', 'allowpaymentrequest', 'allowusermedia', 'async', 'autofocus', 'autoplay', 'checked',
  'compact', 'complete', 'controls', 'declare', 'default', 'defaultchecked', 'defaultselected', 'defer',
  'disabled', 'ended', 'formnovalidate', 'hidden', 'indeterminate', 'iscontenteditable', 'ismap',
  'itemscope', 'loop', 'multiple', 'muted', 'nohref', 'nomodule', 'noresize', 'noshade', 'novalidate',
  'nowrap', 'open', 'paused', 'playsinline', 'pubdate', 'readonly', 'required', 'reversed', 'scoped',
  'seamless', 'seeking', 'selected', 'truespeed', 'typemustmatch', 'willvalidate',
]);

type Probe = 'displayed' | 'displayedInViewport' | 'clickable' | 'focused' | 'text' | 'clickPoint';

const PROBE_BODY: Record<Probe, string> = {
  displayed: 'displayed(el)',
  displayedInViewport: 'displayed(el) && inViewport(el)',
  clickable: 'displayed(el) && clickable(el)',
  focused: 'focused(el)',
  text: 'text(el, displayed(el))',
  clickPoint: 'clickPoint(el)',
};

// The scripts live on the document once installed, under a symbol key a page
// cannot collide with, so a probe sends a one-line call instead of ~10KB of
// source to parse on every check. A navigation makes a new document, which
// the first probe there installs into again.
const PROBES_KEY = 'ferridriver.wdio.probes';

function installSource(): string {
  const scripts = Object.entries({
    displayed: isElementDisplayed,
    inViewport: isElementInViewport,
    clickable: isElementClickable,
    focused: isElementFocused,
    text: renderedText,
    clickPoint,
  })
    .map(([name, f]) => `const ${name} = (${f.toString()});`)
    .join('\n');
  const bodies = Object.entries(PROBE_BODY)
    .map(([check, body]) => `${JSON.stringify(check)}: (el) => ${body}`)
    .join(',\n');
  return `${scripts}\nObject.defineProperty(globalThis, Symbol.for(${JSON.stringify(PROBES_KEY)}), { value: {\n${bodies}\n}, configurable: true });`;
}

let installer: unknown;

/** Runs the scripts into the element's document. */
function installFunction(): unknown {
  installer ??= new Function('els', installSource());
  return installer;
}

const PROBE_CALL = new Function(
  'els',
  'arg',
  `const probes = globalThis[Symbol.for(${JSON.stringify(PROBES_KEY)})];
if (!probes) return { install: true };
const el = els[arg[0]];
if (!el) return { found: false };
return { found: true, value: probes[arg[1]](el) };`,
);

function computedStyle(el: Element, property: string): string {
  return window.getComputedStyle(el).getPropertyValue(property);
}

const SIDES = ['top', 'right', 'bottom', 'left'];
const SHORTHANDS: Record<string, string[]> = {
  margin: SIDES.map((s) => `margin-${s}`),
  padding: SIDES.map((s) => `padding-${s}`),
  'border-color': SIDES.map((s) => `border-${s}-color`),
  'border-style': SIDES.map((s) => `border-${s}-style`),
  'border-width': SIDES.map((s) => `border-${s}-width`),
};

export interface CSSProperty {
  property: string;
  value: string | number;
  parsed: Record<string, unknown>;
}

function hexByte(n: number): string {
  return Math.round(n).toString(16).padStart(2, '0');
}

/** webdriverio's `parseCSS`, with colours normalised to `rgba(...)` as chromedriver reports them. */
export function parseCSS(raw: string, property: string): CSSProperty {
  let value = raw.toLowerCase().trim();
  const out: CSSProperty = { property, value, parsed: {} };
  const color = /^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)\s*(?:,\s*([\d.]+)\s*)?\)$/.exec(value);
  if (color) {
    const [r, g, b] = [Number(color[1]), Number(color[2]), Number(color[3])];
    const alpha = color[4] === undefined ? 1 : Number(color[4]);
    value = `rgba(${r},${g},${b},${alpha})`;
    out.value = value;
    out.parsed = { hex: `#${hexByte(r)}${hexByte(g)}${hexByte(b)}`, alpha, type: 'color', rgba: value };
    return out;
  }
  if (property === 'font-family') {
    const families = raw.split(',').map((f) => f.trim().replace(/^['"]|['"]$/g, '').toLowerCase());
    out.value = families[0] ?? '';
    out.parsed = { value: families, type: 'font', string: value };
    return out;
  }
  const number = /^(-?[\d.]+)([a-z%]*)$/.exec(value);
  if (number) {
    const n = Number(number[1]);
    out.parsed = { type: 'number', string: value, unit: number[2], value: n };
    if (number[2] === '') out.value = n;
  }
  return out;
}

// ── finding ─────────────────────────────────────────────────────────────

const FN_ATTRIBUTE = 'data-wdio-fn-id';
let fnCounter = 0;

/**
 * WebdriverIO's function selector: the function runs in the page, with the
 * parent element as `this` (the document's window from `browser`), and the
 * element it returns is the match. It is tagged so a locator can find it
 * again; a function that returns nothing gives an element that does not
 * exist, as WebdriverIO does.
 */
async function byFunction(fn: (...a: never[]) => unknown, many: boolean, parent?: WdioElement): Promise<WdioElement[]> {
  const root = parent ? parent.root : currentRoot();
  const tag = `fn${++fnCounter}`;
  const body = `const found = (${fn.toString()}).call(scope);
const list = ${many ? 'Array.from(found || [])' : 'found ? [found] : []'};
list.forEach((el, i) => el && el.setAttribute && el.setAttribute(${JSON.stringify(FN_ATTRIBUTE)}, ${JSON.stringify(tag)} + '-' + i));
return list.length;`;
  const count = parent
    ? ((await parent.locator.evaluate(new Function('scope', body) as never)) as number)
    : ((await root.evaluate(new Function('arg', `const scope = window;\n${body}`) as never)) as number);
  const label = `function ${fn.name || '(anonymous)'}`;
  const out: WdioElement[] = [];
  for (let i = 0; i < Math.max(count, many ? 0 : 1); i += 1) {
    out.push(new WdioElement(label, parent, root, root.locator(`[${FN_ATTRIBUTE}="${tag}-${i}"]`)));
  }
  return out;
}

export function findElement(selector: Selector | ((...a: never[]) => unknown), parent?: WdioElement): WdioElement {
  if (selector instanceof WdioElement) return selector;
  if (typeof selector === 'function') {
    return chainable(byFunction(selector, false, parent).then((els) => els[0]!));
  }
  if (typeof selector !== 'string') {
    throw new Error(`unsupported selector ${typeof selector}: pass a string, an element or a function`);
  }
  const root = parent ? parent.root : currentRoot();
  return new WdioElement(selector, parent, root, collectionOf(selector, root, parent));
}

function collectionOf(selector: string, root: Page | Frame, parent?: WdioElement): Locator {
  const lowered = lowerSelector(selector);
  if (!parent || lowered.absolute) return root.locator(lowered.selector);
  return parent.locator.locator(lowered.scoped ?? lowered.selector);
}

/** What `$$` returns: awaitable as an array, and iterable with async callbacks as webdriverio's is. */
export type ElementArray = Promise<WdioElement[]> & {
  readonly [index: number]: WdioElement & Promise<WdioElement | undefined>;
  readonly length: Promise<number>;
  at(index: number): WdioElement & Promise<WdioElement | undefined>;
  [Symbol.asyncIterator](): AsyncIterableIterator<WdioElement>;
  map<T>(fn: (el: WdioElement, i: number) => T | Promise<T>): Promise<T[]>;
  forEach(fn: (el: WdioElement, i: number) => unknown): Promise<void>;
  filter(fn: (el: WdioElement, i: number) => unknown): Promise<WdioElement[]>;
  find(fn: (el: WdioElement, i: number) => unknown): Promise<WdioElement | undefined>;
  some(fn: (el: WdioElement, i: number) => unknown): Promise<boolean>;
  every(fn: (el: WdioElement, i: number) => unknown): Promise<boolean>;
};

export function findElements(selector: string | ((...a: never[]) => unknown), parent?: WdioElement): ElementArray {
  if (typeof selector === 'function') return wrapArray(byFunction(selector, true, parent));
  const root = parent ? parent.root : currentRoot();
  const collection = collectionOf(selector, root, parent);
  const resolved = collection.count().then((n) => {
    const out: WdioElement[] = [];
    for (let i = 0; i < n; i += 1) out.push(new WdioElement(selector, parent, root, collection, i));
    const origin: ElementArrayOrigin & { parent?: WdioElement } = { selector, parent };
    return Object.assign(out, origin);
  });
  return wrapArray(resolved, (index) => new WdioElement(selector, parent, root, collection, index));
}

export function wrapArray(
  resolved: Promise<WdioElement[]>,
  fallbackAt?: (index: number) => WdioElement,
): ElementArray {
  const verdicts = async (fn: (el: WdioElement, i: number) => unknown) => {
    const els = await resolved;
    return { els, results: await Promise.all(els.map((el, i) => fn(el, i))) };
  };
  const array = Object.assign(resolved, {
    at: (index: number) =>
      chainable(
        resolved.then((els) => els.at(index)),
        fallbackAt && index >= 0 ? () => fallbackAt(index) : undefined,
      ) as WdioElement & Promise<WdioElement | undefined>,
    [Symbol.asyncIterator]: async function* (): AsyncIterableIterator<WdioElement> {
      const els = await resolved;
      for (const el of els) yield el;
    },
    map: async <T>(fn: (el: WdioElement, i: number) => T | Promise<T>) => (await verdicts(fn)).results as T[],
    forEach: async (fn: (el: WdioElement, i: number) => unknown) => {
      await verdicts(fn);
    },
    filter: async (fn: (el: WdioElement, i: number) => unknown) => {
      const { els, results } = await verdicts(fn);
      return els.filter((_, i) => results[i]);
    },
    find: async (fn: (el: WdioElement, i: number) => unknown) => {
      const { els, results } = await verdicts(fn);
      return els.find((_, i) => results[i]);
    },
    some: async (fn: (el: WdioElement, i: number) => unknown) => (await verdicts(fn)).results.some(Boolean),
    every: async (fn: (el: WdioElement, i: number) => unknown) => (await verdicts(fn)).results.every(Boolean),
  });
  // webdriverio's chainable array answers `$$(s)[i]` with that element, still
  // chainable, or `undefined` past the end, and `$$(s).length` with the count.
  return new Proxy(array, {
    get(target, prop) {
      if (typeof prop === 'string' && /^\d+$/.test(prop)) {
        const idx = Number(prop);
        return chainable(
          target.then((els) => els[idx]),
          fallbackAt ? () => fallbackAt(idx) : undefined,
        );
      }
      if (prop === 'length') return target.then((els) => els.length);
      const value: unknown = Reflect.get(target, prop, target);
      return typeof value === 'function' ? (value as (...a: unknown[]) => unknown).bind(target) : value;
    },
  }) as ElementArray;
}
