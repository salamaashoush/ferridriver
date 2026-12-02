// Type declarations for `@cucumber/cucumber` as served natively by
// `ferridriver bdd` — materialized into `node_modules/@cucumber/cucumber`
// by `ferridriver ext types` so `import { Given, World } from '@cucumber/cucumber'`
// typechecks without installing `@cucumber/cucumber`.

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
} from '@ferridriver/test';

export interface AttachOptions {
  mediaType?: string;
  fileName?: string;
}

export interface ICreateAttachment {
  (data: string | Uint8Array | ArrayBuffer | object, mediaType?: string): void | Promise<void>;
  (data: string | Uint8Array | ArrayBuffer | object, options?: AttachOptions): void | Promise<void>;
  (
    data: string | Uint8Array | ArrayBuffer | object,
    mediaTypeOrOptions?: string | AttachOptions
  ): void | Promise<void>;
}

export type ICreateLog = (...args: unknown[]) => void;
export type ICreateLink = (url: string, title?: string) => void | Promise<void>;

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

export interface IWorldOptions<ParametersType = any> {
  attach: ICreateAttachment;
  log: ICreateLog;
  link: ICreateLink;
  parameters: ParametersType;
}

export interface IWorld<ParametersType = any> {
  attach: ICreateAttachment;
  log: ICreateLog;
  link: ICreateLink;
  parameters: ParametersType;
}

export interface CucumberWorld<ParametersType = Record<string, unknown>>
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
  parameters: ParametersType;
  attach: ICreateAttachment;
  log: ICreateLog;
  link: ICreateLink;
  skip(): never;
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

export interface TestStepResult {
  status: TestStepResultStatus;
  duration?: { seconds: number; nanos: number };
  message?: string;
  exception?: {
    type: string;
    message?: string;
    stackTrace?: string;
  };
}

export interface ITestCaseHookParameter {
  gherkinDocument: GherkinDocument;
  pickle: Pickle;
  result?: TestStepResult;
  willBeRetried?: boolean;
  testCaseStartedId: string;
}

export interface ITestStepHookParameter {
  gherkinDocument: GherkinDocument;
  pickle: Pickle;
  pickleStep: PickleStep;
  result?: TestStepResult;
  testCaseStartedId: string;
  testStepId: string;
}

export interface IDefineStepOptions {
  timeout?: number;
  wrapperOptions?: Record<string, unknown>;
}

export interface IDefineTestCaseHookOptions extends IDefineStepOptions {
  name?: string;
  tags?: string;
  order?: number;
}

export type IDefineTestStepHookOptions = IDefineTestCaseHookOptions;

export interface IDefineTestRunHookOptions {
  name?: string;
  timeout?: number;
}

export interface IDefineParameterTypeOptions<T = unknown> {
  name: string;
  regexp: string | RegExp | ReadonlyArray<string | RegExp>;
  transformer?: (this: any, ...match: string[]) => T;
  useForSnippets?: boolean;
  preferForRegexpMatch?: boolean;
}

export type DefinitionFunction = (...args: any[]) => unknown;

export interface StepDefinition {
  readonly id: string;
  readonly keyword: string;
  readonly line: number;
  readonly pattern: string | RegExp;
  readonly uri: string;
  readonly code: DefinitionFunction;
  readonly options: IDefineStepOptions;
}

export interface BeforeHookDefinition {
  readonly id: string;
  readonly line: number;
  readonly name?: string;
  readonly tagExpression?: string;
  readonly uri: string;
  readonly code: DefinitionFunction;
  readonly options: IDefineTestCaseHookOptions;
}

export interface AfterHookDefinition {
  readonly id: string;
  readonly line: number;
  readonly name?: string;
  readonly tagExpression?: string;
  readonly uri: string;
  readonly code: DefinitionFunction;
  readonly options: IDefineTestCaseHookOptions;
}

export type CucumberStepBody<TWorld = CucumberWorld> = (this: TWorld, ...args: any[]) => unknown | Promise<unknown>;

export type FixtureStepBody<TWorld = any> = (
  this: TWorld,
  world: CucumberWorld,
  ...args: any[]
) => unknown | Promise<unknown>;

export interface StepRegistrar {
  (pattern: string | RegExp, body: FixtureStepBody<CucumberWorld>): void;
  (pattern: string | RegExp, options: IDefineStepOptions, body: FixtureStepBody<CucumberWorld>): void;
  <TWorld = CucumberWorld>(pattern: string | RegExp, body: CucumberStepBody<TWorld>): void;
  <TWorld = CucumberWorld>(pattern: string | RegExp, options: IDefineStepOptions, body: CucumberStepBody<TWorld>): void;
}

export type HookBody<TWorld = CucumberWorld, TInfo = ITestCaseHookParameter> = (
  this: TWorld,
  world: CucumberWorld & TInfo,
  info: TInfo
) => unknown | Promise<unknown>;

export interface HookRegistrar<TInfo = ITestCaseHookParameter> {
  <TWorld = CucumberWorld>(body: HookBody<TWorld, TInfo>): void;
  <TWorld = CucumberWorld>(tagsOrOptions: string | IDefineTestCaseHookOptions, body: HookBody<TWorld, TInfo>): void;
}

export type TestRunHookBody = () => unknown | Promise<unknown>;

export interface TestRunHookRegistrar {
  (body: TestRunHookBody): void;
  (options: string | IDefineTestRunHookOptions, body: TestRunHookBody): void;
}

export const Given: StepRegistrar;
export const When: StepRegistrar;
export const Then: StepRegistrar;
export const defineStep: StepRegistrar;
export const And: StepRegistrar;
export const But: StepRegistrar;

export const Before: HookRegistrar<ITestCaseHookParameter>;
export const After: HookRegistrar<ITestCaseHookParameter>;
export const BeforeAll: TestRunHookRegistrar;
export const AfterAll: TestRunHookRegistrar;
export const BeforeStep: HookRegistrar<ITestStepHookParameter>;
export const AfterStep: HookRegistrar<ITestStepHookParameter>;

export function defineParameterType<T = unknown>(definition: IDefineParameterTypeOptions<T>): void;
export function setDefaultTimeout(ms: number): void;
export function setDefinitionFunctionWrapper(wrapper: (body: DefinitionFunction) => DefinitionFunction): void;
export function setWorldConstructor<ParametersType = any>(ctor: new (options: IWorldOptions<ParametersType>) => object): void;
export function setParallelCanAssign(...args: unknown[]): void;

/** cucumber-js's base World, for a suite's `class AcmeWorld extends World<MyParams>`. */
export class World<ParametersType = any> implements IWorld<ParametersType> {
  constructor(options: IWorldOptions<ParametersType>);
  parameters: ParametersType;
  attach: ICreateAttachment;
  log: ICreateLog;
  link: ICreateLink;
}

export const Status: {
  readonly UNKNOWN: 'UNKNOWN';
  readonly PASSED: 'PASSED';
  readonly SKIPPED: 'SKIPPED';
  readonly PENDING: 'PENDING';
  readonly UNDEFINED: 'UNDEFINED';
  readonly AMBIGUOUS: 'AMBIGUOUS';
  readonly FAILED: 'FAILED';
};

export class DataTable {
  constructor(rows: string[][]);
  raw(): string[][];
  rows(): string[][];
  hashes(): Record<string, string>[];
  rowsHash(): Record<string, string>;
  transpose(): DataTable;
}

export type TableDefinition = DataTable;
