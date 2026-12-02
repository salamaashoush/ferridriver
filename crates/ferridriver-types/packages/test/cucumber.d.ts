// The cucumber-js module, as the runtime serves it under both of its names:
// `@cucumber/cucumber`, and `cucumber`, which cucumber-js was published as
// before 7.0. Its registrars are the globals `bdd.d.ts` declares, so a step
// file can import them or use them bare.
//
// A declaration-only script, not a module: the `declare module` blocks below
// declare the specifiers rather than augmenting modules that would have to
// exist already.

/// <reference path="./bdd.d.ts" />

interface CucumberModule {
  Given: StepRegistrar;
  When: StepRegistrar;
  Then: StepRegistrar;
  defineStep: StepRegistrar;
  And: StepRegistrar;
  But: StepRegistrar;
  Before: HookRegistrar<HookInfo>;
  After: HookRegistrar<HookInfo>;
  BeforeAll: TestRunHookRegistrar;
  AfterAll: TestRunHookRegistrar;
  BeforeStep: HookRegistrar<StepHookInfo>;
  AfterStep: HookRegistrar<StepHookInfo>;
  defineParameterType: typeof defineParameterType;
  setDefaultTimeout: typeof setDefaultTimeout;
  setDefinitionFunctionWrapper: typeof setDefinitionFunctionWrapper;
  setWorldConstructor: typeof setWorldConstructor;
  setParallelCanAssign: typeof setParallelCanAssign;
}

declare module '@cucumber/cucumber' {
  export const Given: CucumberModule['Given'];
  export const When: CucumberModule['When'];
  export const Then: CucumberModule['Then'];
  export const defineStep: CucumberModule['defineStep'];
  export const And: CucumberModule['And'];
  export const But: CucumberModule['But'];
  export const Before: CucumberModule['Before'];
  export const After: CucumberModule['After'];
  export const BeforeAll: CucumberModule['BeforeAll'];
  export const AfterAll: CucumberModule['AfterAll'];
  export const BeforeStep: CucumberModule['BeforeStep'];
  export const AfterStep: CucumberModule['AfterStep'];
  export const defineParameterType: CucumberModule['defineParameterType'];
  export const setDefaultTimeout: CucumberModule['setDefaultTimeout'];
  export const setDefinitionFunctionWrapper: CucumberModule['setDefinitionFunctionWrapper'];
  export const setWorldConstructor: CucumberModule['setWorldConstructor'];
  export const setParallelCanAssign: CucumberModule['setParallelCanAssign'];

  export type ICreateAttachment = globalThis.ICreateAttachment;
  export type ICreateLog = globalThis.ICreateLog;
  export type ICreateLink = globalThis.ICreateLink;
  export type IWorldOptions<ParametersType = any> = WorldOptions<ParametersType>;
  export type ITestCaseHookParameter = HookInfo;
  export type ITestStepHookParameter = StepHookInfo;
  export type TestStepResultStatus = globalThis.TestStepResultStatus;
  export type TestStepResult = TestCaseResult;

  export type IDefineStepOptions = StepOptions;
  export type IDefineTestCaseHookOptions = HookOptions;
  export type IDefineTestStepHookOptions = HookOptions;
  export interface IDefineTestRunHookOptions {
    name?: string;
    timeout?: number;
  }
  export type IDefineParameterTypeOptions<T = unknown> = ParameterTypeDefinition<T>;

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

  export interface IWorld<ParametersType = any> {
    attach: ICreateAttachment;
    log: ICreateLog;
    link: ICreateLink;
    parameters: ParametersType;
  }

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

  export const DataTable: new (rows: string[][]) => globalThis.DataTable;
  export type DataTable = globalThis.DataTable;
  export type TableDefinition = globalThis.DataTable;
}

declare module 'cucumber' {
  export * from '@cucumber/cucumber';
}
