// The shapes WebdriverIO 7's commands take and return, under the names
// webdriverio and @wdio/protocols give them where they have one.

import type { BrowserContext, Page } from '@ferridriver/test';

export interface Point {
  x: number;
  y: number;
}

export interface Size {
  width: number;
  height: number;
}

/** `getElementRect`, `getWindowRect`: a position and a size. */
export interface RectReturn extends Point, Size {}

/** `browser.setTimeout` / `getTimeouts`, in milliseconds. */
export interface Timeouts {
  implicit: number;
  pageLoad: number;
  script: number;
}

export interface NewWindowOptions {
  windowName?: string;
  windowFeatures?: string;
}

export type ButtonName = 'left' | 'middle' | 'right';

/** `element.click(options)`: offsets from the element's centre. */
export interface ClickOptions {
  button?: ButtonName | 0 | 1 | 2;
  x?: number;
  y?: number;
  skipRelease?: boolean;
}

/** `element.moveTo(options)`: offsets from the element's top-left corner. */
export interface MoveToOptions {
  xOffset?: number;
  yOffset?: number;
}

export interface DragAndDropOptions {
  duration?: number;
}

/** What `dragAndDrop` drops on: an element, or an offset from the source's centre. */
export type DragTarget = Point;

export interface TimeoutOption {
  timeout?: number;
}

/** What the shim needs from a scenario's World to drive it. */
export interface ScenarioBinding {
  context: BrowserContext;
  page: Page;
}

/** WebDriver's Element Click verdict for one element. */
export type ClickVerdict = Point | ClickRefusal;

export interface ClickRefusal {
  error: 'not interactable' | 'intercepted';
  /** The element that would have received the click. */
  by?: string;
}

/** One in-page probe's answer. */
export type ProbeAnswer<R> = ProbeNotInstalled | ProbeNotFound | ProbeFound<R>;

export interface ProbeNotInstalled {
  install: true;
}

export interface ProbeNotFound {
  found: false;
}

export interface ProbeFound<R> {
  found: true;
  value: R;
}

/** A `$$` result, which remembers how it was found so a matcher can look again. */
export interface ElementArrayOrigin {
  selector?: string;
}

/** `cucumberOpts` from a WebdriverIO config, as far as the shim reads it. */
export interface CucumberOpts {
  timeout?: number;
}

/** The suite's `wdio.conf`, carried in as `worldParameters.wdio`. */
export interface WorldParameters {
  wdio?: Record<string, unknown>;
}

/**
 * Commands a package adds with `browser.addCommand`, declared by merging
 * into this interface, as WebdriverIO's own `WebdriverIO.Browser` is
 * extended:
 *
 * ```ts
 * declare module 'ferridriver-wdio' {
 *   interface CustomCommands {
 *     acmeLogin(user: string): Promise<void>;
 *   }
 * }
 * ```
 */
export interface CustomCommands {}
