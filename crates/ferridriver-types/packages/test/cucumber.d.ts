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
  Before: HookRegistrar;
  After: HookRegistrar;
  BeforeAll: HookRegistrar;
  AfterAll: HookRegistrar;
  BeforeStep: HookRegistrar;
  AfterStep: HookRegistrar;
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
  export type IWorldOptions = WorldOptions;
  export type ITestCaseHookParameter = HookInfo;

  /// cucumber-js's base World, for a suite's `class AcmeWorld extends World`.
  export class World {
    constructor(options: WorldOptions);
    parameters: Record<string, unknown>;
    attach: CucumberWorld['attach'];
    log: CucumberWorld['log'];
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

  export const DataTable: new (rows: string[][]) => DataTable;
  export type DataTable = globalThis.DataTable;
  export type TableDefinition = globalThis.DataTable;
}

declare module 'cucumber' {
  export * from '@cucumber/cucumber';
}
