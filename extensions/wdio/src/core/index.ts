// `ferridriver-wdio`: the one module instance every WebdriverIO specifier
// this package provides re-exports from, so `browser`, its bound page and its
// custom commands are shared by the suite, its page objects and other
// extensions alike.

import { createExpect } from './expect';

export { $, $$, browser, WdioBrowser } from './browser';
export { WdioElement } from './element';
export { Key, UNICODE_CHARACTERS } from './keys';
export { bind, config, unbind, waitUntil } from './state';
export { configure, getQueriesForElement, setupBrowser, within } from './testing-library';
export { setOptions } from './expect';
export type * from './types';

type BaseExpect = Parameters<typeof createExpect>[0];

interface RuntimeGlobals {
  expect: BaseExpect;
}

export const expect = createExpect((globalThis as unknown as RuntimeGlobals).expect);
