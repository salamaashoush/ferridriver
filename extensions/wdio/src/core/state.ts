// The one place that knows which page, frame and context WebdriverIO's
// `browser` is pointed at. The BDD host binds it per scenario; every command
// resolves against it at call time, so page objects that captured `browser`
// or `$` when their module loaded keep working across scenarios.

import type { BrowserContext, Frame, Page } from '@ferridriver/test';

import type { ScenarioBinding } from './types';

export interface WdioConfig {
  baseUrl?: string;
  waitforTimeout: number;
  waitforInterval: number;
  [key: string]: unknown;
}

/** WebdriverIO 7's defaults for the options the shim reads. */
export const config: WdioConfig = {
  waitforTimeout: 3000,
  waitforInterval: 500,
};

interface Binding {
  context: BrowserContext;
  page: Page | null;
  frames: Frame[];
  world: unknown;
}

let binding: Binding | null = null;

const handles = new WeakMap<Page, string>();
let nextHandle = 1;

export function handleOf(page: Page): string {
  let id = handles.get(page);
  if (id === undefined) {
    id = `window-${nextHandle++}`;
    handles.set(page, id);
  }
  return id;
}

export function bind(world: ScenarioBinding): void {
  binding = { context: world.context, page: world.page, frames: [], world };
}

export function unbind(): void {
  binding = null;
}

export function bound(): Binding {
  if (!binding) {
    throw new Error(
      'WebdriverIO command called outside a scenario: `browser` is bound to a page only while a scenario runs',
    );
  }
  return binding;
}

export function world(): unknown {
  return bound().world;
}

export function context(): BrowserContext {
  return bound().context;
}

export function currentPage(): Page {
  const b = bound();
  if (!b.page || b.page.isClosed()) {
    throw new Error('no such window: the current window was closed; switch to another with switchToWindow');
  }
  return b.page;
}

export function setPage(page: Page): void {
  const b = bound();
  b.page = page;
  b.frames = [];
}

export function clearPage(): void {
  bound().page = null;
}

/** The browsing context commands act on: the innermost switched-to frame, or the page. */
export function currentRoot(): Page | Frame {
  const b = bound();
  const top = b.frames[b.frames.length - 1];
  return top ?? currentPage();
}

export function currentFrame(): Frame {
  const b = bound();
  return b.frames[b.frames.length - 1] ?? currentPage().mainFrame();
}

export function pushFrame(frame: Frame): void {
  bound().frames.push(frame);
}

export function popFrame(): void {
  bound().frames.pop();
}

export function resetFrames(): void {
  bound().frames = [];
}

export function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export interface WaitOptions {
  timeout?: number;
  interval?: number;
  timeoutMsg?: string;
}

/**
 * webdriverio's `waitUntil`: poll until the condition is truthy. A condition
 * that throws is retried like a falsy one, and its last error is reported.
 */
export async function waitUntil<T>(
  condition: () => T | Promise<T>,
  options: WaitOptions = {},
): Promise<T> {
  const timeout = options.timeout ?? config.waitforTimeout;
  const interval = options.interval ?? config.waitforInterval;
  const deadline = Date.now() + timeout;
  let lastError: unknown;
  for (;;) {
    try {
      const value = await condition();
      if (value) return value;
      lastError = undefined;
    } catch (e) {
      lastError = e;
    }
    if (Date.now() >= deadline) break;
    await sleep(Math.min(interval, Math.max(0, deadline - Date.now())));
  }
  if (options.timeoutMsg) throw new Error(options.timeoutMsg);
  if (lastError instanceof Error) {
    throw new Error(`waitUntil condition failed with the following reason: ${lastError.message}`);
  }
  throw new Error(`waitUntil condition timed out after ${timeout}ms`);
}
