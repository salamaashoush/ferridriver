import { dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

// The source patch keeps host builds in Cargo's workspace artifact directory.
const { buildProject } = await import(new URL('./src/api/build.ts', import.meta.resolve('@napi-rs/cli/package.json')));
const build = await buildProject({
  cwd: dirname(fileURLToPath(import.meta.url)),
  platform: true,
  hostTarget: !process.env.CARGO_BUILD_TARGET,
  cargoOptions: ['--locked', '--workspace', '--lib'],
});
await build.task;

// The loader says only that it found no binding, whatever the reason was.
const { default: { platform, arch, versions } } = await import('node:process');
const { readdirSync } = await import('node:fs');
const folder = dirname(fileURLToPath(import.meta.url));
const built = readdirSync(folder).filter(name => name.endsWith('.node'));
for (const name of built) {
  try {
    process.dlopen({ exports: {} }, `${folder}/${name}`);
  } catch (error) {
    console.error(`${name} does not load on ${platform}-${arch} (Bun ${versions.bun}): ${error.message}`);
    process.exit(1);
  }
}
if (built.length === 0) {
  console.error('the build left no .node file');
  process.exit(1);
}
