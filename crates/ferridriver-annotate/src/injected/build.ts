#!/usr/bin/env bun
/** Bundle the annotation HUD. Output: dist/annotate-hud.min.js */

import { build } from '../../../ferridriver/src/injected/bundle';

await build('./annotateHudEntry.ts', './dist/annotate-hud.min.js', output => output);
