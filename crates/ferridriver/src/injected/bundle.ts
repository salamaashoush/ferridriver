/** Bundling shared by every crate that injects scripts into pages. */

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

// The entry points sit beside the script that names them, wherever it is run from.
process.chdir(dirname(Bun.main));
mkdirSync('./dist', { recursive: true });

export async function build(entrypoint: string, outfile: string, wrap: (source: string) => string) {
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
