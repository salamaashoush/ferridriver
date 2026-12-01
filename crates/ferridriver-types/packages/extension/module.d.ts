// The `ferridriver` module an extension imports its contribution points
// from. Each is also a global (`index.d.ts`), the same function under both.
//
// A declaration-only script, not a module, so `declare module` declares the
// specifier rather than augmenting one.

/// <reference path="./index.d.ts" />

declare module 'ferridriver' {
  export const defineTool: typeof globalThis.defineTool;
  export const defineFixtures: typeof globalThis.defineFixtures;
  export const defineDefaults: typeof globalThis.defineDefaults;
  export const tools: typeof globalThis.tools;
  export const host: typeof globalThis.ferridriver.host;
}
