// Type declarations for `playwright-bdd` v7/v8 as served natively by
// `ferridriver bdd` — materialized into `node_modules/playwright-bdd`
// by `ferridriver ext types` so `import { createBdd } from 'playwright-bdd'`
// typechecks without installing `playwright-bdd`.

import type { TestFixtures, TestInfo, TestType, WorkerInfo, test as baseTest } from '@ferridriver/test';

export declare const test: TestType<TestFixtures & BddBuiltInFixtures, Record<string, never>>;

export interface BddStepInfo {
  readonly title: string;
}

export interface BddBuiltInFixtures<TFixtures = TestFixtures, TWorkerFixtures = object> {
  readonly $tags: readonly string[];
  readonly $testInfo: TestInfo;
  readonly $step: BddStepInfo;
  readonly $uri: string;
  readonly $test: TestType<TFixtures, TWorkerFixtures>;
  readonly $workerInfo: WorkerInfo;
}

export type BddWorld<TFixtures = TestFixtures, TWorkerFixtures = object> = TFixtures &
  TWorkerFixtures &
  BddBuiltInFixtures<TFixtures, TWorkerFixtures>;

export type BddWorkerFixtures<TWorkerFixtures = object> = TWorkerFixtures &
  Pick<TestFixtures, 'browser' | 'browserName'> &
  Pick<BddBuiltInFixtures, '$workerInfo'>;

export interface StepOptions {
  timeout?: number;
  wrapperOptions?: Record<string, unknown>;
}

export interface HookOptions extends StepOptions {
  name?: string;
  tags?: string;
  order?: number;
}

export type TestStepResultStatus =
  | 'UNKNOWN'
  | 'PASSED'
  | 'SKIPPED'
  | 'PENDING'
  | 'UNDEFINED'
  | 'AMBIGUOUS'
  | 'FAILED';

export interface PickleTag {
  name: string;
  astNodeId?: string;
}

export interface PickleStepArgument {
  docString?: {
    content: string;
    mediaType?: string;
    delimiter?: string;
  };
  dataTable?: {
    rows: {
      cells: {
        value: string;
      }[];
    }[];
  };
}

export interface PickleStep {
  id: string;
  text: string;
  type?: 'Context' | 'Action' | 'Outcome' | 'Unknown';
  argument?: PickleStepArgument;
  astNodeIds: string[];
}

export interface Pickle {
  id?: string;
  name: string;
  uri: string;
  language?: string;
  steps?: PickleStep[];
  tags: PickleTag[];
  astNodeIds?: string[];
}

export interface GherkinDocument {
  uri?: string;
  feature?: {
    name: string;
    description?: string;
    keyword?: string;
    language?: string;
    tags?: { name: string }[];
    location?: { line: number; column?: number };
  };
  comments?: {
    text: string;
    location: { line: number; column?: number };
  }[];
}

export interface TestCaseResult {
  status: TestStepResultStatus;
  duration?: { seconds: number; nanos: number };
  message?: string;
  exception?: {
    type: string;
    message?: string;
    stackTrace?: string;
  };
}

export interface HookInfo {
  gherkinDocument: GherkinDocument;
  pickle: Pickle;
  result?: TestCaseResult;
  willBeRetried?: boolean;
  testCaseStartedId: string;
}

export interface StepHookInfo {
  gherkinDocument: GherkinDocument;
  pickle: Pickle;
  pickleStep: PickleStep;
  result?: TestCaseResult;
  testCaseStartedId: string;
  testStepId: string;
}

export type BddStepBody<TFixtures = TestFixtures, TWorkerFixtures = object, TWorld = any> = (
  this: TWorld,
  fixtures: BddWorld<TFixtures, TWorkerFixtures>,
  ...args: any[]
) => unknown | Promise<unknown>;

export interface BddStepRegistrar<TFixtures = TestFixtures, TWorkerFixtures = object, TWorld = any> {
  (pattern: string | RegExp, body: BddStepBody<TFixtures, TWorkerFixtures, TWorld>): void;
  (pattern: string | RegExp, options: StepOptions, body: BddStepBody<TFixtures, TWorkerFixtures, TWorld>): void;
}

export type BddHookBody<TFixtures = TestFixtures, TWorkerFixtures = object, TInfo = HookInfo, TWorld = any> = (
  this: TWorld,
  fixtures: BddWorld<TFixtures, TWorkerFixtures> & TInfo,
  info: TInfo
) => unknown | Promise<unknown>;

export interface BddHookRegistrar<TFixtures = TestFixtures, TWorkerFixtures = object, TInfo = HookInfo, TWorld = any> {
  (body: BddHookBody<TFixtures, TWorkerFixtures, TInfo, TWorld>): void;
  (tagsOrOptions: string | HookOptions, body: BddHookBody<TFixtures, TWorkerFixtures, TInfo, TWorld>): void;
}

