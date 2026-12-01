// Binds WebdriverIO's `browser` to each scenario's page and installs the
// globals a WebdriverIO suite expects without importing them.

import { mkdirSync } from 'node:fs';
import path from 'node:path';

import { type BrowserContext, type Download, type Page, selectors } from '@ferridriver/test';
import { Before, After, setDefaultTimeout } from '@cucumber/cucumber';
import { defineDefaults } from 'ferridriver';
import { $, $$, bind, browser, config, expect, unbind } from 'ferridriver-wdio';

import { QUERY_SELECTOR_ENGINE, querySelectorEngine } from './core/selector';
import type { CucumberOpts, WorldParameters } from './core/types';

// A WebdriverIO suite brings its whole step library; a built-in step that
// also matches one of its lines would be an Ambiguous failure it cannot fix.
// And WebdriverIO runs each spec file in a worker of its own, so a page
// object's module state starts fresh per feature file.
defineDefaults({ test: { builtinSteps: false, isolate: "feature" } });

// Before any page loads, so every document the suite opens carries it.
await selectors.register(QUERY_SELECTOR_ENGINE, querySelectorEngine);

/** The scenario's World, as far as binding WebdriverIO to it reads it. */
type ScenarioWorld = FerriWorld & {
  page: Page;
  context: BrowserContext;
  baseURL?: string;
  parameters: WorldParameters;
};

const globals = { browser, driver: browser, $, $$, expect };

function installGlobals(): void {
  Object.assign(globalThis, globals);
}

installGlobals();

let configured = false;

/**
 * Chrome's `download.default_directory` preference, which a WebdriverIO
 * config sets so steps can read a download back from disk: every download
 * lands there under the name the browser suggests.
 */
const watchedContexts = new WeakSet<BrowserContext>();

function saveDownloadsTo(context: BrowserContext, dir: string): void {
  if (watchedContexts.has(context)) return;
  watchedContexts.add(context);
  const target = path.resolve(dir);
  mkdirSync(target, { recursive: true });
  const watch = (page: Page) =>
    page.on('download', (download: Download) => {
      const file = path.join(target, download.suggestedFilename());
      download.saveAs(file).catch((e: unknown) => console.error(`ferridriver-wdio: could not save download to ${file}: ${String(e)}`));
    });
  for (const page of context.pages()) watch(page);
  context.on('page', watch);
}

Before(function (this: ScenarioWorld) {
  if (!configured) {
    configured = true;
    if (config.baseUrl === undefined && this.baseURL) config.baseUrl = this.baseURL;
    Object.assign(config, this.parameters?.wdio ?? {});
    // WebdriverIO's cucumber framework times steps by `cucumberOpts.timeout`,
    // 60s unless the config says otherwise, not cucumber-js's own 5s.
    const cucumberOpts = config.cucumberOpts as CucumberOpts | undefined;
    setDefaultTimeout(cucumberOpts?.timeout ?? 60_000);
  }
  bind(this);
  if (typeof config.downloadsDir === 'string') saveDownloadsTo(this.context, config.downloadsDir);
  installGlobals();
});

After(function () {
  unbind();
});
