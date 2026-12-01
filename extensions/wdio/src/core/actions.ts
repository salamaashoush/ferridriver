// W3C WebDriver input actions (https://w3c.github.io/webdriver/#actions)
// lowered onto Playwright's mouse and keyboard. Sources advance one tick at a
// time, as the spec dispatches them, so a key held in one source modifies a
// pointer event in another (modifier-click).

import type { Page } from '@ferridriver/test';

import { isModifier, keySequence, NULL_KEY, playwrightKey } from './keys';
import { currentPage, sleep } from './state';

export type { Point } from './types';
import type { ButtonName, Point } from './types';

interface InputState {
  pointer: Point;
  buttons: Set<number>;
  keys: Set<string>;
}

const states = new WeakMap<Page, InputState>();

function state(page: Page): InputState {
  let s = states.get(page);
  if (!s) {
    s = { pointer: { x: 0, y: 0 }, buttons: new Set(), keys: new Set() };
    states.set(page, s);
  }
  return s;
}

const BUTTONS = ['left', 'middle', 'right'] as const;

export function buttonName(button: unknown): ButtonName {
  if (button === 'left' || button === 'middle' || button === 'right') return button;
  const name = BUTTONS[Number(button ?? 0)];
  if (!name) throw new Error(`Button type not supported: ${String(button)}`);
  return name;
}

/** Something that can say where its centre is, in main-frame viewport coordinates. */
export interface CenterSource {
  center(): Promise<Point>;
}

function isCenterSource(v: unknown): v is CenterSource {
  return typeof v === 'object' && v !== null && typeof (v as CenterSource).center === 'function';
}

export async function movePointer(page: Page, to: Point, duration = 0): Promise<void> {
  const s = state(page);
  const steps = Math.max(1, Math.round(duration / 16));
  await page.mouse.move(to.x, to.y, { steps });
  s.pointer = { x: to.x, y: to.y };
}

export async function pointerDown(page: Page, button: unknown): Promise<void> {
  const name = buttonName(button);
  await page.mouse.down({ button: name });
  state(page).buttons.add(BUTTONS.indexOf(name));
}

export async function pointerUp(page: Page, button: unknown): Promise<void> {
  const name = buttonName(button);
  await page.mouse.up({ button: name });
  state(page).buttons.delete(BUTTONS.indexOf(name));
}

export async function keyDown(page: Page, value: string): Promise<void> {
  const s = state(page);
  if (value === NULL_KEY) {
    for (const k of [...s.keys]) await keyUp(page, k);
    return;
  }
  const key = playwrightKey(value);
  await page.keyboard.down(key);
  s.keys.add(value);
}

export async function keyUp(page: Page, value: string): Promise<void> {
  if (value === NULL_KEY) return;
  await page.keyboard.up(playwrightKey(value));
  state(page).keys.delete(value);
}

/** webdriverio's `browser.keys`: every key down in order, then every key up in the same order. */
export async function pressKeys(value: string | readonly string[]): Promise<void> {
  const page = currentPage();
  const sequence = keySequence(value);
  for (const k of sequence) await keyDown(page, k);
  for (const k of sequence) await keyUp(page, k);
}

/**
 * WebDriver's Element Send Keys after focus: printable characters type, a
 * modifier toggles and stays held until NULL or the end of the sequence.
 */
export async function sendKeys(page: Page, value: unknown): Promise<void> {
  const parts = Array.isArray(value) ? value.map(String) : [String(value)];
  const held = new Set<string>();
  // Consecutive printable characters type in one call: the same key events,
  // one round trip instead of one per character.
  let run = '';
  const flush = async () => {
    if (run) await page.keyboard.type(run);
    run = '';
  };
  for (const part of parts) {
    for (const k of keySequence(part)) {
      const printable = playwrightKey(k);
      if (printable.length === 1 && held.size === 0 && k !== NULL_KEY) {
        run += printable;
        continue;
      }
      await flush();
      if (k === NULL_KEY) {
        for (const m of held) await page.keyboard.up(m);
        held.clear();
        continue;
      }
      const key = playwrightKey(k);
      if (isModifier(key)) {
        if (held.has(key)) {
          await page.keyboard.up(key);
          held.delete(key);
        } else {
          await page.keyboard.down(key);
          held.add(key);
        }
      } else {
        await page.keyboard.press(key === 'Space' ? ' ' : key);
      }
    }
  }
  await flush();
  for (const m of held) await page.keyboard.up(m);
}

interface Action {
  type: string;
  duration?: number;
  value?: string;
  button?: number;
  x?: number;
  y?: number;
  deltaX?: number;
  deltaY?: number;
  origin?: unknown;
}

interface Source {
  type: 'key' | 'pointer' | 'wheel' | 'none';
  id?: string;
  actions: Action[];
}

async function resolveOrigin(page: Page, origin: unknown, x: number, y: number): Promise<Point> {
  if (origin === undefined || origin === 'viewport') return { x, y };
  if (origin === 'pointer') {
    const p = state(page).pointer;
    return { x: p.x + x, y: p.y + y };
  }
  if (isCenterSource(origin)) {
    const c = await origin.center();
    return { x: c.x + x, y: c.y + y };
  }
  throw new Error(`invalid pointerMove origin: ${JSON.stringify(origin)}`);
}

async function dispatch(page: Page, source: Source, action: Action): Promise<number> {
  const duration = Number(action.duration ?? 0);
  switch (action.type) {
    case 'pause':
      return duration;
    case 'keyDown':
      await keyDown(page, String(action.value));
      return 0;
    case 'keyUp':
      await keyUp(page, String(action.value));
      return 0;
    case 'pointerDown':
      await pointerDown(page, action.button ?? 0);
      return 0;
    case 'pointerUp':
      await pointerUp(page, action.button ?? 0);
      return 0;
    case 'pointerMove': {
      const to = await resolveOrigin(page, action.origin, Number(action.x ?? 0), Number(action.y ?? 0));
      await movePointer(page, { x: Math.floor(to.x), y: Math.floor(to.y) }, duration);
      return 0;
    }
    case 'pointerCancel':
      return 0;
    case 'scroll': {
      const at = await resolveOrigin(page, action.origin, Number(action.x ?? 0), Number(action.y ?? 0));
      await movePointer(page, at);
      await page.mouse.wheel(Number(action.deltaX ?? 0), Number(action.deltaY ?? 0));
      return duration;
    }
    default:
      throw new Error(`unsupported ${source.type} action "${action.type}"`);
  }
}

export async function performActions(sources: readonly Source[]): Promise<void> {
  const page = currentPage();
  const ticks = Math.max(0, ...sources.map((s) => s.actions.length));
  for (let tick = 0; tick < ticks; tick += 1) {
    let wait = 0;
    for (const source of sources) {
      const action = source.actions[tick];
      if (action) wait = Math.max(wait, await dispatch(page, source, action));
    }
    if (wait > 0) await sleep(wait);
  }
}

/** WebDriver's Release Actions: lift every key and button this page's actions still hold. */
export async function releaseActions(): Promise<void> {
  const page = currentPage();
  const s = state(page);
  for (const k of [...s.keys].reverse()) await keyUp(page, k);
  for (const b of [...s.buttons]) await pointerUp(page, b);
}
