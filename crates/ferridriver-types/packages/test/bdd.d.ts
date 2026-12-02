// Cucumber step-definition surface of `ferridriver bdd`, as globals —
// the same shape cucumber-js has, plus `bindSteps(test)`, which binds
// the registrars to a `test.extend` chain so a step resolves fixtures
// from it.
//
// Loaded by `tests/tsconfig.json`; step files need no import.

import type {
  APIRequestContext,
  Browser,
  BrowserContext,
  BrowserName,
  Page,
  TestFixtures,
  TestInfo,
  TestType,
  WorkerInfo,
} from './index';

declare global {
  /** Options accepted by `world.attach(data, options)`. */
  interface AttachOptions {
    mediaType?: string;
    fileName?: string;
  }

  /**
   * Attach to the test result. A string attaches as `text/plain`
   * unless `mediaType` says otherwise, bytes as
   * `application/octet-stream`, anything else as JSON.
   */
  interface ICreateAttachment {
    (data: string | Uint8Array | ArrayBuffer | object, mediaType?: string): void | Promise<void>;
    (data: string | Uint8Array | ArrayBuffer | object, options?: AttachOptions): void | Promise<void>;
    (
      data: string | Uint8Array | ArrayBuffer | object,
      mediaTypeOrOptions?: string | AttachOptions
    ): void | Promise<void>;
  }

  /** Append a log entry to the scenario output. */
  type ICreateLog = (...args: unknown[]) => void;

  /** Attach an external link (URL + optional title) to the scenario report. */
  type ICreateLink = (url: string, title?: string) => void | Promise<void>;

  /** Metadata for the currently executing Gherkin step (`$step` fixture). */
  interface BddStepInfo {
    readonly title: string;
  }

  /** Built-in `$`-prefixed fixtures injected by `playwright-bdd` / `ferridriver bdd`. */
  interface BddBuiltInFixtures<TFixtures = TestFixtures, TWorkerFixtures = object> {
    /** Effective tags on the current scenario (feature + rule + scenario + examples). */
    readonly $tags: readonly string[];
    /** Playwright/ferridriver `TestInfo` for the current scenario. */
    readonly $testInfo: TestInfo;
    /** Metadata about the currently executing step. */
    readonly $step: BddStepInfo;
    /** Relative path to the `.feature` file. */
    readonly $uri: string;
    /** The `test` instance running this scenario. */
    readonly $test: TestType<TFixtures, TWorkerFixtures>;
    /** Worker metadata for the current worker. */
    readonly $workerInfo: WorkerInfo;
  }

  /**
   * The object every step and hook receives as its scenario World:
   * custom fixtures intersected with `CucumberWorld`.
   */
  type FerriWorld<TFixtures = object, ParametersType = Record<string, unknown>> = TFixtures &
    CucumberWorld<ParametersType>;

  /**
   * The built-in Cucumber World surface: all `TestFixtures`, all
   * `playwright-bdd` `$`-fixtures, and the Cucumber World methods.
   *
   * Intentionally carries no `[key: string]: unknown` index signature
   * so misspelled fixture names fail strict typechecking.
   */
  interface CucumberWorld<ParametersType = Record<string, unknown>>
    extends TestFixtures, BddBuiltInFixtures<TestFixtures> {
    page: Page;
    context: BrowserContext;
    request: APIRequestContext;
    browser: Browser;
    browserName: BrowserName;
    headless: boolean;
    isMobile: boolean;
    hasTouch: boolean;
    baseURL: string | undefined;
    testInfo: TestInfo;
    /** `--world-parameters` / `[test] worldParameters`. */
    parameters: ParametersType;
    attach: ICreateAttachment;
    log: ICreateLog;
    link: ICreateLink;
    /** Abort the step and report it skipped. */
    skip(): never;
  }

  interface DataTable {
    raw(): string[][];
    rows(): string[][];
    hashes(): Record<string, string>[];
    rowsHash(): Record<string, string>;
    transpose(): DataTable;
  }

  interface StepOptions {
    /** Per-step timeout in milliseconds; overrides `setDefaultTimeout`. */
    timeout?: number;
    /** Extra options forwarded to `setDefinitionFunctionWrapper`. */
    wrapperOptions?: Record<string, unknown>;
  }

  interface HookOptions extends StepOptions {
    /** Optional display name shown in reports and stack traces. */
    name?: string;
    /**
     * Cucumber tag expression: the hook runs only for scenarios it
     * matches (`'@smoke and not @slow'`).
     */
    tags?: string;
    /** Execution priority (lower runs earlier for Before, later for After). */
    order?: number;
  }

  /** Cucumber test step / test case result status. */
  type TestStepResultStatus =
    | 'UNKNOWN'
    | 'PASSED'
    | 'SKIPPED'
    | 'PENDING'
    | 'UNDEFINED'
    | 'AMBIGUOUS'
    | 'FAILED';

  /** A tag on the scenario a hook runs for. */
  interface PickleTag {
    name: string;
    astNodeId?: string;
  }

  /** Optional doc-string or data-table argument on a Gherkin step. */
  interface PickleStepArgument {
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

  /** A single compiled Gherkin step inside a `Pickle`. */
  interface PickleStep {
    id: string;
    text: string;
    type?: 'Context' | 'Action' | 'Outcome' | 'Unknown';
    argument?: PickleStepArgument;
    astNodeIds: string[];
  }

  /** The scenario a hook runs for. */
  interface Pickle {
    id?: string;
    name: string;
    /** The feature file it comes from. */
    uri: string;
    language?: string;
    steps?: PickleStep[];
    tags: PickleTag[];
    astNodeIds?: string[];
  }

  /** Parsed Gherkin document metadata passed to hooks. */
  interface GherkinDocument {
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

  /** How the scenario or step went: `PENDING` before it runs, then `PASSED`, `FAILED`, etc. */
  interface TestCaseResult {
    status: TestStepResultStatus;
    duration?: { seconds: number; nanos: number };
    message?: string;
    exception?: {
      type: string;
      message?: string;
      stackTrace?: string;
    };
  }

  /** cucumber-js's `Before` / `After` scenario hook parameter. */
  interface HookInfo {
    gherkinDocument: GherkinDocument;
    pickle: Pickle;
    result?: TestCaseResult;
    willBeRetried?: boolean;
    testCaseStartedId: string;
  }

  /** cucumber-js's `BeforeStep` / `AfterStep` step hook parameter. */
  interface StepHookInfo {
    gherkinDocument: GherkinDocument;
    pickle: Pickle;
    pickleStep: PickleStep;
    result?: TestCaseResult;
    testCaseStartedId: string;
    testStepId: string;
  }

  /**
   * A cucumber-js step body: the captured arguments alone, with the World
   * as `this`. Generic over `TWorld` so `function (this: MyWorld, ...)`
   * subclasses typecheck cleanly under `strict: true`.
   */
  type CucumberStepBody<TWorld = FerriWorld> = (this: TWorld, ...args: any[]) => unknown | Promise<unknown>;

  /**
   * A step body that takes the World first, then the captured arguments:
   * a destructured first parameter, or one more than the step captures.
   */
  type StepBody<TFixtures = object, TWorld = any> = (
    this: TWorld,
    world: FerriWorld<TFixtures>,
    ...args: any[]
  ) => unknown | Promise<unknown>;

  /**
   * A scenario or step hook body. A single plain parameter receives the
   * World carrying the hook info fields; `(world, info)` receives the two
   * separately. Generic over `TWorld` so `function (this: MyWorld)` works
   * under `strict: true`.
   */
  type HookBody<TWorld = FerriWorld, TInfo = HookInfo> = (
    this: TWorld,
    world: FerriWorld & TInfo,
    info: TInfo
  ) => unknown | Promise<unknown>;

  /** A test-run hook body (`BeforeAll` / `AfterAll`). */
  type TestRunHookBody = () => unknown | Promise<unknown>;

  /** A custom cucumber-expression parameter type. */
  interface ParameterTypeDefinition<T = unknown> {
    name: string;
    /** Pattern(s) matched inside the step expression. */
    regexp: string | RegExp | ReadonlyArray<string | RegExp>;
    /** Turns the matched text into the value the step receives. */
    transformer?: (this: any, ...match: string[]) => T;
    /** Whether generated snippets may suggest this parameter type. */
    useForSnippets?: boolean;
    /** Whether this parameter type takes precedence when multiple regexps match. */
    preferForRegexpMatch?: boolean;
  }

  /** What a World constructor is given. */
  interface WorldOptions<ParametersType = any> {
    attach: ICreateAttachment;
    log: ICreateLog;
    link: ICreateLink;
    parameters: ParametersType;
  }

  type WorldConstructor<ParametersType = any> = new (options: WorldOptions<ParametersType>) => object;

  type DefinitionFunction = (...args: any[]) => unknown;

  /**
   * Ambient / `@cucumber/cucumber` step registrar.
   *
   * Overload order puts `StepBody` (with `this: FerriWorld<TFixtures>`) first
   * so `async ({ page }, ...)` infers `page: Page` and all `$`-fixtures, while
   * any cucumber-js handler (`function (this: MyWorld, ...)` or
   * `function (count: number)`) falls cleanly through to the generic
   * `CucumberStepBody<TWorld>` overload without mis-inferring params as
   * `FerriWorld` and without rejecting `class MyWorld extends World` under
   * `strict: true`.
   */
  interface StepRegistrar<TFixtures = object> {
    (pattern: string | RegExp, body: StepBody<TFixtures, FerriWorld<TFixtures>>): void;
    (pattern: string | RegExp, options: StepOptions, body: StepBody<TFixtures, FerriWorld<TFixtures>>): void;
    <TWorld = FerriWorld<TFixtures>>(pattern: string | RegExp, body: CucumberStepBody<TWorld>): void;
    <TWorld = FerriWorld<TFixtures>>(
      pattern: string | RegExp,
      options: StepOptions,
      body: CucumberStepBody<TWorld>
    ): void;
  }

  interface HookRegistrar<TInfo = HookInfo, TDefaultWorld = FerriWorld> {
    <TWorld = TDefaultWorld>(body: HookBody<TWorld, TInfo>): void;
    <TWorld = TDefaultWorld>(tagsOrOptions: string | HookOptions, body: HookBody<TWorld, TInfo>): void;
  }

  interface TestRunHookRegistrar {
    (body: TestRunHookBody): void;
    (tagsOrOptions: string | HookOptions, body: TestRunHookBody): void;
  }

  /** Fixtures passed as the first argument to bound BDD steps & scenario hooks. */
  type BddStepFixtures<TFixtures = TestFixtures, TWorkerFixtures = object> = TFixtures &
    TWorkerFixtures &
    BddBuiltInFixtures<TFixtures, TWorkerFixtures>;

  /** Worker-scoped fixtures passed to `BeforeAll`/`AfterAll`/`BeforeWorker`/`AfterWorker`. */
  type BddWorkerFixtures<TWorkerFixtures = object> = TWorkerFixtures &
    Pick<TestFixtures, 'browser' | 'browserName'> &
    Pick<BddBuiltInFixtures, '$workerInfo'>;

  /**
   * Step body for `BoundSteps` (`createBdd(test)` / `bindSteps(test)`):
   * strictly types the first parameter as `TFixtures & TWorkerFixtures & BddBuiltInFixtures`
   * with no `[key: string]: unknown` escape hatch.
   */
  type BoundStepBody<TFixtures = TestFixtures, TWorkerFixtures = object, TWorld = any> = (
    this: TWorld,
    fixtures: BddStepFixtures<TFixtures, TWorkerFixtures>,
    ...args: any[]
  ) => unknown | Promise<unknown>;

  interface BoundStepRegistrar<TFixtures = TestFixtures, TWorkerFixtures = object, TWorld = any> {
    (pattern: string | RegExp, body: BoundStepBody<TFixtures, TWorkerFixtures, TWorld>): void;
    (pattern: string | RegExp, options: StepOptions, body: BoundStepBody<TFixtures, TWorkerFixtures, TWorld>): void;
  }

  type BoundHookBody<TFixtures = TestFixtures, TWorkerFixtures = object, TInfo = HookInfo, TWorld = any> = (
    this: TWorld,
    fixtures: BddStepFixtures<TFixtures, TWorkerFixtures> & TInfo,
    info: TInfo
  ) => unknown | Promise<unknown>;

  interface BoundHookRegistrar<TFixtures = TestFixtures, TWorkerFixtures = object, TInfo = HookInfo, TWorld = any> {
    (body: BoundHookBody<TFixtures, TWorkerFixtures, TInfo, TWorld>): void;
    (tagsOrOptions: string | HookOptions, body: BoundHookBody<TFixtures, TWorkerFixtures, TInfo, TWorld>): void;
  }

  type BoundWorkerHookBody<TWorkerFixtures = object, TWorld = any> = (
    this: TWorld,
    fixtures: BddWorkerFixtures<TWorkerFixtures>
  ) => unknown | Promise<unknown>;

  interface BoundWorkerHookRegistrar<TWorkerFixtures = object, TWorld = any> {
    (body: BoundWorkerHookBody<TWorkerFixtures, TWorld>): void;
    (tagsOrOptions: string | HookOptions, body: BoundWorkerHookBody<TWorkerFixtures, TWorld>): void;
  }

  /** The registrars, bound to one `test` fixture chain. */
  interface BoundSteps<TFixtures = TestFixtures, TWorkerFixtures = object, TWorld = any> {
    Given: BoundStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
    When: BoundStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
    Then: BoundStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
    Step: BoundStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
    defineStep: BoundStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
    And: BoundStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
    But: BoundStepRegistrar<TFixtures, TWorkerFixtures, TWorld>;
    Before: BoundHookRegistrar<TFixtures, TWorkerFixtures, HookInfo, TWorld>;
    After: BoundHookRegistrar<TFixtures, TWorkerFixtures, HookInfo, TWorld>;
    BeforeScenario: BoundHookRegistrar<TFixtures, TWorkerFixtures, HookInfo, TWorld>;
    AfterScenario: BoundHookRegistrar<TFixtures, TWorkerFixtures, HookInfo, TWorld>;
    BeforeAll: BoundWorkerHookRegistrar<TWorkerFixtures, TWorld>;
    AfterAll: BoundWorkerHookRegistrar<TWorkerFixtures, TWorld>;
    BeforeWorker: BoundWorkerHookRegistrar<TWorkerFixtures, TWorld>;
    AfterWorker: BoundWorkerHookRegistrar<TWorkerFixtures, TWorld>;
    BeforeStep: BoundHookRegistrar<TFixtures, TWorkerFixtures, StepHookInfo, TWorld>;
    AfterStep: BoundHookRegistrar<TFixtures, TWorkerFixtures, StepHookInfo, TWorld>;
  }

  const Given: StepRegistrar;
  const When: StepRegistrar;
  const Then: StepRegistrar;
  const defineStep: StepRegistrar;
  const And: StepRegistrar;
  const But: StepRegistrar;

  const Before: HookRegistrar<HookInfo>;
  const After: HookRegistrar<HookInfo>;
  const BeforeAll: TestRunHookRegistrar;
  const AfterAll: TestRunHookRegistrar;
  const BeforeStep: HookRegistrar<StepHookInfo>;
  const AfterStep: HookRegistrar<StepHookInfo>;

  /**
   * Bind the registrars to a `test` object's fixture chain — the
   * native primitive behind playwright-bdd's `createBdd(test)`. A step
   * registered through them destructures that chain's fixtures from
   * its first parameter.
   */
  function bindSteps<TFixtures = TestFixtures, TWorkerFixtures = object>(
    test?: TestType<TFixtures, TWorkerFixtures>
  ): BoundSteps<TFixtures, TWorkerFixtures>;

  /** A custom cucumber-expression parameter type. */
  function defineParameterType<T = unknown>(definition: ParameterTypeDefinition<T>): void;

  /** Default step/hook timeout in milliseconds. */
  function setDefaultTimeout(ms: number): void;

  /** Wrap every step body (cross-cutting retry/log/trace). */
  function setDefinitionFunctionWrapper(wrapper: (body: DefinitionFunction) => DefinitionFunction): void;

  /**
   * The class instances become the prototype of each scenario's
   * object, so its methods and constructor-set fields are reachable
   * through `this`.
   */
  function setWorldConstructor<ParametersType = any>(ctor: WorldConstructor<ParametersType>): void;

  /**
   * Accepted for cucumber-js compatibility and intentionally inert:
   * ferridriver parallelises at the worker level, not per pickle.
   */
  function setParallelCanAssign(...args: unknown[]): void;
}