export type BddWorkerHookBody<TWorkerFixtures = object, TWorld = any> = (
  this: TWorld,
  fixtures: BddWorkerFixtures<TWorkerFixtures>
) => unknown | Promise<unknown>;

export interface BddWorkerHookRegistrar<TWorkerFixtures = object, TWorld = any> {
  (body: BddWorkerHookBody<TWorkerFixtures, TWorld>): void;
  (tagsOrOptions: string | HookOptions, body: BddWorkerHookBody<TWorkerFixtures, TWorld>): void;
}

export interface BddFixtures<TFixtures = TestFixtures, TWorkerFixtures = object, TWorld = any> {
  Given: BddStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
  When: BddStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
  Then: BddStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
  Step: BddStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
  defineStep: BddStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
  And: BddStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
  But: BddStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
  Before: BddHookRegistrar<TFixtures, TWorkerFixtures, HookInfo, TWorld>;
  After: BddHookRegistrar<TFixtures, TWorkerFixtures, HookInfo, TWorld>;
  BeforeScenario: BddHookRegistrar<TFixtures, TWorkerFixtures, HookInfo, TWorld>;
  AfterScenario: BddHookRegistrar<TFixtures, TWorkerFixtures, HookInfo, TWorld>;
  BeforeAll: BddWorkerHookRegistrar<TWorkerFixtures, TWorld>;
  AfterAll: BddWorkerHookRegistrar<TWorkerFixtures, TWorld>;
  BeforeWorker: BddWorkerHookRegistrar<TWorkerFixtures, TWorld>;
  AfterWorker: BddWorkerHookRegistrar<TWorkerFixtures, TWorld>;
  BeforeStep: BddHookRegistrar<TFixtures, TWorkerFixtures, StepHookInfo, TWorld>;
  AfterStep: BddHookRegistrar<TFixtures, TWorkerFixtures, StepHookInfo, TWorld>;
}

export type BddWorldStepBody<TWorld> = (this: TWorld, ...args: any[]) => unknown | Promise<unknown>;

export interface BddWorldStepRegistrar<TWorld> {
  (pattern: string | RegExp, body: BddWorldStepBody<TWorld>): void;
  (pattern: string | RegExp, options: StepOptions, body: BddWorldStepBody<TWorld>): void;
}

export type BddWorldHookBody<TWorld, TInfo> = (this: TWorld, info: TInfo) => unknown | Promise<unknown>;

export interface BddWorldHookRegistrar<TWorld, TInfo> {
  (body: BddWorldHookBody<TWorld, TInfo>): void;
  (tagsOrOptions: string | HookOptions, body: BddWorldHookBody<TWorld, TInfo>): void;
}

export interface BddWorldFixtures<TWorld, TWorkerFixtures = object> {
  Given: BddWorldStepRegistrar<TWorld>;
  When: BddWorldStepRegistrar<TWorld>;
  Then: BddWorldStepRegistrar<TWorld>;
  Step: BddWorldStepRegistrar<TWorld>;
  defineStep: BddWorldStepRegistrar<TWorld>;
  And: BddWorldStepRegistrar<TWorld>;
  But: BddWorldStepRegistrar<TWorld>;
  Before: BddWorldHookRegistrar<TWorld, HookInfo>;
  After: BddWorldHookRegistrar<TWorld, HookInfo>;
  BeforeScenario: BddWorldHookRegistrar<TWorld, HookInfo>;
  AfterScenario: BddWorldHookRegistrar<TWorld, HookInfo>;
  BeforeAll: BddWorkerHookRegistrar<TWorkerFixtures, TWorld>;
  AfterAll: BddWorkerHookRegistrar<TWorkerFixtures, TWorld>;
  BeforeWorker: BddWorkerHookRegistrar<TWorkerFixtures, TWorld>;
  AfterWorker: BddWorkerHookRegistrar<TWorkerFixtures, TWorld>;
  BeforeStep: BddWorldHookRegistrar<TWorld, StepHookInfo>;
  AfterStep: BddWorldHookRegistrar<TWorld, StepHookInfo>;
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

export class DataTable {
  constructor(rows: string[][]);
  raw(): string[][];
  rows(): string[][];
  hashes(): Record<string, string>[];
  rowsHash(): Record<string, string>;
  transpose(): DataTable;
}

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

export interface ParameterTypeDefinition<T = unknown> {
  name: string;
  regexp: RegExp | string | ReadonlyArray<RegExp | string>;
  transformer?: (...matches: string[]) => T;
  useForSnippets?: boolean;
  preferForRegexpMatch?: boolean;
}

/** Register a custom Cucumber expression parameter type (`{name}`). */
export function defineParameterType<T = unknown>(definition: ParameterTypeDefinition<T>): void;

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
