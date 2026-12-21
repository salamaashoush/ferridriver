import { installAnnotateHud, type AnnotateConfig } from './annotateHud';

const cfg: AnnotateConfig | undefined = globalThis.__fdAnnotateConfig;
delete globalThis.__fdAnnotateConfig;

if (cfg && typeof cfg.tagName === 'string' && typeof cfg.nonce === 'string') {
  if (globalThis.__fdAnnotateCtrl) {
    globalThis.__fdAnnotateCtrl.reconfigure(cfg);
  } else {
    globalThis.__fdAnnotateCtrl = installAnnotateHud(cfg);
  }
}
