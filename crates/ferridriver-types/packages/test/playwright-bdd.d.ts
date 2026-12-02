// The `playwright-bdd` v7/v8 module surface served by `ferridriver bdd`.
//
// A declaration-only script, not a module: the `declare module` block below
// declares the `playwright-bdd` specifier rather than augmenting a module
// that would have to exist already.

/// <reference path="./bdd.d.ts" />

declare module 'playwright-bdd' {
  import type { TestFixtures, TestType, test as baseTest } from '@ferridriver/test';

  /** Base Playwright test instance with built-in BDD fixtures (`$tags`, `$testInfo`, `$step`, `$uri`, `$test`, `$workerInfo`). */
  export const test: TestType<TestFixtures & BddBuiltInFixtures, Record<string, never>>;

  export type BddStepInfo = globalThis.BddStepInfo;
  export type BddBuiltInFixtures<TFixtures = TestFixtures, TWorkerFixtures = object> =
    globalThis.BddBuiltInFixtures<TFixtures, TWorkerFixtures>;
  export type BddWorld<TFixtures = TestFixtures, TWorkerFixtures = object> = globalThis.BddStepFixtures<
    TFixtures,
    TWorkerFixtures
  >;

  export type BddFixtures<TFixtures = TestFixtures, TWorkerFixtures = object, TWorld = any> =
    globalThis.BoundSteps<TFixtures, TWorkerFixtures, TWorld>;

  export type BddWorldStepBody<TWorld> = (this: TWorld, ...args: any[]) => unknown | Promise<unknown>;

  export interface BddWorldStepRegistrar<TWorld> {
    (pattern: string | RegExp, body: BddWorldStepBody<TWorld>): void;
    (pattern: string | RegExp, options: globalThis.StepOptions, body: BddWorldStepBody<TWorld>): void;
  }

  export type BddWorldHookBody<TWorld, TInfo> = (
    this: TWorld,
    info: TInfo
  ) => unknown | Promise<unknown>;

  export interface BddWorldHookRegistrar<TWorld, TInfo> {
    (body: BddWorldHookBody<TWorld, TInfo>): void;
    (tagsOrOptions: string | globalThis.HookOptions, body: BddWorldHookBody<TWorld, TInfo>): void;
  }

  /** Step and hook registrars bound to a custom `worldFixture` instance (`this: TWorld`). */
  export interface BddWorldFixtures<TWorld, TWorkerFixtures = object> {
    Given: BddWorldStepRegistrar<TWorld>;
    When: BddWorldStepRegistrar<TWorld>;
    Then: BddWorldStepRegistrar<TWorld>;
    Step: BddWorldStepRegistrar<TWorld>;
    defineStep: BddWorldStepRegistrar<TWorld>;
    And: BddWorldStepRegistrar<TWorld>;
    But: BddWorldStepRegistrar<TWorld>;
    Before: BddWorldHookRegistrar<TWorld, globalThis.HookInfo>;
    After: BddWorldHookRegistrar<TWorld, globalThis.HookInfo>;
    BeforeScenario: BddWorldHookRegistrar<TWorld, globalThis.HookInfo>;
    AfterScenario: BddWorldHookRegistrar<TWorld, globalThis.HookInfo>;
    BeforeAll: globalThis.BoundWorkerHookRegistrar<TWorkerFixtures, TWorld>;
    AfterAll: globalThis.BoundWorkerHookRegistrar<TWorkerFixtures, TWorld>;
    BeforeWorker: globalThis.BoundWorkerHookRegistrar<TWorkerFixtures, TWorld>;
    AfterWorker: globalThis.BoundWorkerHookRegistrar<TWorkerFixtures, TWorld>;
    BeforeStep: BddWorldHookRegistrar<TWorld, globalThis.StepHookInfo>;
    AfterStep: BddWorldHookRegistrar<TWorld, globalThis.StepHookInfo>;
  }

  type TestFixturesOf<T> = T extends TestType<infer F, any> ? F : TestFixtures;
  type WorkerFixturesOf<T> = T extends TestType<any, infer W> ? W : object;
  type AllFixturesOf<T> = TestFixturesOf<T> & WorkerFixturesOf<T>;

