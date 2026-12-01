// WebdriverIO's `browser` over the bound Playwright page. One object for the
// worker's life: page objects capture it when their module loads, and every
// command looks the current page up when it runs.

import path from 'node:path';

import type { Frame, Page } from '@ferridriver/test';

import { performActions as dispatchActions, pressKeys, releaseActions as release } from './actions';
import { elementById, findElement, findElements, WdioElement, type ElementArray, type Selector } from './element';
import {
  clearPage,
  config,
  context,
  currentFrame,
  currentPage,
  currentRoot,
  handleOf,
  popFrame,
  pushFrame,
  resetFrames,
  setPage,
  sleep,
  waitUntil,
  type WaitOptions,
} from './state';
import type { CustomCommands, NewWindowOptions, RectReturn, Size, Timeouts } from './types';

type AnyFn = (...args: never[]) => unknown;

async function toPageArg(value: unknown): Promise<unknown> {
  if (value instanceof WdioElement) return value.handle();
  // A chainable element (`$(fn)`, `findByRole$(...)`) not awaited yet.
  if (value instanceof Promise) return toPageArg(await value);
  if (Array.isArray(value)) return Promise.all(value.map(toPageArg));
  if (value && typeof value === 'object' && Object.getPrototypeOf(value) === Object.prototype) {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value)) out[k] = await toPageArg(v);
    return out;
  }
  return value;
}

/**
 * WebdriverIO's `execute(script, ...args)` spreads its arguments into the
 * script and accepts a function body as a string; Playwright's evaluate takes
 * one argument. The wrapper is a real function, so it serialises like any
 * other evaluate callback.
 */
function spreadingFunction(script: string | AnyFn, async: boolean): AnyFn {
  const body = typeof script === 'function' ? `(${script.toString()})` : `(function () { ${script} })`;
  return (
    async
      ? new Function('args', `return new Promise(function (done) { ${body}.apply(null, args.concat([done])); });`)
      : new Function('args', `return ${body}.apply(null, args);`)
  ) as AnyFn;
}

let sessionCounter = 0;

/** What `addCommand` registers is reachable as a method, typed through `CustomCommands`. */
export interface WdioBrowser extends CustomCommands {}

export class WdioBrowser {
  readonly config = config;
  sessionId = `ferridriver-wdio-${++sessionCounter}`;
  private readonly timeouts: Timeouts = { implicit: 0, pageLoad: 300_000, script: 30_000 };

  get capabilities(): Record<string, unknown> {
    const page = currentPage();
    const browser = page.context().browser();
    return {
      browserName: browser ? browser.browserType().name() : 'chromium',
      browserVersion: browser ? browser.version() : undefined,
    };
  }

  // ── finding ───────────────────────────────────────────────────────────

  $(selector: Selector | ((...a: never[]) => unknown)): WdioElement {
    return findElement(selector);
  }

  $$(selector: string | ((...a: never[]) => unknown)): ElementArray {
    return findElements(selector);
  }

  /** WebDriver's Is Element Displayed, which addresses an element by its reference id. */
  async isElementDisplayed(elementId: string): Promise<boolean> {
    return elementById(elementId).isDisplayed();
  }

  // ── navigation ────────────────────────────────────────────────────────

  async url(target: string): Promise<void> {
    const base = config.baseUrl;
    const href = base && !/^[a-z][a-z0-9+.-]*:/i.test(target) ? new URL(target, base).href : target;
    resetFrames();
    await currentPage().goto(href, { waitUntil: 'load', timeout: this.timeouts.pageLoad });
  }

  async getUrl(): Promise<string> {
    return currentPage().url();
  }

  async getTitle(): Promise<string> {
    return currentPage().title();
  }

  async refresh(): Promise<void> {
    resetFrames();
    await currentPage().reload({ waitUntil: 'load', timeout: this.timeouts.pageLoad });
  }

  async back(): Promise<void> {
    resetFrames();
    await currentPage().goBack({ waitUntil: 'load', timeout: this.timeouts.pageLoad });
  }

  async forward(): Promise<void> {
    resetFrames();
    await currentPage().goForward({ waitUntil: 'load', timeout: this.timeouts.pageLoad });
  }

  async getPageSource(): Promise<string> {
    return currentRoot().content();
  }

  // ── scripts ───────────────────────────────────────────────────────────

