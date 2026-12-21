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

import { mkdirSync, readFileSync } from 'fs';
import { resolve as resolvePath, dirname } from 'path';
import type { BunPlugin } from 'bun';

const inlineCssPlugin: BunPlugin = {
  name: 'inline-css',
  setup(builder) {
    builder.onResolve({ filter: /\.css\?inline$/ }, args => {
      const cleanPath = args.path.replace(/\?inline$/, '');
      const absolute = cleanPath.startsWith('.')
        ? resolvePath(dirname(args.importer), cleanPath)
        : cleanPath;
      return { path: absolute, namespace: 'inline-css' };
    });
    builder.onLoad({ filter: /\.css$/, namespace: 'inline-css' }, args => {
      const css = readFileSync(args.path, 'utf8');
      return { contents: `export default ${JSON.stringify(css)};`, loader: 'js' };
    });
  },
};

mkdirSync('./dist', { recursive: true });

async function build(entrypoint: string, outfile: string, wrap: (source: string) => string) {
  const result = await Bun.build({
    entrypoints: [entrypoint],
    target: 'browser',
    // Everything bun has: `minify: true` is this triple today, spelled
    // out so a future default change cannot quietly cost us bundle size.
    // The engine bundle is injected into every document, so its size is
    // per-document wire cost, not just binary size.
    minify: { whitespace: true, identifiers: true, syntax: true },
    format: 'iife',
    sourcemap: 'none',
    drop: ['debugger'],
    plugins: [inlineCssPlugin],
  });

  if (!result.success) {
    console.error(`Build failed for ${entrypoint}:`);
    for (const log of result.logs) {
      console.error(log);
    }
    process.exit(1);
  }

  const output = await result.outputs[0].text();
  const wrapped = wrap(output);
  await Bun.write(outfile, wrapped);

  const size = new Blob([wrapped]).size;
  console.log(`Built ${outfile} (${(size / 1024).toFixed(1)} KB)`);
}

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
await build('./annotateHudEntry.ts', './dist/annotate-hud.min.js', output => output);