  export interface CreateBddOptions<TWorldFixture extends string = string> {
    worldFixture?: TWorldFixture;
  }

  export function createBdd<
    T extends TestType<any, any> = typeof baseTest,
    K extends keyof AllFixturesOf<T> & string = never,
  >(customTest: T, options: { worldFixture: K }): BddWorldFixtures<AllFixturesOf<T>[K], WorkerFixturesOf<T>>;
  export function createBdd<T extends TestType<any, any> = typeof baseTest>(
    customTest?: T,
    options?: { worldFixture?: undefined }
  ): BddFixtures<TestFixturesOf<T>, WorkerFixturesOf<T>>;

  export const DataTable: new (rows: string[][]) => globalThis.DataTable;
  export type DataTable = globalThis.DataTable;

  export type BddQuotes = 'single' | 'double' | 'backtick';
  export type BddMissingSteps = 'fail-on-gen' | 'fail-on-run' | 'skip-scenario';
  export type BddState = 'only' | 'skip' | 'fixme';

  export interface BddConfig {
    /** Glob pattern(s) for `.feature` files. */
    features?: string | string[];
    /** Glob pattern(s) for step definition files. */
    steps?: string | string[];
    /** Base directory for resolving feature paths and `$uri`. */
    featuresRoot?: string;
    /** Output directory for generated spec files (default: `.features-gen`). */
    outputDir?: string;
    /** Module path exporting the custom `test` instance used by steps. */
    importTestFrom?: string;
    /** Cucumber tag expression filtering scenarios. */
    tags?: string;
    /** Default Gherkin language (e.g. `'en'`, `'de'`, `'fr'`). */
    language?: string;
    /** Quote style used in generated test titles. */
    quotes?: BddQuotes;
    /** How missing step definitions are handled. */
    missingSteps?: BddMissingSteps;
    /** Enable verbose diagnostic output. */
    verbose?: boolean;
    /** Template for Scenario Outline Examples row titles. */
    examplesTitleFormat?: string;
    /** Skip filtered scenarios instead of omitting them. */
    skipSkipped?: boolean;
    /** Suppress selected playwright-bdd warnings. */
    disableWarnings?: {
      importTestFrom?: boolean;
    };
    /** Match step keywords (`Given`/`When`/`Then`) strictly. */
    matchKeywords?: boolean;
    /** Enrich Playwright reporter data with BDD metadata. */
    enrichReporterData?: boolean;
    /** AI fix prompt attachment settings (playwright-bdd v8). */
    aiFix?: {
      promptAttachment?: boolean;
    };
    /** Additional paths to scan for feature/step files. */
    paths?: string | string[];
    /** Additional step files to load (cucumber-js alias). */
    require?: string | string[];
    /** Parameters passed to scenario worlds. */
    worldParameters?: Record<string, unknown>;
    /** Project name when calling `defineBddConfig` per project. */
    name?: string;
    /** Default test state modifier applied to generated tests. */
    state?: BddState;
  }

  /** Configure `playwright-bdd` and return the generated `testDir` path. */
  export function defineBddConfig(config: BddConfig): string;

  export interface BddProjectConfig extends BddConfig {
    name?: string;
  }

  /** Configure a named `playwright-bdd` project and return `{ name, testDir }`. */
  export function defineBddProject(config: BddProjectConfig): { name?: string; testDir: string };

  /** Register a custom Cucumber expression parameter type (`{name}`). */
  export function defineParameterType<T = unknown>(definition: globalThis.ParameterTypeDefinition<T>): void;

  export type CucumberReporterType =
    | 'html'
    | 'json'
    | 'message'
    | 'junit'
    | 'progress-bar'
    | 'rerun'
    | 'usage'
    | (string & {});

  /** Build a Playwright reporter tuple for a Cucumber formatter. */
  export function cucumberReporter(
    type: CucumberReporterType,
    options?: Record<string, unknown>
  ): [string, Record<string, unknown>];
}