  async execute<T>(script: string | AnyFn, ...args: unknown[]): Promise<T> {
    const converted = await toPageArg(args);
    return (await currentFrame().evaluate(spreadingFunction(script, false) as never, converted)) as T;
  }

  async executeAsync<T>(script: string | AnyFn, ...args: unknown[]): Promise<T> {
    const converted = await toPageArg(args);
    return (await currentFrame().evaluate(spreadingFunction(script, true) as never, converted)) as T;
  }

  waitUntil<T>(condition: () => T | Promise<T>, options?: WaitOptions): Promise<T> {
    return waitUntil(() => condition.call(this), options);
  }

  async pause(ms = 1000): Promise<void> {
    await sleep(ms);
  }

  async call<T>(fn: () => T | Promise<T>): Promise<T> {
    return fn();
  }

  async setTimeout(timeouts: Partial<Timeouts>): Promise<void> {
    Object.assign(this.timeouts, timeouts);
  }

  async getTimeouts(): Promise<Timeouts> {
    return { ...this.timeouts };
  }

  // ── input ─────────────────────────────────────────────────────────────

  async keys(value: string | string[]): Promise<void> {
    await pressKeys(value);
  }

  async performActions(actions: Parameters<typeof dispatchActions>[0]): Promise<void> {
    await dispatchActions(actions);
  }

  async releaseActions(): Promise<void> {
    await release();
  }

  async scroll(x = 0, y = 0): Promise<void> {
    await currentFrame().evaluate(([sx, sy]) => window.scrollBy(sx, sy), [x, y] as const);
  }

  // ── windows ───────────────────────────────────────────────────────────

  async getWindowHandle(): Promise<string> {
    return handleOf(currentPage());
  }

  async getWindowHandles(): Promise<string[]> {
    return context()
      .pages()
      .filter((p) => !p.isClosed())
      .map(handleOf);
  }

  private pageByHandle(handle: string): Page {
    const page = context()
      .pages()
      .find((p) => !p.isClosed() && handleOf(p) === handle);
    if (!page) throw new Error(`no such window: ${handle}`);
    return page;
  }

  async switchToWindow(handle: string): Promise<void> {
    const page = this.pageByHandle(handle);
    setPage(page);
    await page.bringToFront();
  }

  /** webdriverio's `switchWindow`: the first window whose URL, then title, matches. */
  async switchWindow(matcher: string | RegExp): Promise<string> {
    for (const page of context().pages()) {
      if (page.isClosed()) continue;
      if (page.url().match(matcher) || (await page.title()).match(matcher)) {
        setPage(page);
        await page.bringToFront();
        return handleOf(page);
      }
    }
    throw new Error(`No window found with title or url matching "${String(matcher)}"`);
  }

  async newWindow(url: string, options: NewWindowOptions = {}): Promise<string> {
    const opener = currentPage();
    const [popup] = await Promise.all([
      opener.waitForEvent('popup', { timeout: this.timeouts.pageLoad }),
      opener.evaluate(
        ([u, name, features]) => {
          window.open(u, name, features);
        },
        [url, options.windowName ?? '', options.windowFeatures ?? ''] as const,
      ),
    ]);
    await popup.waitForLoadState('load', { timeout: this.timeouts.pageLoad });
    setPage(popup);
    return handleOf(popup);
  }

  async closeWindow(): Promise<string[]> {
    const page = currentPage();
    await page.close();
    clearPage();
    return this.getWindowHandles();
  }

  async getWindowSize(): Promise<Size> {
    const size = currentPage().viewportSize();
    if (size) return size;
    return currentPage().evaluate(() => ({ width: window.innerWidth, height: window.innerHeight }));
  }

  async setWindowSize(width: number, height: number): Promise<void> {
    await currentPage().setViewportSize({ width, height });
  }

  async getWindowRect(): Promise<RectReturn> {
    const { width, height } = await this.getWindowSize();
    return { x: 0, y: 0, width, height };
  }

  async setWindowRect(_x: number | null, _y: number | null, width?: number, height?: number): Promise<void> {
    if (width !== undefined && height !== undefined) await this.setWindowSize(width, height);
  }

  // The page is driven through its viewport, which the run's config sizes;
  // there is no OS window here to maximise.
  async maximizeWindow(): Promise<Size> {
    return this.getWindowSize();
  }

