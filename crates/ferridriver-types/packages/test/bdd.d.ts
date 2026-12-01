// Cucumber step-definition surface of `ferridriver bdd`, as globals —
// the same shape cucumber-js has, plus `bindSteps(test)`, which binds
// the registrars to a `test.extend` chain so a step resolves fixtures
// from it.
//
// Loaded by `tests/tsconfig.json`; step files need no import.

import type { APIRequestContext, Browser, BrowserContext, Page, TestType } from './index';

declare global {
  /// The object every step and hook receives as its first argument, and
  /// as `this`: the scenario's resolved fixtures, the cucumber World
  /// surface, and — when the suite called `setWorldConstructor` — that
  /// instance as its prototype.
  type FerriWorld<TFixtures = object> = TFixtures & CucumberWorld;

  interface CucumberWorld {
    page: Page;
    context: BrowserContext;
    request: APIRequestContext;
    browser: Browser;
    /// `--world-parameters` / `[test] worldParameters`.
    parameters: Record<string, unknown>;
    /// Attach to the test result. A string attaches as `text/plain`
    /// unless `mediaType` says otherwise, bytes as
    /// `application/octet-stream`, anything else as JSON.
    attach(data: string | Uint8Array | ArrayBuffer | object, mediaType?: string): void;
    log(...args: unknown[]): void;
    /// Abort the step and report it skipped.
    skip(): never;
    [key: string]: unknown;
  }

  interface DataTable {
    raw(): string[][];
    rows(): string[][];
    hashes(): Record<string, string>[];
    rowsHash(): Record<string, string>;
    transpose(): DataTable;
  }

  interface StepOptions {
    /// Per-step timeout in milliseconds; overrides `setDefaultTimeout`.
    timeout?: number;
  }

  interface HookOptions extends StepOptions {
    /// Cucumber tag expression: the hook runs only for scenarios it
    /// matches (`'@smoke and not @slow'`).
    tags?: string;
  }

  /// A step body that takes the World first, then the captured arguments:
  /// a destructured first parameter, or one more than the step captures.
  type StepBody<TFixtures> = (
    this: FerriWorld<TFixtures>,
    world: FerriWorld<TFixtures>,
    ...args: any[]
  ) => unknown | Promise<unknown>;

  /// A cucumber-js step body: the captured arguments alone, the World as `this`.
  type CucumberStepBody<TFixtures> = (this: FerriWorld<TFixtures>, ...args: any[]) => unknown | Promise<unknown>;

  /// A tag on the scenario a hook runs for.
  interface PickleTag {
    name: string;
  }

  /// The scenario a hook runs for.
  interface Pickle {
    name: string;
    /// The feature file it comes from.
    uri: string;
    tags: PickleTag[];
  }

  /// How the scenario went: `PENDING` before it runs, then `PASSED` or `FAILED`.
  interface TestCaseResult {
    status: string;
    message?: string;
  }

  /// cucumber-js's hook parameter.
  interface HookInfo {
    pickle: Pickle;
    result: TestCaseResult;
  }

  /// A hook body. A single plain parameter receives the World carrying the
  /// `HookInfo` fields; `(world, info)` receives the two separately.
  type HookBody<TFixtures> = (
    this: FerriWorld<TFixtures>,
    world: FerriWorld<TFixtures> & HookInfo,
    info: HookInfo,
  ) => unknown | Promise<unknown>;

  /// A custom cucumber-expression parameter type.
  interface ParameterTypeDefinition {
    name: string;
    /// Matched inside the step expression.
    regexp: string | RegExp;
    /// Turns the matched text into the value the step receives.
    transformer?: (...matches: string[]) => unknown;
  }

  /// What a World constructor is given.
  interface WorldOptions {
    parameters: Record<string, unknown>;
    attach?: CucumberWorld['attach'];
    log?: CucumberWorld['log'];
  }

  type WorldConstructor = new (options: WorldOptions) => object;

  type DefinitionFunction = (...args: any[]) => unknown;

  interface StepRegistrar<TFixtures = object> {
    (pattern: string | RegExp, body: StepBody<TFixtures>): void;
    (pattern: string | RegExp, options: StepOptions, body: StepBody<TFixtures>): void;
    (pattern: string | RegExp, body: CucumberStepBody<TFixtures>): void;
    (pattern: string | RegExp, options: StepOptions, body: CucumberStepBody<TFixtures>): void;
  }

  interface HookRegistrar<TFixtures = object> {
    (body: HookBody<TFixtures>): void;
    (tagsOrOptions: string | HookOptions, body: HookBody<TFixtures>): void;
  }

  /// The registrars, bound to one fixture chain.
  interface BoundSteps<TFixtures> {
    Given: StepRegistrar<TFixtures>;
    When: StepRegistrar<TFixtures>;
    Then: StepRegistrar<TFixtures>;
    Step: StepRegistrar<TFixtures>;
    defineStep: StepRegistrar<TFixtures>;
    And: StepRegistrar<TFixtures>;
    But: StepRegistrar<TFixtures>;
    Before: HookRegistrar<TFixtures>;
    After: HookRegistrar<TFixtures>;
    BeforeAll: HookRegistrar<object>;
    AfterAll: HookRegistrar<object>;
    BeforeStep: HookRegistrar<TFixtures>;
    AfterStep: HookRegistrar<TFixtures>;
  }

  const Given: StepRegistrar;
  const When: StepRegistrar;
  const Then: StepRegistrar;
  const defineStep: StepRegistrar;
  const And: StepRegistrar;
  const But: StepRegistrar;

  const Before: HookRegistrar;
  const After: HookRegistrar;
  const BeforeAll: HookRegistrar;
  const AfterAll: HookRegistrar;
  const BeforeStep: HookRegistrar;
  const AfterStep: HookRegistrar;

  /// Bind the registrars to a `test` object's fixture chain — the
  /// native primitive behind playwright-bdd's `createBdd(test)`. A step
  /// registered through them destructures that chain's fixtures from
  /// its first parameter.
  function bindSteps<TFixtures>(test: TestType<TFixtures>): BoundSteps<TFixtures>;

  /// A custom cucumber-expression parameter type.
  function defineParameterType(definition: ParameterTypeDefinition): void;

  /// Default step/hook timeout in milliseconds.
  function setDefaultTimeout(ms: number): void;

  /// Wrap every step body (cross-cutting retry/log/trace).
  function setDefinitionFunctionWrapper(wrapper: (body: DefinitionFunction) => DefinitionFunction): void;

  /// The class instances become the prototype of each scenario's
  /// object, so its methods and constructor-set fields are reachable
  /// through `this`.
  function setWorldConstructor(ctor: WorldConstructor): void;

  /// Accepted for cucumber-js compatibility and intentionally inert:
  /// ferridriver parallelises at the worker level, not per pickle.
  function setParallelCanAssign(...args: unknown[]): void;
}
