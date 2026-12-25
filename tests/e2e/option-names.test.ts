// An enumerated option set to a value it does not have is refused in
// Playwright's words (`tests/page/page-goto.spec.ts`,
// `page-wait-for-load-state.spec.ts`, `page-emulate-media.spec.ts`).

import { test, describe, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

type Loose = (...args: unknown[]) => Promise<unknown>;

const LOAD_STATES = '(load|domcontentloaded|networkidle|commit)';

const refused: [string, (page: Page) => Promise<unknown>, string][] = [
  ['goto waitUntil', page => (page.goto as Loose)('/fx/landed', { waitUntil: 'loading' }), `waitUntil: expected one of ${LOAD_STATES}`],
  ['reload waitUntil', page => (page.reload as Loose)({ waitUntil: 'loading' }), `waitUntil: expected one of ${LOAD_STATES}`],
  ['setContent waitUntil', page => (page.setContent as Loose)('<p>hi</p>', { waitUntil: 'loading' }), `waitUntil: expected one of ${LOAD_STATES}`],
  ['waitForURL waitUntil', page => (page.waitForURL as Loose)('**', { waitUntil: 'loading' }), `waitUntil: expected one of ${LOAD_STATES}`],
  ['waitForNavigation waitUntil', page => (page.waitForNavigation as Loose)({ waitUntil: 'loading', timeout: 1000 }), `waitUntil: expected one of ${LOAD_STATES}`],
  ['waitForLoadState state', page => (page.waitForLoadState as Loose)('loading'), `state: expected one of ${LOAD_STATES}`],
  ['waitForSelector state', page => (page.waitForSelector as Loose)('body', { state: 'visibly' }), 'state: expected one of (attached|detached|visible|hidden)'],
  ['locator.waitFor state', page => (page.locator('body').waitFor as Loose)({ state: 'visibly' }), 'state: expected one of (attached|detached|visible|hidden)'],
  ['click button', page => (page.locator('body').click as Loose)({ button: 'rightly' }), 'button: expected one of (left|right|middle)'],
  ['mouse.down button', page => (page.mouse.down as Loose)({ button: 'rightly' }), 'button: expected one of (left|right|middle)'],
  ['mouse.up button', page => (page.mouse.up as Loose)({ button: 'rightly' }), 'button: expected one of (left|right|middle)'],
  ['mouse.click button', page => (page.mouse.click as Loose)(1, 1, { button: 'rightly' }), 'button: expected one of (left|right|middle)'],
  ['mouse.dblclick button', page => (page.mouse.dblclick as Loose)(1, 1, { button: 'rightly' }), 'button: expected one of (left|right|middle)'],
  ['screenshot type', page => (page.screenshot as Loose)({ type: 'jpg' }), 'type: expected one of (png|jpeg|webp)'],
  ['screenshot animations', page => (page.screenshot as Loose)({ animations: 'off' }), 'animations: expected one of (disabled|allow)'],
  ['screenshot caret', page => (page.screenshot as Loose)({ caret: 'show' }), 'caret: expected one of (hide|initial)'],
  ['screenshot scale', page => (page.screenshot as Loose)({ scale: 'csss' }), 'scale: expected one of (css|device)'],
  ['locator.screenshot type', page => (page.locator('body').screenshot as Loose)({ type: 'jpg' }), 'type: expected one of (png|jpeg|webp)'],
  ['emulateMedia media', page => (page.emulateMedia as Loose)({ media: 'bad' }), 'media: expected one of (screen|print|no-override)'],
  ['emulateMedia colorScheme', page => (page.emulateMedia as Loose)({ colorScheme: 'bad' }), 'colorScheme: expected one of (dark|light|no-preference|no-override)'],
  ['emulateMedia reducedMotion', page => (page.emulateMedia as Loose)({ reducedMotion: 'bad' }), 'reducedMotion: expected one of (reduce|no-preference|no-override)'],
  ['emulateMedia forcedColors', page => (page.emulateMedia as Loose)({ forcedColors: 'bad' }), 'forcedColors: expected one of (active|none|no-override)'],
  ['emulateMedia contrast', page => (page.emulateMedia as Loose)({ contrast: 'bad' }), 'contrast: expected one of (no-preference|more|no-override)'],
];

describe('misspelt option values', () => {
  for (const [name, call, message] of refused) {
    test(`${name} is refused`, async ({ page }) => {
      await page.goto('/fx/landed');
      const error = await call(page).then(() => null, (e: Error) => e);
      expect(error?.message ?? 'nothing was refused').toContain(message);
    });
  }

  test('toHaveScreenshot animations is refused', async ({ page }) => {
    await page.goto('/fx/landed');
    const said = await (expect(page).toHaveScreenshot as Loose)('option-names.png', { animations: 'off', timeout: 2000 }).then(
      () => 'nothing was refused',
      (e: Error) => e.message,
    );
    expect(said).toContain('animations: expected one of (disabled|allow)');
  });

  for (const [option, message] of [
    ['colorScheme', 'colorScheme: expected one of (dark|light|no-preference|no-override)'],
    ['reducedMotion', 'reducedMotion: expected one of (reduce|no-preference|no-override)'],
    ['forcedColors', 'forcedColors: expected one of (active|none|no-override)'],
    ['contrast', 'contrast: expected one of (no-preference|more|no-override)'],
    ['serviceWorkers', 'serviceWorkers: expected one of (allow|block)'],
  ]) {
    test(`newContext ${option} is refused`, async ({ browser }) => {
      const made = await (browser.newContext as Loose)({ [option]: 'bad' }).then(
        async context => {
          await (context as { close(): Promise<void> }).close();
          return 'nothing was refused';
        },
        (e: Error) => e.message,
      );
      expect(made).toContain(message);
    });
  }
});
