#!/usr/bin/env bun
/**
 * Bundle the injected script into a single minified IIFE for browser injection.
 * Output: dist/engine.min.js
 *
 * `inlineCssPlugin` resolves Playwright-style `'./foo.css?inline'`
 * imports as default-exported strings of the file's contents (matches
 * Vite's `?inline` semantics). This lets us keep Playwright's injected/*
 * sources verbatim — `highlight.ts` has `import css from
 * './highlight.css?inline'` and we don't have to rewrite that to a
 * separate `highlightCss.ts` shim.
 */

import { build } from './bundle';

await build('./index.ts', './dist/engine.min.js', output => `(function(){if(window.__fd instanceof Object)return;${output}})()`);
await build('./recorderSupport.ts', './dist/recorder-support.min.js', output => output);
await build('./mcpSupport.ts', './dist/mcp-support.min.js', output => output);
await build('./axSupport.ts', './dist/ax-support.min.js', output => output);
await build('./webSocketMockEntry.ts', './dist/websocket-mock.min.js', output => output);
await build('./clockEntry.ts', './dist/clock.min.js', output => output);
await build('./webAuthnEntry.ts', './dist/webauthn.min.js', output => output);
await build('./ariaSupport.ts', './dist/aria-support.min.js', output => output);
// An expression: the caller needs the class, and a page must not find it
// on its globals afterwards.
await build('./storageEntry.ts', './dist/storage.min.js', output => `(function(){var __fdStorageScript;${output};return __fdStorageScript})()`);

await build('./utilityScriptEntry.ts', './dist/utility-script.min.js', output => output);