  // ── frames ────────────────────────────────────────────────────────────

  /** `null` returns to the top-level document, a number picks a child frame, an element enters its iframe. */
  async switchToFrame(id: null | number | WdioElement | string): Promise<void> {
    if (id === null || id === undefined) {
      resetFrames();
      return;
    }
    let frame: Frame | null = null;
    if (typeof id === 'number') {
      frame = currentFrame().childFrames()[id] ?? null;
    } else if (id instanceof WdioElement) {
      frame = await (await id.handle()).contentFrame();
    } else {
      frame = currentFrame().childFrames().find((f) => f.name() === id) ?? null;
    }
    if (!frame) throw new Error(`no such frame: ${String(id)}`);
    pushFrame(frame);
  }

  async switchToParentFrame(): Promise<void> {
    popFrame();
  }

  // ── cookies ───────────────────────────────────────────────────────────

  async getCookies(names?: string | string[]): Promise<unknown[]> {
    const all = await context().cookies(currentPage().url());
    if (names === undefined) return all;
    const wanted = new Set(Array.isArray(names) ? names : [names]);
    return all.filter((c) => wanted.has(c.name));
  }

  async setCookies(cookies: Record<string, unknown> | Record<string, unknown>[]): Promise<void> {
    const list = Array.isArray(cookies) ? cookies : [cookies];
    const url = currentPage().url();
    await context().addCookies(
      list.map((c) => {
        const cookie: Record<string, unknown> = { ...c };
        if (typeof cookie.expiry === 'number' && cookie.expires === undefined) cookie.expires = cookie.expiry;
        delete cookie.expiry;
        if (cookie.domain === undefined && cookie.url === undefined) cookie.url = url;
        if (cookie.domain !== undefined && cookie.path === undefined) cookie.path = '/';
        return cookie as never;
      }),
    );
  }

  async deleteCookies(names?: string | string[]): Promise<void> {
    if (names === undefined) {
      await context().clearCookies();
      return;
    }
    for (const name of Array.isArray(names) ? names : [names]) await context().clearCookies({ name });
  }

  async deleteAllCookies(): Promise<void> {
    await context().clearCookies();
  }

  // ── files and screenshots ─────────────────────────────────────────────

  /** The browser runs on this machine, so the file it uploads is the local one. */
  async uploadFile(localPath: string): Promise<string> {
    return path.resolve(localPath);
  }

  async saveScreenshot(filepath: string): Promise<Uint8Array> {
    return currentPage().screenshot({ path: filepath });
  }

  async takeScreenshot(): Promise<string> {
    const bytes = await currentPage().screenshot();
    return Buffer.from(bytes).toString('base64');
  }

  // ── sessions ──────────────────────────────────────────────────────────

  /** A fresh session: no cookies, one blank window. */
  async reloadSession(): Promise<string> {
    const keep = currentPage();
    for (const page of context().pages()) {
      if (page !== keep && !page.isClosed()) await page.close();
    }
    await context().clearCookies();
    resetFrames();
    await keep.goto('about:blank');
    this.sessionId = `ferridriver-wdio-${++sessionCounter}`;
    return this.sessionId;
  }

  // ── custom commands ───────────────────────────────────────────────────

  addCommand(name: string, fn: (...args: never[]) => unknown, elementScope = false): void {
    const target = (elementScope ? WdioElement.prototype : this) as unknown as Record<string, unknown>;
    target[name] = function (this: unknown, ...args: never[]) {
      return fn.apply(this, args);
    };
  }

  overwriteCommand(name: string, fn: (orig: AnyFn, ...args: never[]) => unknown, elementScope = false): void {
    const target = (elementScope ? WdioElement.prototype : this) as unknown as Record<string, AnyFn>;
    const original = target[name];
    if (typeof original !== 'function') throw new Error(`overwriteCommand: no command "${name}" to overwrite`);
    target[name] = function (this: unknown, ...args: never[]) {
      return fn.call(this, original.bind(this) as AnyFn, ...args);
    };
  }
}

export const browser = new WdioBrowser();

export function $(selector: Selector | ((...a: never[]) => unknown)): WdioElement {
  return browser.$(selector);
}

export function $$(selector: string | ((...a: never[]) => unknown)): ElementArray {
  return browser.$$(selector);
}
