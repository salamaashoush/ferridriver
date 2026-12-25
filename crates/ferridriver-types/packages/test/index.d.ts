/// <reference types="node" />
// Type declarations for ferridriver's native TypeScript test runner.
//
// `import { test, describe, expect } from '@ferridriver/test'` resolves
// at RUN time to a native module inside the embedded QuickJS engine
// (`ferridriver test`); this package carries only the editor/typecheck
// surface. The declarations cover the shipped binding surface — when a
// binding gains a method, it is added here in the same change. There
// are intentionally no index-signature escapes: a missing declaration
// is a visible type error, not a silently-any call.

// ── Test runner ──────────────────────────────────────────────────────

export interface TestDetailsAnnotation {
  type: string;
  description?: string;
}

/** Retries given to a failed test whose errors match `condition`, or to any failed test without one. */
export interface RetryRule {
  count: number;
  condition?: RegExp;
}

export interface TestDetails {
  tag?: string | string[];
  annotation?: TestDetailsAnnotation | TestDetailsAnnotation[];
  timeout?: number;
  retries?: number | RetryRule[];
  /** Named locks: tests sharing one never run at the same time. */
  lock?: string | string[];
}

export interface TestProject {
  name: string;
  /** Server(s) started after `globalSetup`, only when this project or one that depends on it runs. */
  webServer?: unknown;
}

export interface TestInfoError {
  message?: string;
  stack?: string;
  value?: string;
  cause?: TestInfoError;
  errorContext?: string;
  location?: Location;
}

export interface TestInfo {
  readonly testId: string;
  readonly title: string;
  readonly titlePath: string[];
  readonly file: string;
  readonly line: number;
  readonly column: number;
  readonly fn: Function;
  readonly retry: number;
  readonly workerIndex: number;
  readonly parallelIndex: number;
  readonly repeatEachIndex: number;
  readonly timeout: number;
  readonly duration: number;
  readonly status?: 'passed' | 'failed' | 'timedOut' | 'skipped' | 'interrupted';
  readonly expectedStatus: 'passed' | 'failed' | 'timedOut' | 'skipped';
  readonly tags: string[];
  /** Named locks the test and the scopes around it declare, held or not. */
  readonly locks: string[];
  readonly outputDir: string;
  readonly snapshotDir: string;
  readonly snapshotSuffix: string;
  readonly project: TestProject;
  /** The resolved config this run used — Playwright's `FullConfig`. */
  readonly config: Record<string, unknown>;
  /** What the test declared and recorded; pushing onto it records the annotation, as in Playwright. */
  annotations: TestDetailsAnnotation[];
  readonly attachments: ReporterAttachment[];
  readonly attachmentCount: number;
  readonly error?: TestInfoError;
  readonly errors: Array<TestInfoError | string>;
  attach(
    name: string,
    contentType: string,
    body: string | Uint8Array | ArrayBuffer | Buffer,
    options?: undefined
  ): Promise<void>;
  attach(name: string, options: { body?: string | Uint8Array | ArrayBuffer | Buffer; contentType?: string; path?: string }): Promise<void>;
  annotate(type: string, description?: string): void;
  skip(): void;
  skip(condition: boolean, description?: string): void;
  fixme(): void;
  fixme(condition: boolean, description?: string): void;
  fail(): void;
  fail(condition: boolean, description?: string): void;
  slow(): void;
  slow(condition: boolean, description?: string): void;
  setTimeout(timeout: number): void;
  outputPath(...pathSegments: string[]): string;
  /**
   * Where a snapshot of `kind` lives — the same path the matcher writes,
   * resolved through `snapshotPathTemplate` / the matcher's own
   * `pathTemplate`. Several segments are joined as a path; a trailing
   * `{ kind }` selects the matcher (`'snapshot'` by default).
   */
  snapshotPath(...name: string[]): string;
  snapshotPath(...nameThenOptions: [...name: string[], options: { kind: 'snapshot' | 'screenshot' | 'aria' }]): string;
}

/// Playwright's `Location` — a file plus a 1-based position in it.
export interface Location {
  file: string;
  line: number;
  column: number;
}

/// The argument a `test.step` body receives (Playwright's
/// `TestStepInfo`). `annotations` mirrors upstream's implementation
/// field: pushing onto it records the annotation on the step.
export interface TestStepInfo {
  readonly titlePath: string[];
  annotations: TestDetailsAnnotation[];
  attach(
    name: string,
    contentType: string,
    body: string | Uint8Array | ArrayBuffer | Buffer,
    options?: undefined
  ): Promise<void>;
  attach(name: string, options: { body?: string | Uint8Array | ArrayBuffer | Buffer; contentType?: string; path?: string }): Promise<void>;
  skip(): void;
  skip(condition: boolean, description?: string): void;
}

export interface StepOptions {
  /// Attribute an error raised inside the step to the line that called
  /// it, rather than to the line that raised it.
  box?: boolean;
  /// Where the step happened, when it is not where it was written — the
  /// `.feature` line a BDD step came from, a generated source.
  location?: Location;
  /// Fail the step (not the test) if the body outlives this.
  ///
  /// Unlike Playwright's, this deadline stands still while the run is
  /// parked at `--debug`.
  timeout?: number;
  /// What the step was called with, for reports (`TestStep.params`).
  params?: { [key: string]: any };
  /// Shown beside the title in reports (`TestStep.subtitle`).
  subtitle?: string;
}

export interface StepFunction {
  <T>(title: string, body: (step: TestStepInfo) => T | Promise<T>, options?: StepOptions): Promise<T>;
  /// Report the step as skipped without running its body.
  skip(title: string, body: (step: TestStepInfo) => any | Promise<any>, options?: StepOptions): Promise<void>;
}

/**
 * The engine a project runs on: Playwright's three, and Safari,
 * Ladybird and Lightpanda, which ferridriver also drives.
 */
export type BrowserName = 'chromium' | 'firefox' | 'webkit' | 'safari' | 'ladybird' | 'lightpanda';

export interface TestFixtures {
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
  /// The library itself, as `import { chromium, devices } from` has it.
  playwright: PlaywrightLibrary;
  acceptDownloads: boolean;
  actionTimeout: number;
  bypassCSP: boolean;
  clientCertificates: ClientCertificate[] | undefined;
  colorScheme: 'light' | 'dark' | 'no-preference' | null;
  contextOptions: BrowserContextOptions;
  contrast: 'more' | 'no-preference' | null | undefined;
  deviceScaleFactor: number | undefined;
  extraHTTPHeaders: Record<string, string> | undefined;
  forcedColors: 'active' | 'none' | null | undefined;
  geolocation: { latitude: number; longitude: number; accuracy?: number } | undefined;
  httpCredentials: HttpCredentials | HttpCredentials[] | undefined;
  ignoreHTTPSErrors: boolean;
  javaScriptEnabled: boolean;
  locale: string | undefined;
  locateOnlyVisible: boolean;
  navigationTimeout: number;
  offline: boolean;
  permissions: string[] | undefined;
  proxy: { server: string; bypass?: string; username?: string; password?: string } | undefined;
  reducedMotion: 'reduce' | 'no-preference' | null | undefined;
  screen: { width: number; height: number } | undefined;
  serviceWorkers: 'allow' | 'block';
  storageState: string | StorageState | undefined;
  strictSelectors: boolean;
  testIdAttribute: string;
  timezoneId: string | undefined;
  userAgent: string | undefined;
  viewport: { width: number; height: number } | 'maximized' | null;
}

export interface PlaywrightLibrary {
  chromium: typeof chromium;
  firefox: typeof firefox;
  webkit: typeof webkit;
  devices: typeof devices;
  selectors: typeof selectors;
  request: typeof request;
  errors: typeof errors;
}

export type TestBody<TFixtures> = (fixtures: TFixtures, testInfo: TestInfo) => void | Promise<void>;

export interface DescribeFunction {
  (title: string, body: () => void): void;
  (title: string, details: TestDetails, body: () => void): void;
  serial(title: string, body: () => void): void;
  serial(title: string, details: TestDetails, body: () => void): void;
  parallel(title: string, body: () => void): void;
  parallel(title: string, details: TestDetails, body: () => void): void;
  skip(title: string, body: () => void): void;
  skip(title: string, details: TestDetails, body: () => void): void;
  fixme(title: string, body: () => void): void;
  fixme(title: string, details: TestDetails, body: () => void): void;
  only(title: string, body: () => void): void;
  only(title: string, details: TestDetails, body: () => void): void;
  each<Row>(rows: Row[]): (titleTemplate: string, body: (row: Row) => void) => void;
  configure(options: { mode?: 'serial' | 'parallel' | 'default'; retries?: number | RetryRule[]; timeout?: number; lock?: string | string[] }): void;
}

export type FixtureScope = 'test' | 'worker';

/**
 * The option bag of a `test.extend` fixture tuple.
 *
 * `box` is not `test.step`'s: a step's re-attributes an error to the
 * step's call site, while a fixture's decides whether the fixture
 * appears as a step at all (`'self'` opens none) and how it is grouped
 * (`true`). `timeout` and `title` carry across an override; `box`
 * deliberately does not, so an override stays visible.
 */
export interface FixtureOptions {
  scope?: FixtureScope;
  auto?: boolean;
  option?: boolean;
  timeout?: number;
  title?: string;
  box?: boolean | 'self';
}

/// What a worker-scoped fixture is given as its third argument: the part
/// of `TestInfo` every test in the worker shares.
export interface WorkerInfo {
  readonly config: ReporterFullConfig;
  readonly workerIndex: number;
  readonly parallelIndex: number;
  readonly project: TestProject;
}

/// A test-scoped fixture's third argument is the running test's
/// `TestInfo`; a worker-scoped one (`{ scope: 'worker' }`) gets its
/// `WorkerInfo`.
export type FixtureValue<T, TFixtures> =
  | ((fixtures: TFixtures, use: (value: T) => Promise<void>, testInfo: TestInfo) => void | Promise<void>)
  | [
      T | ((fixtures: TFixtures, use: (value: T) => Promise<void>, info: WorkerInfo) => void | Promise<void>),
      FixtureOptions,
    ];

/// The callback form of `test.skip` / `fixme` / `fail` / `slow`, which
/// only has a meaning at file or describe scope: it is kept and
/// evaluated per test with THAT test's fixtures, so one call can decide
/// a whole group.
///
/// Declared returning `boolean` because that is Playwright's own
/// declaration (`ConditionBody`, `types/test.d.ts:2729`); both runtimes
/// await the result, so an async callback works and simply is not typed.
export type ConditionBody<TFixtures> = (fixtures: TFixtures) => boolean;

export interface TestType<TFixtures = TestFixtures, TWorkerFixtures = object> {
  (title: string, body: TestBody<TFixtures & TWorkerFixtures>): void;
  (title: string, details: TestDetails, body: TestBody<TFixtures & TWorkerFixtures>): void;

  skip(title: string, body: TestBody<TFixtures & TWorkerFixtures>): void;
  skip(title: string, details: TestDetails, body: TestBody<TFixtures & TWorkerFixtures>): void;
  skip(): void;
  skip(description: string): void;
  skip(condition: boolean, description?: string): void;
  skip(callback: ConditionBody<TFixtures & TWorkerFixtures>, description?: string): void;

  fixme(title: string, body: TestBody<TFixtures & TWorkerFixtures>): void;
  fixme(title: string, details: TestDetails, body: TestBody<TFixtures & TWorkerFixtures>): void;
  fixme(): void;
  fixme(description: string): void;
  fixme(condition: boolean, description?: string): void;
  fixme(callback: ConditionBody<TFixtures & TWorkerFixtures>, description?: string): void;

  fail(title: string, body: TestBody<TFixtures & TWorkerFixtures>): void;
  fail(title: string, details: TestDetails, body: TestBody<TFixtures & TWorkerFixtures>): void;
  fail(): void;
  fail(description: string): void;
  fail(condition: boolean, description?: string): void;
  fail(callback: ConditionBody<TFixtures & TWorkerFixtures>, description?: string): void;

  slow(title: string, body: TestBody<TFixtures & TWorkerFixtures>): void;
  slow(title: string, details: TestDetails, body: TestBody<TFixtures & TWorkerFixtures>): void;
  slow(): void;
  slow(description: string): void;
  slow(condition: boolean, description?: string): void;
  slow(callback: ConditionBody<TFixtures & TWorkerFixtures>, description?: string): void;

  only(title: string, body: TestBody<TFixtures & TWorkerFixtures>): void;
  only(title: string, details: TestDetails, body: TestBody<TFixtures & TWorkerFixtures>): void;

  each<Row>(
    rows: Row[]
  ): (titleTemplate: string, body: (fixtures: TFixtures & TWorkerFixtures, row: Row) => void | Promise<void>) => void;

  beforeAll(body: (fixtures: TFixtures & TWorkerFixtures, testInfo: TestInfo) => void | Promise<void>): void;
  beforeAll(
    title: string,
    body: (fixtures: TFixtures & TWorkerFixtures, testInfo: TestInfo) => void | Promise<void>
  ): void;
  afterAll(body: (fixtures: TFixtures & TWorkerFixtures, testInfo: TestInfo) => void | Promise<void>): void;
  afterAll(
    title: string,
    body: (fixtures: TFixtures & TWorkerFixtures, testInfo: TestInfo) => void | Promise<void>
  ): void;
  beforeEach(body: (fixtures: TFixtures & TWorkerFixtures, testInfo: TestInfo) => void | Promise<void>): void;
  beforeEach(
    title: string,
    body: (fixtures: TFixtures & TWorkerFixtures, testInfo: TestInfo) => void | Promise<void>
  ): void;
  afterEach(body: (fixtures: TFixtures & TWorkerFixtures, testInfo: TestInfo) => void | Promise<void>): void;
  afterEach(
    title: string,
    body: (fixtures: TFixtures & TWorkerFixtures, testInfo: TestInfo) => void | Promise<void>
  ): void;

  use(options: Record<string, unknown>): void;
  setTimeout(timeout: number): void;
  info(): TestInfo;
  abort(message?: string): never;
  step: StepFunction;
  extend<T extends object, W extends object = object>(fixtures: {
    [K in keyof (T & W)]: FixtureValue<(T & W)[K], TFixtures & TWorkerFixtures & T & W>;
  }): TestType<TFixtures & T, TWorkerFixtures & W>;

  describe: DescribeFunction;
}

/// Playwright's `selectors`: custom selector engines and the attribute
/// `getByTestId` reads.
export interface Selectors {
  /// Register a selector engine under `name`, usable as
  /// `page.locator('name=body')`. The script is evaluated in the page —
  /// a function is stringified and called with no argument, a string is
  /// an expression producing the engine.
  ///
  /// `contentScript` is accepted for source compatibility: ferridriver
  /// evaluates every engine in the page's own world, so an engine is
  /// never isolated from page globals.
  register(
    name: string,
    script: Function | string | { path?: string; content?: string },
    options?: { contentScript?: boolean }
  ): Promise<void>;
  /// The process-wide attribute `getByTestId` reads. A comma-separated
  /// list matches any of the named attributes. A project's
  /// `use: { testIdAttribute }` overrides it for that project alone.
  setTestIdAttribute(attributeName: string): void;
}

export const selectors: Selectors;

export const test: TestType;
export const describe: DescribeFunction;

/// The unextended root `test`, before any `extend` — Playwright's
/// `_baseTest`. It is the same object as `test`, exported under the name
/// a suite that composes fixture chains expects.
export const _baseTest: TestType;

/** The test-scoped fixtures of every `test` in the list, intersected. */
type MergedTestFixtures<List> = List extends [TestType<infer T, any>, ...infer Rest]
  ? T & MergedTestFixtures<Rest>
  : TestFixtures;

/** The worker-scoped fixtures of every `test` in the list, intersected. */
type MergedWorkerFixtures<List> = List extends [TestType<any, infer W>, ...infer Rest]
  ? W & MergedWorkerFixtures<Rest>
  : object;

/**
 * Compose independent `test.extend` chains into one `test`. Fixtures the
 * chains share are registered once, so a shared registration never
 * becomes an override of itself.
 */
export function mergeTests<List extends unknown[]>(
  ...tests: List
): TestType<MergedTestFixtures<List>, MergedWorkerFixtures<List>>;

/**
 * A `ferridriver.config.ts` module's default export: the same document
 * a `ferridriver.toml` holds, one key per section.
 *
 * Three sections are absent by design, because the loader had to read
 * them before it could compile the module at all: `extensions`,
 * `bundler` and `scripting`, with `[test].moduleAliases`. A module that
 * sets one is refused by name rather than ignored; they go in a
 * `ferridriver.toml` beside it.
 *
 * The keys are enumerated with no index signature, so a typo is a type
 * error rather than a value nobody reads. A test pins this list against
 * the schema it feeds.
 */
export interface FerridriverConfig {
  artifactsMaxBytes?: unknown;
  artifactsRoot?: unknown;
  browser?: unknown;
  engine?: unknown;
  extends?: unknown;
  mcp?: unknown;
  scriptRoot?: unknown;
  secrets?: unknown;
  sidecars?: unknown;
  test?: FerridriverTestConfig;
  webBotAuth?: unknown;
}

/**
 * The `[test]` section of a configuration document: `testDir`,
 * `projects`, `use`, `webServer`, in the shape a `playwright.config.ts`
 * has.
 *
 * The keys are enumerated with no index signature, so a typo is a type
 * error rather than a value nobody reads. A test pins this list against
 * the schema it feeds.
 */
export interface FerridriverTestConfig {
  baseUrl?: unknown;
  browser?: unknown;
  builtinSteps?: unknown;
  /** Accepted for Playwright configs. Every file is compiled either way, so `external` changes nothing. */
  build?: { external?: string[] };
  /** What `metadata` says of the repository. A part left unset is captured on CI. `true` stands for the commit. */
  captureGitInfo?: boolean | { commit?: boolean; diff?: boolean };
  /** The part of the tests this run takes. `--shard` wins over it. */
  shard?: { current: number; total: number } | null;
  /** Tags every test of the run has. */
  tag?: string | string[];
  /** Run only the tests whose full title or tags match. */
  grep?: string | RegExp | (string | RegExp)[];
  grepInvert?: string | RegExp | (string | RegExp)[];
  contextPrewarm?: unknown;
  contextReuse?: unknown;
  dryRun?: unknown;
  examplesTitleFormat?: unknown;
  expect?: unknown;
  expectTimeout?: unknown;
  failFast?: unknown;
  failOnFlakyTests?: boolean;
  features?: unknown;
  forbidOnly?: unknown;
  fullyParallel?: unknown;
  /**
   * Module(s) whose default export runs once before the first test, after `webServer`. It is called with the
   * resolved config; a function it returns runs after the last test. Tests see what it sets on `process.env`.
   */
  globalSetup?: string | string[];
  /** Module(s) whose default export runs once after the last test. */
  globalTeardown?: string | string[];
  globalTimeout?: unknown;
  hasBdd?: unknown;
  ignoreSnapshots?: unknown;
  isolate?: unknown;
  language?: unknown;
  maxFailures?: unknown;
  maxParallelProjects?: unknown;
  metadata?: unknown;
  /** Mock files served to every test: `{ dir?, files? }`. */
  mocks?: unknown;
  name?: unknown;
  order?: unknown;
  outputDir?: unknown;
  passWithNoTests?: unknown;
  preserveOutput?: unknown;
  profiles?: unknown;
  projects?: unknown;
  quiet?: unknown;
  repeatEach?: unknown;
  /** Leave out test files a `.gitignore` names. When unset, only where no `testDir` is. */
  respectGitIgnore?: boolean;
  reportSlowTests?: unknown;
  reporter?: unknown;
  retries?: number | RetryRule[];
  retryStrategy?: 'immediate' | 'deferred' | 'isolated';
  screenshot?: unknown;
  screenshotOnFailure?: unknown;
  scriptMatch?: unknown;
  snapshotDir?: unknown;
  snapshotPathTemplate?: unknown;
  stableCheck?: unknown;
  steps?: unknown;
  storageState?: unknown;
  strict?: unknown;
  tags?: unknown;
  testDir?: unknown;
  testIgnore?: unknown;
  testMatch?: unknown;
  timeout?: unknown;
  trace?: unknown;
  tsconfig?: unknown;
  updateSnapshots?: unknown;
  /** How a snapshot written in a test is updated: a patch to apply (the default), conflict markers, or in place. */
  updateSourceMethod?: 'overwrite' | '3way' | 'patch';
  /**
   * Playwright's top-level `use` block. The same bag as
   * `browser.use`; a config may write either, and a key written in both
   * keeps the `browser.use` one.
   */
  use?: unknown;
  video?: unknown;
  webServer?: unknown;
  workers?: unknown;
  worldParameters?: unknown;
}

/**
 * A configuration document, folded from left to right by the rules
 * stacked config layers fold by: objects merge key by key, `allowEnv`,
 * `chromeArgs`, `args`, `paths` and `sidecars` concatenate, and every
 * other value is replaced. A `.ts` config therefore combines exactly as
 * `.toml` layers do.
 *
 * A single argument is returned unchanged, not copied.
 */
export function defineConfig(config: FerridriverConfig): FerridriverConfig;
export function defineConfig(config: FerridriverConfig, ...configs: FerridriverConfig[]): FerridriverConfig;

/**
 * `[test]` sections folded the way Playwright folds its configs,
 * rightmost winning.
 *
 * Scalars are replaced; `use` and `expect` merge one level deep;
 * `webServer` normalizes each side to a list and concatenates;
 * `projects` merge by `name`, each match taking the incoming project's
 * own `use` on top, with names nothing matched appended in order.
 *
 * A single argument is returned unchanged, not copied.
 */
export function defineTestConfig(config: FerridriverTestConfig): FerridriverTestConfig;
export function defineTestConfig(
  config: FerridriverTestConfig,
  ...configs: FerridriverTestConfig[]
): FerridriverTestConfig;

/**
 * One entry of Playwright's device registry.
 *
 * `screen` is absent from Playwright's own `DeviceDescriptor` type but
 * present in its data, and a `use: { ...devices[name] }` spread carries
 * it — so it is declared here.
 */
export interface DeviceDescriptor {
  userAgent: string;
  viewport: { width: number; height: number };
  screen?: { width: number; height: number };
  deviceScaleFactor: number;
  isMobile: boolean;
  hasTouch: boolean;
  defaultBrowserType: 'chromium' | 'firefox' | 'webkit';
}

/**
 * Playwright's device registry, vendored at a pinned version:
 * `use: { ...devices['iPhone 15'] }`. The same object the `ferridriver`
 * module exports, as in Playwright.
 */
export const devices: Record<string, DeviceDescriptor>;

export interface TotpOptions {
  /** 6 by default. */
  digits?: number;
  /** Seconds each code lasts; 30 by default. */
  period?: number;
  /** 'SHA1' by default. */
  algorithm?: 'SHA1' | 'SHA256' | 'SHA512';
  /** Unix seconds to derive the code for; now by default. */
  timestamp?: number;
}

/**
 * ferridriver extension: the current one-time code (RFC 6238) for a base32
 * secret as authenticator apps show it, or an `otpauth://totp/` link, so a
 * test can sign in behind two-factor authentication. Keep the secret in the
 * environment: `totp(process.env.MFA_SECRET!)`.
 */
export function totp(secret: string, options?: TotpOptions): string;

/**
 * ferridriver extension: analyse a Chrome performance trace (raw JSON string,
 * UTF-8 bytes, the event array returned by `page.stopTracing()`, or a
 * `{ traceEvents }` object) into Core Web Vitals, Lighthouse v12 Performance
 * scoring, Lantern simulated projections, main-thread diagnostics, and
 * DevTools insights.
 */
export function analyzeTrace(
  trace: string | Uint8Array | ArrayBuffer | Array<Record<string, unknown>> | { traceEvents: Array<Record<string, unknown>> },
  options?: AnalyzeTraceOptions,
): PerformanceReport;

/** A browser type. Calling it makes another, with options of its own. */
export interface CallableBrowserType<Options = never> extends BrowserType {
  (options?: Options): BrowserType;
}

/** Browser types, independent of the project's backend: `chromium.launch()`. */
export const chromium: CallableBrowserType<{ transport?: 'pipe' | 'ws' }>;
export const firefox: CallableBrowserType;
export const webkit: CallableBrowserType;
export const safari: CallableBrowserType;
export const ladybird: CallableBrowserType;
export const lightpanda: CallableBrowserType;
/** The session's HTTP client, the same object the `request` fixture holds. */
export const request: APIRequestContext;
/** Playwright's error classes, for `instanceof`. */
export const errors: { TimeoutError: ErrorConstructor };

/**
 * Playwright's `AndroidSelector`: every field that is set must hold for a view to match.
 * A `RegExp` is matched against the whole value, as a string is: `/Network.+/`, not `/Network/`.
 */
export interface AndroidSelector {
  checkable?: boolean;
  checked?: boolean;
  /** The view's class name, whole or by pattern. */
  clazz?: string | RegExp;
  clickable?: boolean;
  depth?: number;
  /** The view's content description. */
  desc?: string | RegExp;
  enabled?: boolean;
  focusable?: boolean;
  focused?: boolean;
  hasChild?: { selector: AndroidSelector };
  hasDescendant?: { selector: AndroidSelector; maxDepth?: number };
  longClickable?: boolean;
  /** The package the view belongs to. */
  pkg?: string | RegExp;
  /** The view's resource id. */
  res?: string | RegExp;
  scrollable?: boolean;
  selected?: boolean;
  text?: string | RegExp;
}

/** Playwright's `AndroidKey`: the keys `press` takes, by Android's own names. */
export type AndroidKey =
  'Unknown' |
  'SoftLeft' |
  'SoftRight' |
  'Home' |
  'Back' |
  'Call' |
  'EndCall' |
  '0' |
  '1' |
  '2' |
  '3' |
  '4' |
  '5' |
  '6' |
  '7' |
  '8' |
  '9' |
  'Star' |
  '*' |
  'Pound' |
  '#' |
  'DialUp' |
  'DialDown' |
  'DialLeft' |
  'DialRight' |
  'DialCenter' |
  'VolumeUp' |
  'VolumeDown' |
  'Power' |
  'Camera' |
  'Clear' |
  'A' |
  'B' |
  'C' |
  'D' |
  'E' |
  'F' |
  'G' |
  'H' |
  'I' |
  'J' |
  'K' |
  'L' |
  'M' |
  'N' |
  'O' |
  'P' |
  'Q' |
  'R' |
  'S' |
  'T' |
  'U' |
  'V' |
  'W' |
  'X' |
  'Y' |
  'Z' |
  'Comma' |
  ',' |
  'Period' |
  '.' |
  'AltLeft' |
  'AltRight' |
  'ShiftLeft' |
  'ShiftRight' |
  'Tab' |
  '\\t' |
  'Space' |
  ' ' |
  'Sym' |
  'Explorer' |
  'Envelop' |
  'Enter' |
  'Del' |
  'Grave' |
  'Minus' |
  '-' |
  'Equals' |
  '=' |
  'LeftBracket' |
  '(' |
  'RightBracket' |
  ')' |
  'Backslash' |
  '\\' |
  'Semicolon' |
  ';' |
  'Apostrophe' |
  '`' |
  'Slash' |
  '/' |
  'At' |
  '@' |
  'Num' |
  'HeadsetHook' |
  'Focus' |
  'Plus' |
  'Menu' |
  'Notification' |
  'Search' |
  'MediaPlayPause' |
  'MediaStop' |
  'MediaNext' |
  'MediaPrevious' |
  'MediaRewind' |
  'MediaFastForward' |
  'MediaPlay' |
  'MediaPause' |
  'MediaClose' |
  'MediaEject' |
  'MediaRecord' |
  'ChannelUp' |
  'ChannelDown' |
  'AppSwitch' |
  'Assist' |
  'MediaAudioTrack' |
  'MediaTopMenu' |
  'MediaSkipForward' |
  'MediaSkipBackward' |
  'MediaStepForward' |
  'MediaStepBackward' |
  'Cut' |
  'Copy' |
  'Paste';

/** Playwright's `AndroidElementInfo`. */
export interface AndroidElementInfo {
  clazz: string;
  desc: string;
  res: string;
  pkg: string;
  text: string;
  bounds: { x: number; y: number; width: number; height: number };
  checkable: boolean;
  checked: boolean;
  clickable: boolean;
  enabled: boolean;
  focusable: boolean;
  focused: boolean;
  longClickable: boolean;
  scrollable: boolean;
  selected: boolean;
}

/** Playwright's `AndroidInput`: raw input that addresses the screen and not a view. */
export interface AndroidInput {
  /** A key press per character. */
  type(text: string): Promise<void>;
  press(key: AndroidKey): Promise<void>;
  tap(point: { x: number; y: number }): Promise<void>;
  /** From `from` through each of `segments`, `steps` moves per segment. */
  swipe(from: { x: number; y: number }, segments: { x: number; y: number }[], steps: number): Promise<void>;
  drag(from: { x: number; y: number }, to: { x: number; y: number }, steps: number): Promise<void>;
}

type AndroidDirection = 'down' | 'up' | 'left' | 'right';

/** Playwright's `AndroidWebView`: a web view an application on the device shows. */
export interface AndroidWebView {
  /** The process the view runs in, `-1` when its socket's name carries none. */
  pid(): number;
  pkg(): string;
  /** The page the view shows, connected to on first use. */
  page(): Promise<Page>;
  on(event: 'close', listener: () => void): void;
  once(event: 'close', listener: () => void): void;
  off(event: 'close', listener: () => void): void;
}

/** Playwright's `AndroidSocket`: a connection `androidDevice.open` made. */
export interface AndroidSocket {
  write(data: Buffer | Uint8Array): Promise<void>;
  close(): Promise<void>;
  /** `data` is a chunk the device sent; `close` comes once, at the end. */
  on(event: 'data', listener: (data: Buffer) => void): void;
  on(event: 'close', listener: () => void): void;
  once(event: 'data', listener: (data: Buffer) => void): void;
  once(event: 'close', listener: () => void): void;
  off(event: 'data' | 'close', listener: (...args: any[]) => void): void;
}

/** Playwright's `AndroidDevice`: a device behind an ADB server. */
export interface AndroidDevice {
  serial(): string;
  model(): string;
  /** How long a selector action waits for its view when given no timeout; the driver reads `0` as "look once". */
  setDefaultTimeout(timeout: number): void;
  readonly input: AndroidInput;
  /** Until a view matches. Playwright's driver does not read `state`, and waits for a match either way. */
  wait(selector: AndroidSelector, options?: { state?: 'gone'; timeout?: number }): Promise<void>;
  fill(selector: AndroidSelector, text: string, options?: { timeout?: number }): Promise<void>;
  press(selector: AndroidSelector, key: AndroidKey, options?: { timeout?: number }): Promise<void>;
  tap(selector: AndroidSelector, options?: { duration?: number; timeout?: number }): Promise<void>;
  longTap(selector: AndroidSelector, options?: { timeout?: number }): Promise<void>;
  drag(selector: AndroidSelector, dest: { x: number; y: number }, options?: { speed?: number; timeout?: number }): Promise<void>;
  fling(selector: AndroidSelector, direction: AndroidDirection, options?: { speed?: number; timeout?: number }): Promise<void>;
  pinchClose(selector: AndroidSelector, percent: number, options?: { speed?: number; timeout?: number }): Promise<void>;
  pinchOpen(selector: AndroidSelector, percent: number, options?: { speed?: number; timeout?: number }): Promise<void>;
  scroll(selector: AndroidSelector, direction: AndroidDirection, percent: number, options?: { speed?: number; timeout?: number }): Promise<void>;
  swipe(selector: AndroidSelector, direction: AndroidDirection, percent: number, options?: { speed?: number; timeout?: number }): Promise<void>;
  info(selector: AndroidSelector): Promise<AndroidElementInfo>;
  /** A connection to an ADB service on the device, `shell:logcat` for example. */
  open(command: string): Promise<AndroidSocket>;
  /** The web views the device had when last asked, twice a second. */
  webViews(): AndroidWebView[];
  /** The web view of `pkg`, or behind `socketName`, once there is one. */
  webView(selector: { pkg?: string; socketName?: string }, options?: { timeout?: number }): Promise<AndroidWebView>;
  on(event: 'webview', listener: (webView: AndroidWebView) => void): void;
  on(event: 'close', listener: (device: AndroidDevice) => void): void;
  once(event: 'webview', listener: (webView: AndroidWebView) => void): void;
  once(event: 'close', listener: (device: AndroidDevice) => void): void;
  off(event: 'webview' | 'close', listener: (...args: any[]) => void): void;
  waitForEvent(
    event: 'webview',
    optionsOrPredicate?: ((webView: AndroidWebView) => boolean) | { predicate?: (webView: AndroidWebView) => boolean; timeout?: number },
  ): Promise<AndroidWebView>;
  waitForEvent(
    event: 'close',
    optionsOrPredicate?: ((device: AndroidDevice) => boolean) | { predicate?: (device: AndroidDevice) => boolean; timeout?: number },
  ): Promise<AndroidDevice>;
  /** Everything `command` wrote in the device's shell. */
  shell(command: string): Promise<Buffer>;
  /** The screen as a PNG, also written to `path` when one is given. */
  screenshot(options?: { path?: string }): Promise<Buffer>;
  /** Write a file to the device. `mode` is `0o644` when absent. */
  push(file: string | Buffer | Uint8Array, path: string, options?: { mode?: number }): Promise<void>;
  /** Install an APK. `args` go to `cmd package install`, `-r -t -S` when absent. */
  installApk(file: string | Buffer | Uint8Array, options?: { args?: string[] }): Promise<void>;
  /**
   * Start the browser `pkg`, `com.android.chrome` when absent, afresh with
   * `args` on its command line, and return its context: the one the device has.
   */
  launchBrowser(options?: BrowserContextOptions & { pkg?: string; args?: string[] }): Promise<BrowserContext>;
  close(): Promise<void>;
}

/** Playwright's `Android`, there `playwright._android`. */
export interface Android {
  /** The usable devices of the ADB server at `host:port`, `127.0.0.1:5037` when absent. */
  devices(options?: { host?: string; port?: number; omitDriverInstall?: boolean }): Promise<AndroidDevice[]>;
  /** The default timeout of every device listed from now on. */
  setDefaultTimeout(timeout: number): void;
  /**
   * Rejects: the endpoint is a Playwright server, whose protocol ferridriver does not speak.
   * Reach a device on another machine through its ADB server with `devices({ host, port })`.
   */
  connect(endpoint: string, options?: object): Promise<AndroidDevice>;
  /** Rejects, for the reason `connect` gives. */
  launchServer(options?: object): Promise<never>;
}

export const _android: Android;

/** The module object is the `test` function itself, as in Playwright. */
declare const frameworkModule: TestType;
export default frameworkModule;

// ── Expect ───────────────────────────────────────────────────────────

export interface ExpectMatcherOptions {
  timeout?: number;
  signal?: AbortSignal;
}

export interface TextMatcherOptions extends ExpectMatcherOptions {
  ignoreCase?: boolean;
  useInnerText?: boolean;
}

export interface ScreenshotAssertionOptions {
  threshold?: number;
  maxDiffPixels?: number;
  maxDiffPixelRatio?: number;
  animations?: 'disabled' | 'allow';
  caret?: 'hide' | 'initial';
  scale?: 'css' | 'device';
  /** One stylesheet or several, applied before the capture. */
  stylePath?: string | string[];
  /** Playwright takes locators; a bare selector string works too. */
  mask?: (string | Locator)[];
  maskColor?: string;
  clip?: { x: number; y: number; width: number; height: number };
  /** Page subject only, as in Playwright. */
  fullPage?: boolean;
  /** Keep the capture transparent where the page paints no background. */
  omitBackground?: boolean;
  /** Overall budget for the assertion, including its retries. */
  timeout?: number;
  signal?: AbortSignal;
}

/** How `toMatchSnapshot` compares a `Buffer` holding an image. */
export interface SnapshotComparisonOptions {
  maxDiffPixelRatio?: number;
  maxDiffPixels?: number;
  threshold?: number;
}

export interface GenericMatchers {
  toBe(expected: unknown): void;
  toEqual(expected: unknown): void;
  toStrictEqual(expected: unknown): void;
  toBeNull(): void;
  toBeUndefined(): void;
  toBeDefined(): void;
  toBeTruthy(): void;
  toBeFalsy(): void;
  toBeNaN(): void;
  toBeCloseTo(expected: number, numDigits?: number): void;
  toBeGreaterThan(expected: number): void;
  toBeGreaterThanOrEqual(expected: number): void;
  toBeLessThan(expected: number): void;
  toBeLessThanOrEqual(expected: number): void;
  toContain(expected: unknown): void;
  toContainEqual(expected: unknown): void;
  toHaveLength(length: number): void;
  toHaveProperty(path: string | Array<string | number>, value?: unknown): void;
  toMatch(pattern: string | RegExp): void;
  toMatchObject(subset: object): void;
  toBeInstanceOf(ctor: Function): void;
  toThrow(matcher?: string | RegExp | Function | { message?: string | RegExp; name?: string }): void | Promise<void>;
  toThrowError(matcher?: string | RegExp | Function | { message?: string | RegExp; name?: string }): void | Promise<void>;
  toMatchSnapshot(name: string | ReadonlyArray<string>, options?: SnapshotComparisonOptions): void;
  toMatchSnapshot(options?: SnapshotComparisonOptions & { name?: string | ReadonlyArray<string> }): void;
}

export interface WebFirstMatchers {
  toBeVisible(options?: ExpectMatcherOptions & { visible?: boolean }): Promise<void>;
  toBeHidden(options?: ExpectMatcherOptions): Promise<void>;
  toBeEnabled(options?: ExpectMatcherOptions & { enabled?: boolean }): Promise<void>;
  toBeDisabled(options?: ExpectMatcherOptions): Promise<void>;
  toBeChecked(options?: ExpectMatcherOptions & { checked?: boolean; indeterminate?: boolean }): Promise<void>;
  toBeEditable(options?: ExpectMatcherOptions & { editable?: boolean }): Promise<void>;
  toBeAttached(options?: ExpectMatcherOptions & { attached?: boolean }): Promise<void>;
  toBeEmpty(options?: ExpectMatcherOptions): Promise<void>;
  toBeFocused(options?: ExpectMatcherOptions): Promise<void>;
  toBeInViewport(options?: ExpectMatcherOptions & { ratio?: number }): Promise<void>;
  toHaveText(expected: string | RegExp | Array<string | RegExp>, options?: TextMatcherOptions): Promise<void>;
  toContainText(expected: string | RegExp | Array<string | RegExp>, options?: TextMatcherOptions): Promise<void>;
  toHaveTexts(expected: Array<string | RegExp>, options?: ExpectMatcherOptions): Promise<void>;
  toContainTexts(expected: Array<string | RegExp>, options?: ExpectMatcherOptions): Promise<void>;
  toHaveValue(expected: string | RegExp, options?: ExpectMatcherOptions): Promise<void>;
  toHaveValues(expected: Array<string | RegExp>, options?: ExpectMatcherOptions): Promise<void>;
  toHaveAttribute(name: string, value: string | RegExp, options?: ExpectMatcherOptions & { ignoreCase?: boolean }): Promise<void>;
  toHaveAttribute(name: string, options?: ExpectMatcherOptions): Promise<void>;
  toHaveClass(expected: string | RegExp | Array<string | RegExp>, options?: ExpectMatcherOptions): Promise<void>;
  toContainClass(expected: string | ReadonlyArray<string>, options?: ExpectMatcherOptions): Promise<void>;
  toHaveCSS(name: string, value: string | RegExp, options?: ExpectMatcherOptions & { pseudo?: 'before' | 'after' }): Promise<void>;
  toHaveId(expected: string | RegExp, options?: ExpectMatcherOptions): Promise<void>;
  toHaveRole(role: string, options?: ExpectMatcherOptions): Promise<void>;
  toHaveAccessibleName(expected: string | RegExp, options?: ExpectMatcherOptions & { ignoreCase?: boolean }): Promise<void>;
  toHaveAccessibleDescription(expected: string | RegExp, options?: ExpectMatcherOptions & { ignoreCase?: boolean }): Promise<void>;
  toHaveAccessibleErrorMessage(expected: string | RegExp, options?: ExpectMatcherOptions & { ignoreCase?: boolean }): Promise<void>;
  toHaveJSProperty(name: string, value: unknown, options?: ExpectMatcherOptions): Promise<void>;
  toHaveCount(count: number, options?: ExpectMatcherOptions): Promise<void>;
  // ferridriver extension: a locator's text content as the snapshot.
  toMatchSnapshot(name?: string | ReadonlyArray<string>, options?: SnapshotComparisonOptions): Promise<void>;
  toHaveScreenshot(name: string | ReadonlyArray<string>, options?: ScreenshotAssertionOptions): Promise<void>;
  toHaveScreenshot(options?: ScreenshotAssertionOptions & { name?: string | ReadonlyArray<string> }): Promise<void>;
  toMatchAriaSnapshot(expected: string, options?: ExpectMatcherOptions): Promise<void>;
  toMatchAriaSnapshot(options?: ExpectMatcherOptions & { name?: string }): Promise<void>;
}

export interface PageMatchers {
  toHaveTitle(expected: string | RegExp, options?: ExpectMatcherOptions): Promise<void>;
  toContainTitle(expected: string, options?: ExpectMatcherOptions): Promise<void>;
  toHaveURL(expected: string | RegExp, options?: ExpectMatcherOptions & { ignoreCase?: boolean }): Promise<void>;
  toContainURL(expected: string, options?: ExpectMatcherOptions): Promise<void>;
  toHaveScreenshot(name: string | ReadonlyArray<string>, options?: ScreenshotAssertionOptions): Promise<void>;
  toHaveScreenshot(options?: ScreenshotAssertionOptions & { name?: string | ReadonlyArray<string> }): Promise<void>;
  toMatchAriaSnapshot(expected: string, options?: ExpectMatcherOptions): Promise<void>;
  toMatchAriaSnapshot(options?: ExpectMatcherOptions & { name?: string }): Promise<void>;
}

export interface APIResponseMatchers {
  toBeOK(): void;
}

// Every value matcher works on every receiver at runtime, but a
// Locator / Page / APIResponse subject only TYPES the six Playwright
// allows (`AllowedGenericMatchers`, types/test.d.ts:8842) — the rest
// would be a mistake on a handle rather than on its value.
export type AllowedGenericMatchers = Pick<
  GenericMatchers,
  'toBe' | 'toBeDefined' | 'toBeFalsy' | 'toBeNull' | 'toBeTruthy' | 'toBeUndefined'
>;

export type LocatorAssertions = WebFirstMatchers &
  AllowedGenericMatchers & { not: WebFirstMatchers & AllowedGenericMatchers };
export type PageAssertions = PageMatchers & AllowedGenericMatchers & { not: PageMatchers & AllowedGenericMatchers };
export type APIResponseAssertions = APIResponseMatchers &
  AllowedGenericMatchers & { not: APIResponseMatchers & AllowedGenericMatchers };
// `.resolves` / `.rejects` settle the subject first, so every matcher
// under them returns a Promise and must be awaited. The settled value is
// dispatched afresh, so a promise resolving to a Locator reaches the
// Locator matchers — the same rule Playwright's `MakeMatchers` applies to
// `Awaited<T>`.
export type Promisified<T> = {
  [K in keyof T]: T[K] extends (...args: infer A) => unknown ? (...args: A) => Promise<void> : T[K];
};

// The `[T] extends [X]` form is deliberate: a naked type parameter
// distributes, and `Awaited<Promise<never>>` is `never`, which would
// distribute to `never` and leave the chain with no matchers at all.
export type MatchersFor<T> = [T] extends [Locator]
  ? WebFirstMatchers & AllowedGenericMatchers
  : [T] extends [Page]
    ? PageMatchers & AllowedGenericMatchers
    : [T] extends [APIResponse]
      ? APIResponseMatchers & AllowedGenericMatchers
      : GenericMatchers;

export type SettledAssertions<T = unknown> = Promisified<MatchersFor<T>> & {
  not: Promisified<MatchersFor<T>>;
};

export type ValueAssertions<T = unknown> = GenericMatchers & {
  not: GenericMatchers;
  resolves: SettledAssertions<Awaited<T>>;
  rejects: SettledAssertions;
};

/// Playwright: `expect(actual, messageOrOptions?: string | { message?: string })`.
export type ExpectMessage = string | { message?: string };

export type PollAssertions = Promisified<GenericMatchers> & {
  toSatisfy(predicate: (value: unknown) => boolean): Promise<void>;
  not: PollAssertions;
};

/// The `this` a custom matcher body reads.
export interface MatcherState {
  readonly isNot: boolean;
  readonly isSoft: boolean;
  readonly promise: '' | 'resolves' | 'rejects';
  readonly timeout: number;
  readonly utils: {
    printReceived(value: unknown): string;
    printExpected(value: unknown): string;
    stringify(value: unknown): string;
    matcherHint(name: string, ...rest: unknown[]): string;
  };
  /// Present for jest compatibility; calling it throws, as upstream.
  equals(...args: unknown[]): boolean;
}

export interface MatcherReturn {
  pass: boolean;
  message?: string | (() => string);
  expected?: unknown;
  actual?: unknown;
  log?: string[];
}

export type MatcherFunction = (
  this: MatcherState,
  received: any,
  ...args: any[]
) => MatcherReturn | Promise<MatcherReturn>;

/// A registered matcher as it is called: the receiver is bound, and an
/// async body makes the call awaitable.
export type ToUserMatchers<E> = {
  [K in keyof E]: E[K] extends (this: any, received: any, ...args: infer A) => infer R
    ? (...args: A) => R extends Promise<unknown> ? Promise<void> : void
    : never;
};

type MergedMatchers<List> = List extends [ExpectBase<infer E>, ...infer Rest] ? E & MergedMatchers<Rest> : {};

/// Every registered matcher is published as an asymmetric one too, so it
/// can stand in for a value inside `toEqual` / `toMatchObject`.
export type ToUserAsymmetric<E> = {
  [K in keyof E]: E[K] extends (this: any, received: any, ...args: infer A) => unknown ? (...args: A) => unknown : never;
};

/// Custom matchers reach `.`, `.not`, `.resolves` and `.rejects`, the
/// same four places a built-in does.
type UserChain<E> = ToUserMatchers<E> & { not: ToUserMatchers<E> };
type SettledUser<E> = Promisified<ToUserMatchers<E>> & { not: Promisified<ToUserMatchers<E>> };

export interface ExpectBase<E = {}> {
  (locator: Locator, messageOrOptions?: ExpectMessage): LocatorAssertions & UserChain<E>;
  (page: Page, messageOrOptions?: ExpectMessage): PageAssertions & UserChain<E>;
  (response: APIResponse, messageOrOptions?: ExpectMessage): APIResponseAssertions & UserChain<E>;
  (fn: () => unknown | Promise<unknown>, messageOrOptions?: ExpectMessage): ValueAssertions &
    ToUserMatchers<E> & {
      toPass(options?: { timeout?: number; intervals?: number[] }): Promise<void>;
      not: GenericMatchers &
        ToUserMatchers<E> & { toPass(options?: { timeout?: number; intervals?: number[] }): Promise<void> };
    };
  <T>(value: T, messageOrOptions?: ExpectMessage): ValueAssertions<T> &
    UserChain<E> & {
      resolves: SettledAssertions<Awaited<T>> & SettledUser<E>;
      rejects: SettledAssertions & SettledUser<E>;
    };

  /// Register custom matchers. The result carries them; a name that is
  /// not a built-in also becomes available on THIS expect, so
  /// `expect.extend({...})` works without capturing the return value.
  extend<M extends Record<string, MatcherFunction>>(matchers: M): Expect<E & M>;
  /// A new expect with these defaults — the receiver is unchanged.
  configure(configuration: { message?: string; timeout?: number; soft?: boolean }): Expect<E>;
  /// Jest compatibility; answers an empty object.
  getState(): Record<string, unknown>;
  /// The soft expect: failures are recorded rather than thrown.
  readonly soft: Expect<E>;
  poll(
    fn: () => unknown | Promise<unknown>,
    messageOrOptions?: string | { message?: string; timeout?: number; intervals?: number[] },
  ): PollAssertions;
  any(ctor: Function): unknown;
  anything(): unknown;
  arrayContaining(items: unknown[]): unknown;
  objectContaining(subset: object): unknown;
  stringContaining(substring: string): unknown;
  stringMatching(pattern: string | RegExp): unknown;
  closeTo(value: number, numDigits?: number): unknown;
  arrayOf(sample: unknown): unknown;
  not: {
    any(ctor: Function): unknown;
    anything(): unknown;
    arrayContaining(items: unknown[]): unknown;
    objectContaining(subset: object): unknown;
    stringContaining(substring: string): unknown;
    stringMatching(pattern: string | RegExp): unknown;
    closeTo(value: number, numDigits?: number): unknown;
    arrayOf(sample: unknown): unknown;
  } & ToUserAsymmetric<E>;
}

/// `expect` itself: the assertion factory plus every asymmetric matcher,
/// including the ones `extend` registered.
export type Expect<E = {}> = ExpectBase<E> & ToUserAsymmetric<E>;

export const expect: Expect;

/// One expect exposing every custom matcher of the expects passed in.
export function mergeExpects<List extends unknown[]>(...expects: List): Expect<MergedMatchers<List>>;

// ── Browser surface (QuickJS bindings over the Rust core) ────────────

export type LoadState = 'load' | 'domcontentloaded' | 'networkidle' | 'commit';

export interface SetContentOptions extends TimeoutOption {
  /** When the content counts as set. Defaults to `load`. */
  waitUntil?: LoadState;
}

export interface WaitForNavigationOptions extends TimeoutOption {
  /** Only a navigation to a URL this matches ends the wait. */
  url?: string | RegExp;
  /** How far the new document has to get. Defaults to `load`. */
  waitUntil?: LoadState;
}

export interface GotoOptions {
  timeout?: number;
  signal?: AbortSignal;
  waitUntil?: 'load' | 'domcontentloaded' | 'networkidle' | 'commit';
  referer?: string;
}

export interface ClickOptions {
  button?: 'left' | 'right' | 'middle';
  clickCount?: number;
  delay?: number;
  position?: { x: number; y: number };
  modifiers?: Array<'Alt' | 'Control' | 'ControlOrMeta' | 'Meta' | 'Shift'>;
  force?: boolean;
  noWaitAfter?: boolean;
  /** How many moves bring the pointer to the element. One by default. */
  steps?: number;
  trial?: boolean;
  timeout?: number;
  signal?: AbortSignal;
  scroll?: 'auto' | 'none';
}

export interface FillOptions {
  force?: boolean;
  noWaitAfter?: boolean;
  timeout?: number;
  signal?: AbortSignal;
}

export interface TimeoutOption {
  timeout?: number;
  signal?: AbortSignal;
}

export interface SelectorReadOptions extends TimeoutOption {
  // More than one match throws; unset, the context's strictSelectors decides.
  strict?: boolean;
}

export interface EvaluateOptions {
  /** Pass functions inside `arg` to the page, which calls back into them. */
  exposeFunctions?: boolean;
}

export interface WaitForSelectorOptions extends TimeoutOption {
  state?: 'attached' | 'detached' | 'visible' | 'hidden';
  // More than one match throws; without it the first match is taken.
  strict?: boolean;
}

export interface LocatorScreenshotOptions extends TimeoutOption {
  animations?: 'disabled' | 'allow';
  caret?: 'hide' | 'initial';
  mask?: Locator[];
  maskColor?: string;
  omitBackground?: boolean;
  path?: string;
  quality?: number;
  scale?: 'css' | 'device';
  style?: string;
  type?: 'png' | 'jpeg' | 'webp';
}

export interface ScreenshotOptions extends LocatorScreenshotOptions {
  clip?: { x: number; y: number; width: number; height: number };
  fullPage?: boolean;
}

/** Options for `page.pdf`. A size is CSS pixels as a number, or a string with a unit: `px`, `in`, `cm`, `mm`. */
export interface PDFOptions {
  displayHeaderFooter?: boolean;
  footerTemplate?: string;
  /** `Letter` by default. Wins over `width` and `height`. */
  format?: string;
  headerTemplate?: string;
  height?: string | number;
  landscape?: boolean;
  margin?: { top?: string | number; right?: string | number; bottom?: string | number; left?: string | number };
  outline?: boolean;
  /** Such as `1-5, 8, 11-13`. Empty prints all pages. */
  pageRanges?: string;
  path?: string;
  preferCSSPageSize?: boolean;
  printBackground?: boolean;
  /** Between 0.1 and 2. */
  scale?: number;
  tagged?: boolean;
  width?: string | number;
}

/** Severity tier assigned by axe-core to a failing rule. */
export type AccessibilityImpact = 'minor' | 'moderate' | 'serious' | 'critical';

/** Options for `page.checkAccessibility`. */
export interface AccessibilityAuditOptions {
  /** CSS selectors to audit. Omitted or empty audits the whole document. */
  include?: string[];
  /** Subtrees to leave out, for regions the page does not own. */
  exclude?: string[];
  /**
   * Rule tags to run, such as `wcag2a` or `best-practice`. Omitted or
   * empty runs every rule axe-core has.
   */
  tags?: string[];
  /** Specific axe-core rule IDs to disable (`rules: { [id]: { enabled: false } }`). */
  disableRules?: string[];
  /** Drop violations whose impact is below this minimum threshold. */
  minImpact?: AccessibilityImpact;
}

/** Alias of {@link AccessibilityAuditOptions}. */
export type AccessibilityOptions = AccessibilityAuditOptions;

/** One element a rule had something to say about. */
export interface AccessibilityNode {
  /** CSS selectors locating the element, outermost frame first. */
  target: string[];
  html: string;
  /** Why the rule fired here, in axe-core's words. */
  failureSummary: string;
}

/** One rule's verdict, with the elements behind it. */
export interface AccessibilityRule {
  id: string;
  /** `minor`, `moderate`, `serious` or `critical`. */
  impact?: string | null;
  help: string;
  helpUrl: string;
  /** Which standards the rule belongs to (`wcag2a`, `best-practice`). */
  tags: string[];
  nodes: AccessibilityNode[];
}

/**
 * What axe-core found. Four outcomes, not two: `incomplete` is a
 * question axe could not settle without a human, which is not a pass.
 */
export interface AccessibilityReport {
  violations: AccessibilityRule[];
  passes: AccessibilityRule[];
  incomplete: AccessibilityRule[];
  inapplicable: AccessibilityRule[];
  /** The engine that produced this, e.g. `axe-core/4.12.1`. */
  engine: string;
  /** Weighted 0–100 Lighthouse accessibility category score, or `null` when no rules were decided. */
  lighthouseScore?: number | null;
}

/** Lighthouse category for `page.checkPageQuality`. */
export type PageQualityCategory = 'seo' | 'best-practices';

/** How Lighthouse displays and scores an audit result. */
export type ScoreDisplayMode = 'binary' | 'informative' | 'not-applicable';

/** Options for `page.checkPageQuality`. */
export interface PageQualityOptions {
  /**
   * Lighthouse audit ids to run, e.g. `meta-description`. Omitted or
   * empty runs every audit matching `categories` and not listed in `exclude`.
   */
  only?: string[];
  /** Audit ids to skip. */
  exclude?: string[];
  /** Restrict to specific Lighthouse categories. Empty includes all categories. */
  categories?: PageQualityCategory[];
  /** Whether to keep `not-applicable` audits in `report.audits`. Defaults to `true`. */
  includeNotApplicable?: boolean;
}

/** One element an audit objected to. */
export interface PageAuditItem {
  /** A CSS selector locating the element. */
  selector: string;
  /** The element's opening tag, header, or URL, truncated. */
  snippet: string;
  /**
   * Whatever the audit has to say about this element: the offending
   * link text, the two aspect ratios, the size it should have been.
   */
  detail: string;
}

/** One audit's verdict. */
export interface PageAuditResult {
  /** Lighthouse's own audit id, e.g. `image-aspect-ratio`. */
  id: string;
  category: PageQualityCategory;
  /** Lighthouse's title for the state this audit is in. */
  title: string;
  passed: boolean;
  /** Why it failed, where the audit has more to say than its title. */
  explanation?: string | null;
  /** The elements behind a failure, which is the part anyone acts on. */
  items: PageAuditItem[];
  /** Scoring display mode (`binary`, `informative`, or `not-applicable`). */
  scoreDisplayMode: ScoreDisplayMode;
  /** Normalized Lighthouse score (`0.0..=1.0`), omitted for informative/N/A audits. */
  score?: number;
  /** Lighthouse category weight for weighted category scoring. */
  weight: number;
  /** Documentation URL explaining how to resolve failures. */
  helpUrl?: string;
}

/** Aggregate 0–100 Lighthouse category scores computed from a {@link PageQualityReport}. */
export interface PageQualityScores {
  seo?: number;
  bestPractices?: number;
  /** Advisory 0–100 score across the five security header checks. */
  security?: number;
}

/** Counts of audits by verdict bucket. */
export interface PageQualitySummary {
  passed: number;
  failed: number;
  informative: number;
  notApplicable: number;
}

/**
 * Combined verdicts, category scores, and summary counts from running
 * Lighthouse SEO, Best Practices, and Security header audits.
 */
export interface PageQualityReport {
  audits: PageAuditResult[];
  scores: PageQualityScores;
  summary: PageQualitySummary;
}

/** Lighthouse scoring and Lantern throttling preset. */
export type ScoringPreset = 'mobile' | 'desktop';

/** Options for `page.analyzePerformance`. */
export interface PerformanceOptions {
  /** Optional URL to navigate to while tracing. */
  url?: string;
  /** Reload the current page while tracing when `url` is omitted. Defaults to `false`. */
  reload?: boolean;
  /** Lighthouse scoring and Lantern throttling preset. Defaults to `'mobile'`. */
  preset?: ScoringPreset;
  /** Collect V8 JS and Blink CSS coverage during the trace for unused code insights. */
  includeCoverage?: boolean;
  /** Enable Blink CSS selector statistics during the trace for `SlowCSSSelector`. */
  includeSelectorStats?: boolean;
  /** Optional sandbox-writable file path to save the raw Chrome trace JSON bytes to. */
  saveTracePath?: string;
  /** Number of `requestAnimationFrame` cycles to wait after load before stopping the trace. Defaults to `2`. */
  settleFrames?: number;
  /** Optional custom Chrome trace categories override. */
  categories?: string[];
}

/** Per-URL code coverage summary passed to `analyzeTrace`. */
export interface CoverageEntrySummary {
  url: string;
  totalBytes?: number;
  usedBytes?: number;
  unusedBytes?: number;
}

/** Optional JS and CSS coverage data passed to `analyzeTrace`. */
export interface TraceCoverageData {
  js?: CoverageEntrySummary[];
  css?: CoverageEntrySummary[];
}

/** Options for standalone `analyzeTrace(trace, options?)`. */
export interface AnalyzeTraceOptions {
  preset?: ScoringPreset;
  coverage?: TraceCoverageData;
}

/** Core Web Vitals and load metrics extracted from a Chrome trace. */
export interface PerformanceMetrics {
  firstPaint: number | null;
  firstContentfulPaint: number | null;
  largestContentfulPaint: number | null;
  domContentLoaded: number | null;
  load: number | null;
  cumulativeLayoutShift: number;
  /** Longest interaction duration in milliseconds (INP). */
  interactionToNextPaint: number | null;
  timeToFirstByte?: number;
  totalBlockingTime?: number;
  timeToInteractive?: number;
  maxPotentialFid?: number;
  totalRequests: number;
  totalTransferBytes: number;
}

/** Lighthouse v10/v12 Performance category score and per-metric sub-scores. */
export interface PerformanceScore {
  preset: ScoringPreset;
  /** Weighted score in `0..=100`, re-normalized over available metrics. */
  overall: number;
  /** First Contentful Paint score in `0.0..=1.0`. */
  fcp?: number;
  /** Largest Contentful Paint score in `0.0..=1.0`. */
  lcp?: number;
  /** Total Blocking Time score in `0.0..=1.0`. */
  tbt?: number;
  /** Cumulative Layout Shift score in `0.0..=1.0`. */
  cls?: number;
  /** Speed Index score in `0.0..=1.0`. */
  si?: number;
}

/** Lantern simulated metric projections under a standard throttling preset. */
export interface SimulatedMetrics {
  preset: string;
  fcpMs?: number;
  lcpMs?: number;
  tbtMs?: number;
}

/** A top-level main-thread task exceeding 50 ms. */
export interface LongTask {
  startMs: number;
  durationMs: number;
  blockingMs: number;
  url?: string;
}

/** Self-time attributed to one Lighthouse main-thread work category. */
export interface MainThreadCategory {
  category: string;
  durationMs: number;
}

/** JavaScript execution and parse/compile time attributed to one script URL. */
export interface ScriptBootup {
  url: string;
  totalMs: number;
  scriptingMs: number;
  scriptParseCompileMs: number;
}

/** One pass/fail condition inside a {@link PerformanceInsight}. */
export interface PerformanceInsightCheck {
  name: string;
  passed: boolean;
  detail: string;
}

/** A specific offender found by a {@link PerformanceInsight}. */
export interface PerformanceInsightItem {
  label: string;
  value: number;
  unit: string;
  url?: string;
  selector?: string;
  wastedBytes?: number;
  wastedMs?: number;
}

/** One DevTools-style performance insight derived from a Chrome trace. */
export interface PerformanceInsight {
  key: string;
  title: string;
  description: string;
  severity: 'pass' | 'informative' | 'fail';
  checks: PerformanceInsightCheck[];
  metrics: Array<[string, number]>;
  items: PerformanceInsightItem[];
}

/** Where a request's time went, in milliseconds. */
export interface PerformanceRequestPhases {
  queueingMs: number;
  dnsMs: number;
  connectMs: number;
  sslMs: number;
  waitingMs: number;
  downloadMs: number;
}

/** One resolved network request in the trace waterfall. */
export interface PerformanceRequestSummary {
  url: string;
  method: string;
  status: number;
  mimeType: string;
  protocol: string;
  transferBytes: number;
  durationMs: number;
  serverResponseMs: number;
  renderBlocking: boolean;
  startMs: number;
  phases: PerformanceRequestPhases;
}

/** Full performance analysis report returned by `page.analyzePerformance()` and `analyzeTrace()`. */
export interface PerformanceReport {
  url: string;
  /** Wall time the trace covers, in milliseconds. */
  durationMs: number;
  eventCount: number;
  metrics: PerformanceMetrics;
  score?: PerformanceScore;
  /** What `score` would be from the observed metrics alone. */
  observedScore?: PerformanceScore;
  /** Whether `score` rates the simulated metrics rather than the observed ones. */
  scoreIsSimulated: boolean;
  simulated?: SimulatedMetrics;
  longTasks: LongTask[];
  mainThreadBreakdown: MainThreadCategory[];
  bootupTime: ScriptBootup[];
  insights: PerformanceInsight[];
  /** The resolved waterfall, slowest first. */
  requests: PerformanceRequestSummary[];
}

/** Top-level Lighthouse category selector for `page.audit`. */
export type AuditCategorySelection = 'performance' | 'accessibility' | 'best-practices' | 'seo';

/** Unified 0–100 Lighthouse category scores across all audit categories. */
export interface AuditScores {
  performance?: number;
  accessibility?: number;
  bestPractices?: number;
  seo?: number;
  security?: number;
}

/** Core Web Vitals and accessibility counts evaluated alongside category scores. */
export interface AuditMetrics {
  lcpMs?: number;
  fcpMs?: number;
  tbtMs?: number;
  cls?: number;
  a11yViolations?: number;
}

/** Thresholds for gating CI runs or regression checks against an {@link AuditReport}. */
export interface AuditBudget {
  minPerformance?: number;
  minAccessibility?: number;
  minBestPractices?: number;
  minSeo?: number;
  minSecurity?: number;
  maxLcpMs?: number;
  maxFcpMs?: number;
  maxTbtMs?: number;
  maxCls?: number;
  maxA11yViolations?: number;
}

/** One threshold exceeded when evaluating an {@link AuditBudget}. */
export interface BudgetViolation {
  metric: string;
  actual: string;
  threshold: string;
}

/** Options for `page.audit`. */
export interface AuditOptions {
  /** Optional URL to navigate to before/during auditing. */
  url?: string;
  /** Whether to reload when `url` is omitted. Defaults to `true` when `performance` is selected and `url` is omitted. */
  reload?: boolean;
  /** Lighthouse performance scoring preset. Defaults to `'mobile'`. */
  preset?: ScoringPreset;
  /** Categories to include. Omitted or empty runs all four. */
  categories?: AuditCategorySelection[];
  /** Collect JS & CSS coverage during the performance trace. */
  includeCoverage?: boolean;
  /** Enable Blink CSS selector stats during the performance trace. */
  includeSelectorStats?: boolean;
  /** Optional sandbox-writable path to write the raw Chrome performance trace JSON. */
  saveTracePath?: string;
  /** Options forwarded to `page.checkAccessibility`. */
  accessibility?: AccessibilityOptions;
  /** Options forwarded to `page.checkPageQuality`. */
  pageQuality?: PageQualityOptions;
  /** Optional CI budget thresholds evaluated against the combined scores and Core Web Vitals. */
  budget?: AuditBudget;
  /**
   * Audit at the preset's Lighthouse viewport (`412x823` mobile, `1350x940` desktop) and restore
   * the page's own afterwards. Defaults to `true`.
   */
  emulateViewport?: boolean;
}

/** Combined report returned by `page.audit()`. */
export interface AuditReport {
  url: string;
  preset: ScoringPreset;
  scores: AuditScores;
  metrics?: AuditMetrics;
  performance?: PerformanceReport;
  accessibility?: AccessibilityReport;
  accessibilityError?: string;
  pageQuality?: PageQualityReport;
  budgetViolations: BudgetViolation[];
  /** `true` when no configured budget thresholds were violated (or when no budget was supplied). */
  passedBudget: boolean;
}

/** One callable a page exposes about itself. */
export interface PageTool {
  name: string;
  description: string;
  /** The JSON schema its input has to satisfy, as the page wrote it. */
  inputSchema: Record<string, unknown>;
  annotations?: Record<string, unknown>;
}

/** One group of them. */
export interface PageToolGroup {
  name: string;
  description?: string;
  tools: PageTool[];
}

/** Hints a page attaches to a WebMCP tool. Only hints that are set appear. */
export interface WebMCPAnnotations {
  readOnly?: boolean;
  untrustedContent?: boolean;
  consequential?: boolean;
  debugging?: boolean;
  /** A declarative form tool that submits itself instead of waiting for the user. */
  autosubmit?: boolean;
}

/** A tool registered through `document.modelContext` or a `<form toolname>`. */
export interface WebMCPTool {
  name: string;
  title?: string;
  description: string;
  inputSchema?: Record<string, unknown>;
  annotations?: WebMCPAnnotations;
  /** The origin of the document that registered the tool. */
  origin?: string;
  /** Registered by a `<form toolname>` rather than by script. */
  declarative?: boolean;
  /** The frame that registered the tool, as it was when the tools were listed. */
  frame: { name: string; url: string };
}

export interface WebMCPOptions {
  timeout?: number;
  /** Also reach the tools of descendant frames, not only this frame's. */
  allFrames?: boolean;
}

/**
 * The WebMCP tools a frame registers. A call that outlives its timeout is
 * canceled in the page: the tool's `AbortSignal` aborts.
 */
export interface WebMCP {
  tools(options?: WebMCPOptions): Promise<WebMCPTool[]>;
  callTool(name: string, input?: Record<string, unknown>, options?: WebMCPOptions): Promise<unknown>;
  /** Resolve once a tool named `name` is registered. */
  waitForTool(name: string, options?: WebMCPOptions): Promise<WebMCPTool>;
}

/**
 * One object as every heap-snapshot list reports it.
 */
export interface HeapNode {
  id: number;
  /**
   * What DevTools shows: a concatenated string assembled from its
   * pieces, a plain object named after the properties it carries.
   */
  name: string;
  /**
   * Edges from a user root, or a number past every real distance for an
   * object only the system can reach.
   */
  distance: number;
  /** The object's offset in the snapshot's flat node array. */
  nodeIndex: number;
  retainedSize: number;
  selfSize: number;
  type: string;
  canBeQueried: boolean;
  detachedDOMTreeNode: boolean;
}

/** One reference, with the object at the other end of it. */
export interface HeapEdge {
  /** The property, element index or internal slot it sits in. */
  name: string;
  node: HeapNode;
  type: string;
  edgeIndex: number;
}

/** Everything known about one object. */
export interface HeapObject {
  id: number;
  name: string;
  type: string;
  nodeIndex: number;
  /**
   * `0` attached, `1` reachable from a detached node, `2` detached,
   * after propagation through the graph.
   */
  detachedness: number;
  selfSize: number;
  retainedSize: number;
  distance: number;
  edgeCount: number;
  retainerCount: number;
}

/** One step of the chain from an object up to the root. */
export interface HeapDominator {
  nodeId: number;
  nodeIndex: number;
  nodeName: string;
  retainedSize: number;
  selfSize: number;
}

/** One retaining edge, with everything IT is retained by. */
export interface HeapRetainingEdge {
  edgeIndex: number;
  edgeName: string;
  edgeType: string;
  nodeId: number;
  nodeIndex: number;
  nodeName: string;
  distance: number;
  children: HeapRetainingEdge[];
}

/** Which bound stopped the search, so a truncated answer says so. */
export interface HeapPathLimitsReached {
  depth: boolean;
  nodes: boolean;
  siblings: boolean;
}

/** Everything holding one object, and what the search gave up on. */
export interface HeapRetainingPaths {
  paths: HeapRetainingEdge[];
  limitsReached: HeapPathLimitsReached;
}

/**
 * How far a retaining-path search may go. Omitted fields keep the
 * defaults DevTools sends: 30, 5000, 100.
 */
export interface HeapRetainingPathOptions {
  maxDepth?: number;
  maxNodes?: number;
  maxSiblings?: number;
}

/** One class of objects, counted and measured. */
export interface HeapClass {
  /**
   * What `classObjects` takes. `,<name>` for an ordinary class, and
   * `<script>,<line>,<column>,<name>` where the constructor has a
   * location, so two constructors of the same name from different
   * scripts stay apart.
   */
  classKey: string;
  name: string;
  count: number;
  distance: number;
  selfSize: number;
  /**
   * What the class holds that nothing outside it holds. The number to
   * read when asking where the memory went.
   */
  maxRetainedSize: number;
}

/** How one class changed between two snapshots. */
export interface HeapClassDiff {
  classKey: string;
  name: string;
  addedCount: number;
  removedCount: number;
  addedSize: number;
  removedSize: number;
  countDelta: number;
  sizeDelta: number;
  /** The objects allocated since the base snapshot, oldest first. */
  addedIds: number[];
  addedSelfSizes: number[];
  /** And the ones collected. */
  deletedIds: number[];
  deletedSelfSizes: number[];
}

export interface HeapDuplicateStringNode {
  id: number;
  selfSize: number;
  retainedSize: number;
  distance: number;
}

/** One string the page holds more than one copy of. */
export interface HeapDuplicateString {
  value: string;
  count: number;
  totalSelfSize: number;
  totalRetainedSize: number;
  nodes: HeapDuplicateStringNode[];
  /**
   * V8 stores only a prefix of a very long string, so two that read
   * alike can differ past the cut. Those group on length and hash too.
   */
  truncated: boolean;
  length?: number;
  hash?: number;
}

export interface HeapNativeStatistics {
  total: number;
  typedArrays: number;
}

export interface HeapV8Statistics {
  total: number;
  code: number;
  jsArrays: number;
  strings: number;
  system: number;
}

/** The heap broken down the way the Memory panel's summary reports it. */
export interface HeapStatistics {
  total: number;
  native: HeapNativeStatistics;
  v8heap: HeapV8Statistics;
}

/**
 * Which objects a question is about.
 *
 * Four of these answer "what is X holding" by walking the graph
 * AVOIDING X and keeping whatever the walk could not reach, so what
 * comes back is what would be freed if X let go. The other three read a
 * node's realm.
 */
export type HeapNodeFilterName =
  | 'allObjects'
  | 'objectsRetainedByContexts'
  | 'objectsRetainedByDetachedDomNodes'
  | 'objectsRetainedByConsole'
  | 'objectsRetainedByEventHandlers'
  | 'sharedNativeContext'
  | 'noNativeContext'
  | 'attributedToNativeContext';

export interface HeapClassOptions {
  filterName?: HeapNodeFilterName;
  /** The realm `attributedToNativeContext` attributes to. Required for it. */
  objectId?: number;
}

/** One JavaScript realm, and how much of the heap it owns. */
export interface HeapNativeContext {
  nodeId: number;
  nodeIndex: number;
  nodeName: string;
  /**
   * Every byte whose owner is this realm, which is not what it retains:
   * a realm dominates far less than it owns.
   */
  attributedSize: number;
  retainedSize: number;
  selfSize: number;
}

/** Every realm, and what belongs to none of them. */
export interface HeapNativeContexts {
  nativeContexts: HeapNativeContext[];
  /** What more than one realm can reach, so no single one is to blame. */
  sharedSize: number;
  noAttributionSize: number;
}

/** How much of the heap only a closure's captured scope is holding. */
export interface HeapContextSummary {
  contextCount: number;
  retainedByContextSize: number;
  retainedByContextCount: number;
  notRetainedByContextSize: number;
  notRetainedByContextCount: number;
  totalSize: number;
}

/** What to look for. Every field left out is a filter not applied. */
export interface HeapQueryOptions {
  /**
   * A regular expression against the object's displayed name, matched
   * case-insensitively and unanchored.
   */
  className?: string;
  /** The same, against the name of any reference the object holds. */
  propertyName?: string;
  /** A V8 node type: `object`, `closure`, `string`, `array`, `code`. */
  nodeType?: string;
  minRetainedSize?: number;
  maxRetainedSize?: number;
  minSelfSize?: number;
  maxSelfSize?: number;
  isDetached?: boolean;
  sortBy?: 'retainedSize' | 'selfSize' | 'id';
}

/** Tuning knobs for `heapSnapshot.detectLeaks(before, options?)`. */
export interface LeakOptions {
  /** Maximum number of growing classes to include in `growingClasses`. Defaults to `10`. */
  topClasses?: number;
  /** Minimum net byte growth (`sizeDelta`) for a class to be reported as growing. Defaults to `10000`. */
  minDeltaBytes?: number;
  /** Maximum retaining path chains to format per leaked class sample object. Defaults to `2`. */
  maxRetainingPaths?: number;
  /** Maximum retaining-path depth (also bounds dominator chain display). Defaults to `12`. */
  maxPathDepth?: number;
}

/** One class that grew between the baseline and current snapshot. */
export interface LeakedClass {
  name: string;
  countDelta: number;
  sizeDelta: number;
  addedCount: number;
  sampleNodeId?: number;
  dominatorChain: string[];
  retainingPaths: string[];
}

/** One detached DOM tree node and a compact retaining path keeping it alive. */
export interface DetachedDomItem {
  id: number;
  name: string;
  retainedSize: number;
  retainingPath?: string;
}

/** Aggregate view of detached DOM nodes in a snapshot. */
export interface DetachedDomSummary {
  count: number;
  /** Non-overlapping retained size held by detached DOM subtrees. */
  retainedBytes: number;
  topNodes: DetachedDomItem[];
}

/** Compact per-class summary for {@link HeapSummaryReport}. */
export interface HeapClassAggregateSummary {
  classKey: string;
  name: string;
  count: number;
  selfSize: number;
  retainedSize: number;
  distance: number;
}

/** Single-call leak report comparing a current snapshot against a baseline. */
export interface LeakReport {
  v8DeltaBytes: number;
  nativeDeltaBytes: number;
  totalDeltaBytes: number;
  detachedDomDeltaCount: number;
  detachedDomDeltaBytes: number;
  growingClasses: LeakedClass[];
  detachedDom: DetachedDomSummary;
  topDuplicateStrings: HeapDuplicateString[];
}

/** Single-call overview of one heap snapshot. */
export interface HeapSummaryReport {
  statistics: HeapStatistics;
  topClasses: HeapClassAggregateSummary[];
  detachedDom: DetachedDomSummary;
  contextSummary: HeapContextSummary;
  topDuplicateStrings: HeapDuplicateString[];
}

/** Static constructors on the global `HeapSnapshot` class. */
export interface HeapSnapshotConstructor {
  /**
   * Parse a `.heapsnapshot` JSON string into a queryable {@link HeapSnapshot}.
   * Pass `{ compact: true }` to discard the raw JSON buffer immediately after parsing.
   */
  parse(json: string, options?: { compact?: boolean }): HeapSnapshot;
  /** Read a `.heapsnapshot` file from disk and parse it compactly. */
  fromFile(path: string): Promise<HeapSnapshot>;
}

/** Static constructors for parsing `.heapsnapshot` text or files without a live page. */
export const HeapSnapshot: HeapSnapshotConstructor;

/**
 * A captured V8 heap, with the queries on it.
 *
 * Returned by `page.takeHeapSnapshot()`, `HeapSnapshot.parse()`, or
 * `HeapSnapshot.fromFile()`. Every object is addressed by `id`, which is
 * what the answers carry and what survives from one snapshot to the next.
 */
export interface HeapSnapshot {
  /**
   * The snapshot as a `.heapsnapshot` file holds it. Pair with
   * `artifacts.writeBytes` to open it in the DevTools Memory panel.
   * Empty when parsed compactly or after `dropRawJson()`.
   */
  bytes(): Uint8Array;
  /** Release the retained raw `.heapsnapshot` JSON buffer while keeping all analysis queries intact. */
  dropRawJson(): void;
  /** Whether the raw `.heapsnapshot` JSON text is still retained in memory. */
  hasRawJson(): boolean;
  statistics(): HeapStatistics;
  totalSize(): number;
  nodeCount(): number;
  /** Every class, heaviest first, or only what one filter keeps. */
  classes(options?: HeapClassOptions): HeapClass[];
  /**
   * Every object of one class, by the `classKey` from `classes()`. The
   * key has to have come from `classes()` under the SAME filter: a
   * filter changes which classes there are.
   */
  classObjects(classKey: string, options?: HeapClassOptions): HeapNode[];
  /** Every JavaScript realm, and how much of the heap each one owns. */
  nativeContexts(): HeapNativeContexts;
  /** How much of the heap only a closure's captured scope is holding. */
  contextSummary(): HeapContextSummary;
  object(nodeId: number): HeapObject;
  /** What this object points at. */
  edges(nodeId: number): HeapEdge[];
  /** What points at it; each answer names the retainer. */
  retainers(nodeId: number): HeapEdge[];
  /** Every route back to a GC root: why the object is still alive. */
  retainingPaths(nodeId: number, options?: HeapRetainingPathOptions): HeapRetainingPaths;
  /** What would have to let go, itself first and the root last. */
  dominators(nodeId: number): HeapDominator[];
  duplicateStrings(): HeapDuplicateString[];
  query(options?: HeapQueryOptions): HeapNode[];
  /**
   * Every class that gained or lost an object since an earlier snapshot
   * of the same page, by how much it grew. Both have to come from one
   * page session: objects are matched by id.
   */
  diffSince(base: HeapSnapshot): HeapClassDiff[];
  /**
   * Compare this snapshot against an earlier `before` snapshot and return a
   * structured leak report covering V8/native deltas, top growing classes
   * with dominators and retaining paths, detached DOM growth, and duplicate strings.
   */
  detectLeaks(before: HeapSnapshot, options?: LeakOptions): LeakReport;
  /**
   * Summarize this heap snapshot in a single structured report: breakdown
   * statistics, top classes by retained size, detached DOM subtrees,
   * closure context retention, and top duplicate strings.
   */
  summaryReport(topClasses?: number): HeapSummaryReport;
}

export interface GetByRoleOptions {
  checked?: boolean;
  description?: string | RegExp;
  disabled?: boolean;
  exact?: boolean;
  expanded?: boolean;
  includeHidden?: boolean;
  level?: number;
  name?: string | RegExp;
  pressed?: boolean;
  selected?: boolean;
}

export interface GetByTextOptions {
  exact?: boolean;
}

/** One node of `ariaSnapshotJSON()`: Playwright's `AriaNodeJSON`. */
export interface AriaNodeJSON {
  role: string;
  name?: string;
  checked?: true | 'mixed';
  disabled?: true;
  expanded?: true;
  active?: true;
  invalid?: true | 'grammar' | 'spelling';
  level?: number;
  pressed?: true | 'mixed';
  selected?: true;
  ariaHidden?: true;
  ref?: string;
  cursor?: 'pointer';
  box?: { x: number; y: number; width: number; height: number };
  url?: string;
  placeholder?: string;
  text?: string;
  children?: (AriaNodeJSON | string)[];
}

export type AriaSnapshotJSON = AriaNodeJSON[];

export interface LocatorFilterOptions {
  has?: Locator;
  hasNot?: Locator;
  hasText?: string | RegExp;
  hasNotText?: string | RegExp;
  visible?: boolean;
}

export interface SelectOptionValues {
  value?: string;
  label?: string;
  index?: number;
}

export interface Keyboard {
  press(key: string, options?: { delay?: number }): Promise<void>;
  down(key: string): Promise<void>;
  up(key: string): Promise<void>;
  // namedKeys is a ferridriver extension: `{Enter}` presses the named
  // key, `{{` escapes a literal brace (default types braces verbatim).
  type(text: string, options?: { delay?: number; namedKeys?: boolean }): Promise<void>;
  insertText(text: string): Promise<void>;
}

export interface Mouse {
  move(x: number, y: number, options?: { steps?: number }): Promise<void>;
  click(x: number, y: number, options?: ClickOptions): Promise<void>;
  dblclick(x: number, y: number, options?: ClickOptions): Promise<void>;
  down(options?: { button?: 'left' | 'right' | 'middle'; clickCount?: number }): Promise<void>;
  up(options?: { button?: 'left' | 'right' | 'middle'; clickCount?: number }): Promise<void>;
  wheel(deltaX: number, deltaY: number): Promise<void>;
}

/**
 * Playwright's evaluate typing (`types/structs.d.ts`): the function a page
 * runs receives its argument with every handle in it unwrapped to the
 * value it points at, and returns a value or a promise of one, which is
 * what the call resolves to.
 */
export type NoHandles<Arg> = Arg extends JSHandle ? never : Arg extends object ? { [Key in keyof Arg]: NoHandles<Arg[Key]> } : Arg;
export type Unboxed<Arg> = Arg extends ElementHandle<infer T>
  ? T
  : Arg extends JSHandle<infer T>
    ? T
    : Arg extends NoHandles<Arg>
      ? Arg
      : Arg extends [infer A0]
        ? [Unboxed<A0>]
        : Arg extends [infer A0, infer A1]
          ? [Unboxed<A0>, Unboxed<A1>]
          : Arg extends [infer A0, infer A1, infer A2]
            ? [Unboxed<A0>, Unboxed<A1>, Unboxed<A2>]
            : Arg extends [infer A0, infer A1, infer A2, infer A3]
              ? [Unboxed<A0>, Unboxed<A1>, Unboxed<A2>, Unboxed<A3>]
              : Arg extends Array<infer T>
                ? Array<Unboxed<T>>
                : Arg extends object
                  ? { [Key in keyof Arg]: Unboxed<Arg[Key]> }
                  : Arg;
export type PageFunction<Arg, R> = string | ((arg: Unboxed<Arg>) => R | Promise<R>);
export type PageFunctionOn<On, Arg2, R> = string | ((on: On, arg2: Unboxed<Arg2>) => R | Promise<R>);
// The evaluate family resolves to `Promise<NoInfer<R>>`: nested as
// `expect(await page.evaluate('…'))`, `R` would otherwise be inferred from
// what `expect`'s first overload wants (a Locator) rather than left as the
// `unknown` a string expression gives.

export interface JSHandle<T = any> {
  jsonValue(): Promise<T>;
  evaluate<R, Arg>(pageFunction: PageFunctionOn<T, Arg, R>, arg: Arg, options?: EvaluateOptions): Promise<NoInfer<R>>;
  evaluate<R>(pageFunction: PageFunctionOn<T, void, R>, arg?: undefined, options?: EvaluateOptions): Promise<NoInfer<R>>;
  evaluateHandle<R, Arg>(pageFunction: PageFunctionOn<T, Arg, R>, arg: Arg, options?: EvaluateOptions): Promise<JSHandle<R>>;
  evaluateHandle<R>(pageFunction: PageFunctionOn<T, void, R>, arg?: undefined, options?: EvaluateOptions): Promise<JSHandle<R>>;
  getProperty(propertyName: string): Promise<JSHandle>;
  // Plain object rather than Playwright's Map<string, JSHandle> — the
  // documented ferridriver shape shared with the NAPI binding's
  // Record<string, JSHandle>.
  getProperties(): Promise<Record<string, JSHandle>>;
  asElement(): ElementHandle | null;
  isDisposed(): boolean;
  dispose(): Promise<void>;
}

export interface ElementHandle<T = SVGElement | HTMLElement> extends JSHandle<T> {
  asJSHandle(): JSHandle;
  click(options?: ClickOptions): Promise<void>;
  dblclick(options?: ClickOptions): Promise<void>;
  hover(options?: ClickOptions): Promise<void>;
  tap(options?: ClickOptions): Promise<void>;
  fill(value: string, options?: FillOptions): Promise<void>;
  press(key: string, options?: TimeoutOption & { delay?: number }): Promise<void>;
  type(text: string, options?: TimeoutOption & { delay?: number }): Promise<void>;
  check(options?: ClickOptions): Promise<void>;
  uncheck(options?: ClickOptions): Promise<void>;
  setChecked(checked: boolean, options?: ClickOptions): Promise<void>;
  focus(): Promise<void>;
  scrollIntoViewIfNeeded(): Promise<void>;
  dispatchEvent(type: string, eventInit?: Record<string, unknown>): Promise<void>;
  selectOption(
    values: string | string[] | SelectOptionValues | SelectOptionValues[] | null,
    options?: TimeoutOption & { force?: boolean }
  ): Promise<string[]>;
  selectText(): Promise<void>;
  setInputFiles(
    files: string | string[] | { name: string; mimeType: string; buffer: Uint8Array | Buffer } | Array<{ name: string; mimeType: string; buffer: Uint8Array | Buffer }>,
    options?: TimeoutOption
  ): Promise<void>;
  textContent(): Promise<string | null>;
  innerText(): Promise<string>;
  innerHTML(): Promise<string>;
  inputValue(): Promise<string>;
  getAttribute(name: string): Promise<string | null>;
  isVisible(): Promise<boolean>;
  isHidden(): Promise<boolean>;
  isEnabled(): Promise<boolean>;
  isDisabled(): Promise<boolean>;
  isChecked(): Promise<boolean>;
  isEditable(): Promise<boolean>;
  boundingBox(): Promise<{ x: number; y: number; width: number; height: number } | null>;
  screenshot(options?: LocatorScreenshotOptions): Promise<Buffer>;
  $(selector: string): Promise<ElementHandle | null>;
  $$(selector: string): Promise<ElementHandle[]>;
  $eval<K extends keyof HTMLElementTagNameMap, R, Arg>(selector: K, pageFunction: PageFunctionOn<HTMLElementTagNameMap[K], Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  $eval<R, Arg, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(selector: string, pageFunction: PageFunctionOn<E, Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  $$eval<K extends keyof HTMLElementTagNameMap, R, Arg>(selector: K, pageFunction: PageFunctionOn<HTMLElementTagNameMap[K][], Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  $$eval<R, Arg, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(selector: string, pageFunction: PageFunctionOn<E[], Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  ownerFrame(): Promise<Frame | null>;
  contentFrame(): Promise<Frame | null>;
  waitForElementState(
    state: 'visible' | 'hidden' | 'stable' | 'enabled' | 'disabled' | 'editable',
    options?: TimeoutOption
  ): Promise<void>;
  waitForSelector(selector: string, options?: TimeoutOption): Promise<ElementHandle | null>;
}

export interface Locator {
  click(options?: ClickOptions): Promise<void>;
  dblclick(options?: ClickOptions): Promise<void>;
  tap(options?: ClickOptions): Promise<void>;
  fill(value: string, options?: FillOptions): Promise<void>;
  clear(options?: FillOptions): Promise<void>;
  press(key: string, options?: TimeoutOption & { delay?: number; noWaitAfter?: boolean }): Promise<void>;
  pressSequentially(text: string, options?: TimeoutOption & { delay?: number }): Promise<void>;
  type(text: string, options?: TimeoutOption & { delay?: number }): Promise<void>;
  dispatchEvent(type: string, eventInit?: Record<string, unknown>, options?: TimeoutOption): Promise<void>;
  check(options?: ClickOptions): Promise<void>;
  uncheck(options?: ClickOptions): Promise<void>;
  setChecked(checked: boolean, options?: ClickOptions): Promise<void>;
  hover(options?: ClickOptions): Promise<void>;
  focus(options?: TimeoutOption): Promise<void>;
  blur(options?: TimeoutOption): Promise<void>;
  selectOption(
    values: string | string[] | SelectOptionValues | SelectOptionValues[] | null,
    options?: TimeoutOption & { force?: boolean }
  ): Promise<string[]>;
  selectText(options?: TimeoutOption & { force?: boolean }): Promise<void>;
  setInputFiles(
    files: string | string[] | { name: string; mimeType: string; buffer: Uint8Array | Buffer } | Array<{ name: string; mimeType: string; buffer: Uint8Array | Buffer }>,
    options?: TimeoutOption
  ): Promise<void>;
  // steps is a ferridriver extension (default 5): intermediate
  // mousemoves so mousemove-tracked drag libraries cross their drag
  // threshold; Playwright emits a single move.
  dragTo(target: Locator, options?: TimeoutOption & { force?: boolean; sourcePosition?: { x: number; y: number }; targetPosition?: { x: number; y: number }; steps?: number; trial?: boolean; scroll?: 'auto' | 'none' }): Promise<void>;
  // ferridriver extension: drop a DataTransfer payload (in-memory files
  // and/or string data by MIME type) onto this element.
  drop(
    payload: {
      files?: { name: string; mimeType: string; buffer: Uint8Array | Buffer } | Array<{ name: string; mimeType: string; buffer: Uint8Array | Buffer }>;
      data?: Record<string, string>;
    },
    options?: TimeoutOption & { modifiers?: Array<'Alt' | 'Control' | 'ControlOrMeta' | 'Meta' | 'Shift'>; position?: { x: number; y: number } }
  ): Promise<void>;
  scrollIntoViewIfNeeded(options?: TimeoutOption): Promise<void>;

  textContent(options?: TimeoutOption): Promise<string | null>;
  innerText(options?: TimeoutOption): Promise<string>;
  innerHTML(options?: TimeoutOption): Promise<string>;
  inputValue(options?: TimeoutOption): Promise<string>;
  getAttribute(name: string, options?: TimeoutOption): Promise<string | null>;
  allTextContents(): Promise<string[]>;
  allInnerTexts(): Promise<string[]>;
  count(): Promise<number>;
  all(): Promise<Locator[]>;
  boundingBox(options?: TimeoutOption): Promise<{ x: number; y: number; width: number; height: number } | null>;
  screenshot(options?: LocatorScreenshotOptions): Promise<Buffer>;
  ariaSnapshot(
    options?: TimeoutOption & { mode?: 'ai' | 'default'; depth?: number; boxes?: boolean },
  ): Promise<string>;
  ariaSnapshotJSON(
    options?: TimeoutOption & { mode?: 'ai' | 'default'; depth?: number; boxes?: boolean },
  ): Promise<AriaSnapshotJSON>;

  isVisible(options?: TimeoutOption): Promise<boolean>;
  isHidden(options?: TimeoutOption): Promise<boolean>;
  isEnabled(options?: TimeoutOption): Promise<boolean>;
  isDisabled(options?: TimeoutOption): Promise<boolean>;
  isChecked(options?: TimeoutOption): Promise<boolean>;
  isEditable(options?: TimeoutOption): Promise<boolean>;
  isAttached(options?: TimeoutOption): Promise<boolean>;

  evaluate<R, Arg, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(pageFunction: PageFunctionOn<E, Arg, R>, arg: Arg, options?: TimeoutOption & EvaluateOptions): Promise<NoInfer<R>>;
  evaluate<R, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(pageFunction: PageFunctionOn<E, void, R>, arg?: undefined, options?: TimeoutOption & EvaluateOptions): Promise<NoInfer<R>>;
  evaluateAll<R, Arg, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(pageFunction: PageFunctionOn<E[], Arg, R>, arg: Arg): Promise<NoInfer<R>>;
  evaluateAll<R, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(pageFunction: PageFunctionOn<E[], void, R>): Promise<NoInfer<R>>;
  evaluateHandle<R, Arg>(pageFunction: PageFunctionOn<SVGElement | HTMLElement, Arg, R>, arg: Arg, options?: TimeoutOption & EvaluateOptions): Promise<JSHandle<R>>;
  evaluateHandle<R>(pageFunction: PageFunctionOn<SVGElement | HTMLElement, void, R>, arg?: undefined, options?: TimeoutOption & EvaluateOptions): Promise<JSHandle<R>>;
  elementHandle(options?: TimeoutOption): Promise<ElementHandle>;
  elementHandles(): Promise<ElementHandle[]>;
  waitFor(options?: Omit<WaitForSelectorOptions, 'strict'>): Promise<void>;
  waitForFunction(pageFunction: Function | string, arg?: unknown, options?: TimeoutOption & { polling?: number | 'raf' }): Promise<JSHandle>;
  // highlight returns a Disposable that removes the overlay; hideHighlight
  // clears any overlay (ferridriver extensions over Playwright's void
  // highlight, which it documents as debug-only).
  highlight(options?: { style?: { outlineColor?: string; zIndex?: number } }): Promise<Disposable>;
  hideHighlight(): Promise<void>;
  describe(description: string): Locator;
  // Accessible-description surface (Playwright 1.58) plus ferridriver
  // extensions mirrored from the NAPI binding: the canonicalizing
  // normalize(), the selector/isStrict introspection getters,
  // setStrict(), and rightClick() (= click({ button: 'right' })).
  description(): string | null;
  /** The code that builds this locator, or the text `describe()` gave it. */
  toString(): string;
  normalize(): Promise<Locator>;
  /**
   * The locator expression to paste into a test, such as
   * `getByRole('button', { name: 'Sign in' })`, rather than the selector
   * `normalize()` returns. Strict: rejects if the locator matches more
   * than one element.
   */
  generateLocator(language?: 'typescript' | 'rust' | 'gherkin'): Promise<string>;
  readonly selector: string;
  readonly isStrict: boolean;
  setStrict(strict: boolean): Locator;
  rightClick(options?: ClickOptions): Promise<void>;

  locator(selectorOrLocator: string | Locator, options?: LocatorFilterOptions): Locator;
  filter(options?: LocatorFilterOptions): Locator;
  and(locator: Locator): Locator;
  or(locator: Locator): Locator;
  first(): Locator;
  last(): Locator;
  nth(index: number): Locator;
  getByRole(role: string, options?: GetByRoleOptions): Locator;
  getByText(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByLabel(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByPlaceholder(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByAltText(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByTitle(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByTestId(testId: string | RegExp): Locator;
  frameLocator(selector: string): FrameLocator;
  visible(): Locator;
  within(locator: Locator): Locator;
  contentFrame(): FrameLocator;
  page(): Page;
}

export interface FrameLocator {
  locator(selectorOrLocator: string | Locator, options?: LocatorFilterOptions): Locator;
  getByRole(role: string, options?: GetByRoleOptions): Locator;
  getByText(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByLabel(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByPlaceholder(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByAltText(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByTitle(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByTestId(testId: string | RegExp): Locator;
  frameLocator(selector: string): FrameLocator;
  first(): FrameLocator;
  last(): FrameLocator;
  nth(index: number): FrameLocator;
  owner(): Locator;
}

export interface Route {
  request(): Request;
  /** Sends the intercepted request, with these overrides, through the context's request client. */
  fetch(options?: {
    url?: string;
    method?: string;
    headers?: Record<string, string>;
    postData?: string | Uint8Array | Buffer;
    maxRedirects?: number;
    maxRetries?: number;
    timeout?: number;
  }): Promise<APIResponse>;
  fulfill(options?: {
    status?: number;
    headers?: Record<string, string>;
    contentType?: string;
    body?: string | Uint8Array | Buffer;
    json?: unknown;
    path?: string;
    response?: APIResponse;
  }): Promise<void>;
  continue(options?: {
    url?: string;
    method?: string;
    headers?: Record<string, string>;
    postData?: string | Uint8Array | Buffer;
  }): Promise<void>;
  fallback(options?: {
    url?: string;
    method?: string;
    headers?: Record<string, string>;
    postData?: string | Uint8Array | Buffer;
  }): Promise<void>;
  abort(errorCode?: string): Promise<void>;
}

export interface Request {
  /** Byte counts for this request and its response, once it has finished. */
  sizes(): Promise<{ requestBodySize: number; requestHeadersSize: number; responseBodySize: number; responseHeadersSize: number }>;
  /** The service worker that issued this request; always `null` here. */
  serviceWorker(): null;
  url(): string;
  method(): string;
  headers(): Record<string, string>;
  allHeaders(): Promise<Record<string, string>>;
  headersArray(): Promise<Array<{ name: string; value: string }>>;
  postData(): string | null;
  postDataJSON(): unknown;
  postDataBuffer(): Buffer | null;
  headerValue(name: string): Promise<string | null>;
  resourceType(): string;
  isNavigationRequest(): boolean;
  redirectedFrom(): Request | null;
  redirectedTo(): Request | null;
  frame(): Frame;
  response(): Promise<Response | null>;
  existingResponse(): Promise<Response | null>;
  failure(): { errorText: string } | null;
  timing(): Record<string, number>;
}

export interface Response {
  fromServiceWorker(): boolean;
  serverAddr(): Promise<{ ipAddress: string; port: number } | null>;
  securityDetails(): Promise<{ protocol?: string; subjectName?: string; issuer?: string; validFrom?: number; validTo?: number } | null>;
  url(): string;
  status(): number;
  statusText(): string;
  ok(): boolean;
  headers(): Record<string, string>;
  allHeaders(): Promise<Record<string, string>>;
  headersArray(): Promise<Array<{ name: string; value: string }>>;
  headerValue(name: string): Promise<string | null>;
  headerValues(name: string): Promise<string[]>;
  httpVersion(): Promise<string>;
  body(): Promise<Buffer>;
  text(): Promise<string>;
  json(): Promise<unknown>;
  request(): Request;
  frame(): Frame;
  finished(): Promise<null>;
}

export interface Frame {
  readonly webmcp: WebMCP;
  name(): string;
  url(): string;
  isMainFrame(): boolean;
  isDetached(): boolean;
  goto(url: string, options?: GotoOptions): Promise<Response | null>;
  content(options?: { includeShadow?: boolean }): Promise<string>;
  setContent(html: string, options?: SetContentOptions): Promise<void>;
  title(): Promise<string>;
  addScriptTag(options?: { url?: string; path?: string; content?: string; type?: string }): Promise<ElementHandle>;
  addStyleTag(options?: { url?: string; path?: string; content?: string }): Promise<ElementHandle>;

  locator(selectorOrLocator: string | Locator, options?: LocatorFilterOptions): Locator;
  getByRole(role: string, options?: GetByRoleOptions): Locator;
  getByText(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByLabel(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByPlaceholder(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByAltText(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByTitle(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByTestId(testId: string | RegExp): Locator;
  frameLocator(selector?: string): FrameLocator;
  page(): Page;
  parentFrame(): Frame | null;
  childFrames(): Frame[];
  /** The `<iframe>` or `<frame>` in the parent frame that holds this one. */
  frameElement(): Promise<ElementHandle>;

  evaluate<R, Arg>(pageFunction: PageFunction<Arg, R>, arg: Arg, options?: EvaluateOptions): Promise<NoInfer<R>>;
  evaluate<R>(pageFunction: PageFunction<void, R>, arg?: undefined, options?: EvaluateOptions): Promise<NoInfer<R>>;
  evaluateHandle<R, Arg>(pageFunction: PageFunction<Arg, R>, arg: Arg, options?: EvaluateOptions): Promise<JSHandle<R>>;
  evaluateHandle<R>(pageFunction: PageFunction<void, R>, arg?: undefined, options?: EvaluateOptions): Promise<JSHandle<R>>;
  $(selector: string, options?: { strict?: boolean }): Promise<ElementHandle | null>;
  $$(selector: string): Promise<ElementHandle[]>;
  $eval<K extends keyof HTMLElementTagNameMap, R, Arg>(selector: K, pageFunction: PageFunctionOn<HTMLElementTagNameMap[K], Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  $eval<R, Arg, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(selector: string, pageFunction: PageFunctionOn<E, Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  $$eval<K extends keyof HTMLElementTagNameMap, R, Arg>(selector: K, pageFunction: PageFunctionOn<HTMLElementTagNameMap[K][], Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  $$eval<R, Arg, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(selector: string, pageFunction: PageFunctionOn<E[], Arg, R>, arg?: Arg): Promise<NoInfer<R>>;

  waitForSelector(selector: string, options?: WaitForSelectorOptions): Promise<ElementHandle | null>;
  waitForFunction(pageFunction: Function | string, arg?: unknown, options?: TimeoutOption & { polling?: number | 'raf' }): Promise<JSHandle>;
  waitForLoadState(state?: 'load' | 'domcontentloaded' | 'networkidle', options?: TimeoutOption): Promise<void>;
  waitForURL(url: string | RegExp | ((url: URL) => boolean | Promise<boolean>), options?: TimeoutOption & { waitUntil?: LoadState }): Promise<void>;
  waitForNavigation(options?: WaitForNavigationOptions): Promise<Response | null>;
  waitForTimeout(timeout: number): Promise<void>;

  click(selector: string, options?: ClickOptions): Promise<void>;
  dblclick(selector: string, options?: ClickOptions): Promise<void>;
  hover(selector: string, options?: ClickOptions): Promise<void>;
  tap(selector: string, options?: ClickOptions): Promise<void>;
  focus(selector: string): Promise<void>;
  fill(selector: string, value: string, options?: FillOptions): Promise<void>;
  type(selector: string, text: string, options?: TimeoutOption & { delay?: number }): Promise<void>;
  press(selector: string, key: string, options?: TimeoutOption & { delay?: number }): Promise<void>;
  check(selector: string, options?: ClickOptions): Promise<void>;
  uncheck(selector: string, options?: ClickOptions): Promise<void>;
  setChecked(selector: string, checked: boolean, options?: ClickOptions): Promise<void>;
  selectOption(
    selector: string,
    values: string | string[] | SelectOptionValues | SelectOptionValues[] | null,
    options?: TimeoutOption & { force?: boolean }
  ): Promise<string[]>;
  setInputFiles(
    selector: string,
    files: string | string[] | { name: string; mimeType: string; buffer: Uint8Array | Buffer } | Array<{ name: string; mimeType: string; buffer: Uint8Array | Buffer }>,
    options?: TimeoutOption
  ): Promise<void>;
  dragAndDrop(source: string, target: string): Promise<void>;
  dispatchEvent(selector: string, type: string, eventInit?: Record<string, unknown>, options?: TimeoutOption): Promise<void>;

  textContent(selector: string, options?: SelectorReadOptions): Promise<string | null>;
  innerText(selector: string, options?: SelectorReadOptions): Promise<string>;
  innerHTML(selector: string, options?: SelectorReadOptions): Promise<string>;
  inputValue(selector: string, options?: SelectorReadOptions): Promise<string>;
  getAttribute(selector: string, name: string, options?: SelectorReadOptions): Promise<string | null>;
  isVisible(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isHidden(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isEnabled(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isDisabled(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isChecked(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isEditable(selector: string, options?: SelectorReadOptions): Promise<boolean>;
}

export interface WebSocketFrame {
  /** Text frames are strings; binary frames are their bytes. */
  payload: string | Uint8Array;
}

export interface WebSocket {
  url(): string;
  isClosed(): boolean;
  on(event: 'framesent' | 'framereceived', listener: (frame: WebSocketFrame) => void): this;
  on(event: 'socketerror', listener: (error: string) => void): this;
  on(event: 'close', listener: (webSocket: WebSocket) => void): this;
  addListener(event: 'framesent' | 'framereceived', listener: (frame: WebSocketFrame) => void): this;
  addListener(event: 'socketerror', listener: (error: string) => void): this;
  addListener(event: 'close', listener: (webSocket: WebSocket) => void): this;
  once(event: 'framesent' | 'framereceived', listener: (frame: WebSocketFrame) => void): this;
  once(event: 'socketerror', listener: (error: string) => void): this;
  once(event: 'close', listener: (webSocket: WebSocket) => void): this;
  off(event: 'framesent' | 'framereceived' | 'socketerror' | 'close', listener?: (arg: never) => void): this;
  removeListener(event: 'framesent' | 'framereceived' | 'socketerror' | 'close', listener?: (arg: never) => void): this;
  // Accepts a bare timeout number (ferridriver extension mirroring
  // page.waitForEvent), a predicate, or Playwright's bag.
  waitForEvent(
    event: 'framesent' | 'framereceived',
    optionsOrPredicate?: number | ((frame: WebSocketFrame) => boolean | Promise<boolean>) | { predicate?: (frame: WebSocketFrame) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal },
  ): Promise<WebSocketFrame>;
  waitForEvent(
    event: 'socketerror',
    optionsOrPredicate?: number | ((error: string) => boolean | Promise<boolean>) | { predicate?: (error: string) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal },
  ): Promise<string>;
  waitForEvent(
    event: 'close',
    optionsOrPredicate?: number | ((webSocket: WebSocket) => boolean | Promise<boolean>) | { predicate?: (webSocket: WebSocket) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal },
  ): Promise<WebSocket>;
}

export interface WebSocketRoute {
  /** The subprotocols the page asked for. */
  protocols(): string[];
  url(): string;
  send(message: string | Uint8Array | Buffer): void;
  close(options?: { code?: number; reason?: string }): void;
  onMessage(handler: (message: string | Uint8Array) => void): void;
  onClose(handler: (code?: number, reason?: string) => void): void;
  connectToServer(): WebSocketRoute;
}

export interface WebError {
  error(): Error;
  page(): Page | null;
  location(): { url: string; line: number; column: number };
}

export interface ConsoleMessage {
  /** When the message was logged, in milliseconds since the epoch. */
  timestamp(): number;
  type(): string;
  text(): string;
  args(): JSHandle[];
  location(): { url: string; line: number; column: number; lineNumber: number; columnNumber: number };
  page(): Page | null;
  worker(): Worker | null;
}

export interface Dialog {
  type(): string;
  message(): string;
  defaultValue(): string;
  accept(promptText?: string): Promise<void>;
  dismiss(): Promise<void>;
  page(): Page | null;
}

export interface Download {
  url(): string;
  suggestedFilename(): string;
  path(): Promise<string>;
  saveAs(path: string): Promise<void>;
  failure(): Promise<string | null>;
  cancel(): Promise<void>;
  delete(): Promise<void>;
  createReadStream(): Promise<unknown>;
  page(): Page | null;
}

export interface FileChooser {
  element(): ElementHandle;
  isMultiple(): boolean;
  page(): Page;
  setFiles(
    files: string | string[] | { name: string; mimeType: string; buffer: Uint8Array | Buffer } | Array<{ name: string; mimeType: string; buffer: Uint8Array | Buffer }>,
    options?: TimeoutOption
  ): Promise<void>;
}

export interface Clock {
  install(options?: { time?: number | string | Date }): Promise<void>;
  setFixedTime(time: number | string | Date): Promise<void>;
  setSystemTime(time: number | string | Date): Promise<void>;
  fastForward(ticks: number | string): Promise<void>;
  runFor(ticks: number | string): Promise<void>;
  pauseAt(time: number | string | Date): Promise<void>;
  resume(): Promise<void>;
}

export interface JSCoverageEntry {
  url: string;
  scriptId: string;
  source?: string;
  functions: Array<{
    functionName: string;
    isBlockCoverage: boolean;
    ranges: Array<{ count: number; startOffset: number; endOffset: number }>;
  }>;
}

export interface CSSCoverageEntry {
  url: string;
  text?: string;
  ranges: Array<{ start: number; end: number }>;
}

export interface Coverage {
  startJSCoverage(options?: { resetOnNavigation?: boolean; reportAnonymousScripts?: boolean }): Promise<void>;
  stopJSCoverage(): Promise<JSCoverageEntry[]>;
  startCSSCoverage(options?: { resetOnNavigation?: boolean }): Promise<void>;
  stopCSSCoverage(): Promise<CSSCoverageEntry[]>;
}

export interface CDPSession {
  send(
    method: string,
    params?: Record<string, unknown>,
    options?: { timeout?: number; signal?: AbortSignal }
  ): Promise<unknown>;
  on(event: 'close', handler: (session: CDPSession) => void): this;
  on(event: 'event', handler: (payload: { method: string; params: unknown }) => void): this;
  on(event: string, handler: (params: unknown) => void): this;
  once(event: 'close', handler: (session: CDPSession) => void): this;
  once(event: 'event', handler: (payload: { method: string; params: unknown }) => void): this;
  once(event: string, handler: (params: unknown) => void): this;
  addListener(event: string, handler: (params: any) => void): this;
  /** `on`, called before the listeners already there. */
  prependListener(event: string, handler: (params: any) => void): this;
  /** Removes `handler`, or every listener of `event`. */
  off(event: string, handler?: (params: any) => void): this;
  removeListener(event: string, handler?: (params: any) => void): this;
  detach(): Promise<void>;
}

/** A dedicated web worker a page started. */
export interface Worker {
  url(): string;
  /** Runs in the worker's global scope; `arg` crosses by value. */
  evaluate<R, Arg>(pageFunction: PageFunction<Arg, R>, arg: Arg): Promise<NoInfer<R>>;
  evaluate<R>(pageFunction: PageFunction<void, R>, arg?: undefined): Promise<NoInfer<R>>;
  evaluateHandle<R, Arg>(pageFunction: PageFunction<Arg, R>, arg: Arg): Promise<JSHandle<R>>;
  evaluateHandle<R>(pageFunction: PageFunction<void, R>, arg?: undefined): Promise<JSHandle<R>>;
  waitForEvent(event: 'close', optionsOrPredicate?: number | ((worker: Worker) => boolean | Promise<boolean>) | { predicate?: (worker: Worker) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal }): Promise<Worker>;
  waitForEvent(event: 'console', optionsOrPredicate?: number | ((message: ConsoleMessage) => boolean | Promise<boolean>) | { predicate?: (message: ConsoleMessage) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal }): Promise<ConsoleMessage>;
  on(event: 'close', listener: (worker: Worker) => void): this;
  on(event: 'console', listener: (message: ConsoleMessage) => void): this;
  addListener(event: 'close', listener: (worker: Worker) => void): this;
  addListener(event: 'console', listener: (message: ConsoleMessage) => void): this;
  prependListener(event: 'close', listener: (worker: Worker) => void): this;
  prependListener(event: 'console', listener: (message: ConsoleMessage) => void): this;
  once(event: 'close', listener: (worker: Worker) => void): this;
  once(event: 'console', listener: (message: ConsoleMessage) => void): this;
  off(event: 'close' | 'console', listener?: (arg: any) => void): this;
  removeListener(event: 'close' | 'console', listener?: (arg: any) => void): this;
}

/** What each page event hands its listeners and `waitForEvent`. */
export interface PageEventMap {
  close: Page;
  console: ConsoleMessage;
  crash: Page;
  dialog: Dialog;
  dialogclosed: Dialog;
  domcontentloaded: Page;
  download: Download;
  filechooser: FileChooser;
  frameattached: Frame;
  framedetached: Frame;
  framenavigated: Frame;
  load: Page;
  /** What a listener or a route handler of the page failed with. Uncaught when nobody listens for it. */
  error: Error;
  pageerror: Error;
  popup: Page;
  request: Request;
  requestfailed: Request;
  requestfinished: Request;
  response: Response;
  websocket: WebSocket;
  worker: Worker;
}

/** What each context event hands its listeners and `waitForEvent`. */
export interface BrowserContextEventMap {
  close: BrowserContext;
  console: ConsoleMessage;
  dialog: Dialog;
  dialogclosed: Dialog;
  download: Download;
  frameattached: Frame;
  framedetached: Frame;
  framenavigated: Frame;
  page: Page;
  pageclose: Page;
  pageload: Page;
  request: Request;
  requestfailed: Request;
  requestfinished: Request;
  response: Response;
  /** Chromium only. */
  serviceworker: Worker;
  /** What a listener or a route handler of the context failed with. Uncaught when nobody listens for it. */
  error: Error;
  weberror: WebError;
}

export type BrowserContextEvent =
  | 'close'
  | 'console'
  | 'dialog'
  | 'dialogclosed'
  | 'download'
  | 'error'
  | 'frameattached'
  | 'framedetached'
  | 'framenavigated'
  | 'page'
  | 'pageclose'
  | 'pageload'
  | 'request'
  | 'requestfailed'
  | 'requestfinished'
  | 'response'
  | 'serviceworker'
  | 'weberror';

export type PageEvent =
  | 'close'
  | 'console'
  | 'crash'
  | 'dialog'
  | 'dialogclosed'
  | 'domcontentloaded'
  | 'download'
  | 'error'
  | 'filechooser'
  | 'frameattached'
  | 'framedetached'
  | 'framenavigated'
  | 'load'
  | 'pageerror'
  | 'popup'
  | 'request'
  | 'requestfailed'
  | 'requestfinished'
  | 'response'
  | 'websocket'
  | 'worker';

export interface AnnotateOptions {
  /** Shown to the person above the dock. */
  prompt?: string;
  /** How long `annotate()` waits, in milliseconds. Default 300000. */
  timeoutMs?: number;
  /** Source paths are reported relative to this directory. */
  workspaceRoot?: string;
  /** Where screenshots are saved. None are saved without it. */
  artifactDir?: string;
  /** Resolve component sources and styles. Default true. */
  resolveSources?: boolean;
  /** Attach recent failed requests and console errors. Default true. */
  includeCausalContext?: boolean;
}

export interface VerifyAnnotationsOptions {
  /** How long to wait for the page to settle and change. Default 3000. */
  settleTimeoutMs?: number;
  /** Also check for horizontal overflow at 390x844. */
  checkMobileOverflow?: boolean;
  /** Return a regression test for the pins. */
  graduate?: boolean;
  /** Where the before and after image is saved. */
  artifactDir?: string;
  /** Do recorded steps again on any site. Without it, only on this machine and its network. */
  replayAnywhere?: boolean;
}

export interface AnnotationRect { x: number; y: number; width: number; height: number }

export interface AnnotationSourceFrame {
  component: string;
  env?: string;
  workspaceFile?: string;
  untrustedSourceUrl?: string;
  line?: number;
  column?: number;
}

export interface Annotation {
  id: string;
  number: number;
  kind: 'element' | 'region' | 'text_selection' | 'flow';
  intent: 'fix' | 'layout' | 'copy' | 'bug' | 'question';
  note: string;
  /** Whether a person dropped the pin, rather than a script through the API. */
  trustedHumanInput: boolean;
  target: {
    interactiveLocator?: string;
    exactSelector?: string;
    framePath?: string[];
    tag: string;
    id?: string;
    testId?: string;
    role?: string;
    accessibleName?: string;
    states?: string[];
    innerText?: string;
    selectedText?: string;
    outerHtml?: string;
    /** Viewport position when the pin was dropped. */
    rect: AnnotationRect;
    isFixed?: boolean;
    regionChildren?: string[];
  };
  source?: { framework?: string; component?: AnnotationSourceFrame; ownerStack?: AnnotationSourceFrame[] };
  css?: { classes?: string[]; computed?: [string, string][]; contrastRatio?: number };
  /** What the note is about for kind `flow`; for a pin, what was done in the document before it. */
  flow?: AnnotationFlow;
  /** Document the pin was dropped on. */
  pageUrl?: string;
  /** What the page and the element looked like at the drop, which a check compares against. */
  baseline?: { documentOriginMs: number; scrollX: number; scrollY: number; viewportWidth: number; viewportHeight: number };
  /** Further elements the note is about. */
  related?: { target: Annotation['target']; source?: Annotation['source'] }[];
  /** Changes tried on the live page, as computed values. `property` is a CSS property or `text`. */
  edits?: { property: string; before: string; after: string }[];
  /** Freehand strokes in viewport pixels. */
  strokes?: [number, number][][];
  status: 'open' | 'question' | 'resolved' | 'dismissed';
  thread?: { role: 'human' | 'agent'; text: string; createdAtMs: number; delivered?: boolean }[];
  createdAtMs: number;
}

/** What a person did, step by step. */
export interface AnnotationFlow {
  id: string;
  /** Page it starts on. */
  url: string;
  viewportWidth: number;
  viewportHeight: number;
  steps: {
    number: number;
    /** The action, as the recorder writes it: `type`, `selector`, `locator` and what else it takes. */
    action: { type: string; page: string; selector?: string; locator?: string; popup?: string; [detail: string]: unknown };
    /** Milliseconds since the first step. */
    atMs: number;
    note?: string;
    imageUri?: string;
    /** The page once the step had taken effect, unless the next one came too soon. */
    after?: {
      url: string;
      problems: {
        failedRequests?: { method: string; url: string; status: number }[];
        consoleErrors?: { kind: string; text: string }[];
      };
      /** Lines of the accessibility tree that appeared (`+`) or went away (`-`). */
      changes?: string[];
      text?: string;
    };
  }[];
  droppedSteps?: number;
  /** Names of the secrets typed. Their values stay on the machine. */
  secrets?: string[];
  hasStartState?: boolean;
  /** The person lets it be repeated beyond this machine and its network. */
  mayReplay?: boolean;
  /** What doing it again right after recording it showed. `enough` are the steps that suffice. */
  proof?: { happensAgain: boolean; enough?: number[]; firstDifference?: AnnotationFlowReplay['firstDifference'] };
}

/** How doing a flow again went. */
export interface AnnotationFlowReplay {
  atMs: number;
  stepsRun: number;
  /** The first step after which the page was not what it had been. */
  firstDifference?: {
    step: number;
    kind: 'action' | 'url' | 'requests' | 'errors' | 'content';
    recorded: string;
    now: string;
  };
  newProblems?: string[];
  sameProblems?: string[];
}

/** Problems of a page and its pinned elements. Only the ones not there at the drop fail a check. */
export interface AnnotationGuardrails {
  horizontalOverflow: boolean;
  elementClipped: boolean;
  /** Content is laid out past the element's box and over its neighbours. */
  contentSpills: boolean;
  zeroSize: boolean;
  contrastRatio?: number;
  contrastFailed: boolean;
  postSettleConsoleErrors: number;
  postSettlePageErrors: number;
  mobileHorizontalOverflow?: boolean;
  /** What was already wrong when the pin was dropped. */
  preexisting?: string[];
  issues?: string[];
}

export interface AnnotationBatch {
  id: string;
  state: 'pending' | 'acknowledged' | 'verified' | 'dismissed';
  url: string;
  title: string;
  viewportWidth: number;
  viewportHeight: number;
  devicePixelRatio: number;
  prompt?: string;
  /** The page changed or removed the overlay while pins were being placed. */
  tampered?: boolean;
  pins: Annotation[];
  beforeCleanPath?: string;
  annotatedImagePath?: string;
  createdAtMs: number;
  lastVerification?: AnnotationVerifyReport;
}

export interface AnnotationVerifyReport {
  batchId: string;
  passed: boolean;
  verifiedAtMs: number;
  pins: {
    pinId: string;
    number: number;
    status: 'verified' | 'unchanged' | 'incomplete' | 'regressed' | 'removed' | 'ambiguous' | 'other_page';
    relocated: boolean;
    changed?: boolean;
    healthy: boolean;
    pixelDiffPercent?: number;
    edits?: { property: string; wanted: string; actual: string; met: boolean }[];
    /** For a flow. */
    replay?: AnnotationFlowReplay;
    guardrails: AnnotationGuardrails;
  }[];
  guardrails: AnnotationGuardrails;
  beforeAfterPath?: string;
  graduated?: { script: string; bdd: string };
}

export interface Page {
  readonly webmcp: WebMCP;
  goto(url: string, options?: GotoOptions): Promise<Response | null>;
  goBack(options?: GotoOptions): Promise<Response | null>;
  goForward(options?: GotoOptions): Promise<Response | null>;
  reload(options?: GotoOptions): Promise<Response | null>;
  url(): string;
  title(): Promise<string>;
  content(options?: { includeShadow?: boolean }): Promise<string>;
  setContent(html: string, options?: SetContentOptions): Promise<void>;
  close(options?: { runBeforeUnload?: boolean; reason?: string }): Promise<void>;
  isClosed(): boolean;
  bringToFront(): Promise<void>;

  locator(selectorOrLocator: string | Locator, options?: LocatorFilterOptions): Locator;
  getByRole(role: string, options?: GetByRoleOptions): Locator;
  getByText(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByLabel(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByPlaceholder(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByAltText(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByTitle(text: string | RegExp, options?: GetByTextOptions): Locator;
  getByTestId(testId: string | RegExp): Locator;
  frameLocator(selector?: string): FrameLocator;
  getByRef(ref: string): Locator;
  ariaSnapshot(
    options?: TimeoutOption & { mode?: 'ai' | 'default'; depth?: number; boxes?: boolean },
  ): Promise<string>;
  ariaSnapshotJSON(
    options?: TimeoutOption & { mode?: 'ai' | 'default'; depth?: number; boxes?: boolean },
  ): Promise<AriaSnapshotJSON>;
  frames(): Frame[];
  mainFrame(): Frame;
  frame(nameOrOptions: string | { name?: string; url?: string | RegExp }): Frame | null;

  addLocatorHandler(
    locator: Locator,
    handler: (locator: Locator) => Promise<unknown> | unknown,
    options?: { noWaitAfter?: boolean; times?: number },
  ): void;
  removeLocatorHandler(locator: Locator): void;

  click(selector: string, options?: ClickOptions): Promise<void>;
  dblclick(selector: string, options?: ClickOptions): Promise<void>;
  setChecked(selector: string, checked: boolean, options?: ClickOptions): Promise<void>;
  dispatchEvent(selector: string, type: string, eventInit?: Record<string, unknown>, options?: TimeoutOption): Promise<void>;
  fill(selector: string, value: string, options?: FillOptions): Promise<void>;
  press(selector: string, key: string, options?: TimeoutOption & { delay?: number }): Promise<void>;
  type(selector: string, text: string, options?: TimeoutOption & { delay?: number }): Promise<void>;
  check(selector: string, options?: ClickOptions): Promise<void>;
  uncheck(selector: string, options?: ClickOptions): Promise<void>;
  hover(selector: string, options?: ClickOptions): Promise<void>;
  focus(selector: string, options?: TimeoutOption): Promise<void>;
  selectOption(
    selector: string,
    values: string | string[] | SelectOptionValues | SelectOptionValues[] | null,
    options?: TimeoutOption & { force?: boolean }
  ): Promise<string[]>;
  setInputFiles(
    selector: string,
    files: string | string[] | { name: string; mimeType: string; buffer: Uint8Array | Buffer } | Array<{ name: string; mimeType: string; buffer: Uint8Array | Buffer }>,
    options?: TimeoutOption
  ): Promise<void>;
  dragAndDrop(source: string, target: string, options?: TimeoutOption & { force?: boolean; sourcePosition?: { x: number; y: number }; targetPosition?: { x: number; y: number }; steps?: number; trial?: boolean }): Promise<void>;
  tap(selector: string, options?: ClickOptions): Promise<void>;
  // ferridriver extensions (NOT Playwright): coordinate click and an
  // interpolated mouse move (Playwright equivalent: mouse.move with
  // steps).
  clickAt(x: number, y: number): Promise<void>;
  moveMouseSmooth(fromX: number, fromY: number, toX: number, toY: number, steps: number): Promise<void>;

  textContent(selector: string, options?: SelectorReadOptions): Promise<string | null>;
  innerText(selector: string, options?: SelectorReadOptions): Promise<string>;
  innerHTML(selector: string, options?: SelectorReadOptions): Promise<string>;
  inputValue(selector: string, options?: SelectorReadOptions): Promise<string>;
  getAttribute(selector: string, name: string, options?: SelectorReadOptions): Promise<string | null>;
  isVisible(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isHidden(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isEnabled(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isDisabled(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isChecked(selector: string, options?: SelectorReadOptions): Promise<boolean>;
  isEditable(selector: string, options?: SelectorReadOptions): Promise<boolean>;

  evaluate<R, Arg>(pageFunction: PageFunction<Arg, R>, arg: Arg, options?: EvaluateOptions): Promise<NoInfer<R>>;
  evaluate<R>(pageFunction: PageFunction<void, R>, arg?: undefined, options?: EvaluateOptions): Promise<NoInfer<R>>;
  evaluateHandle<R, Arg>(pageFunction: PageFunction<Arg, R>, arg: Arg, options?: EvaluateOptions): Promise<JSHandle<R>>;
  evaluateHandle<R>(pageFunction: PageFunction<void, R>, arg?: undefined, options?: EvaluateOptions): Promise<JSHandle<R>>;
  pause(): Promise<void>;
  requestGC(): Promise<void>;
  snapshotForAI(options?: { depth?: number; track?: string }): Promise<{ full: string; incremental?: string; refMap: Record<string, number> }>;
  workers(): Worker[];
  /** The last 100 requests the page issued, oldest first. */
  requests(): Promise<Request[]>;
  consoleMessages(options?: { filter?: 'all' | 'since-navigation' }): ConsoleMessage[];
  clearConsoleMessages(): void;
  pageErrors(options?: { filter?: 'all' | 'since-navigation' }): Error[];
  clearPageErrors(): void;
  $(selector: string, options?: { strict?: boolean }): Promise<ElementHandle | null>;
  $$(selector: string): Promise<ElementHandle[]>;
  // querySelector/querySelectorAll are the NAPI-mirrored long names for
  // $/$$ (ferridriver extension).
  querySelector(selector: string, options?: { strict?: boolean }): Promise<ElementHandle | null>;
  querySelectorAll(selector: string): Promise<ElementHandle[]>;
  $eval<K extends keyof HTMLElementTagNameMap, R, Arg>(selector: K, pageFunction: PageFunctionOn<HTMLElementTagNameMap[K], Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  $eval<R, Arg, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(selector: string, pageFunction: PageFunctionOn<E, Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  $$eval<K extends keyof HTMLElementTagNameMap, R, Arg>(selector: K, pageFunction: PageFunctionOn<HTMLElementTagNameMap[K][], Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  $$eval<R, Arg, E extends SVGElement | HTMLElement = SVGElement | HTMLElement>(selector: string, pageFunction: PageFunctionOn<E[], Arg, R>, arg?: Arg): Promise<NoInfer<R>>;
  addInitScript(script: Function | string | { content?: string; path?: string }, arg?: unknown, options?: EvaluateOptions): Promise<Disposable>;
  addScriptTag(options?: { url?: string; path?: string; content?: string; type?: string }): Promise<ElementHandle>;
  addStyleTag(options?: { url?: string; path?: string; content?: string }): Promise<ElementHandle>;
  exposeFunction(name: string, callback: Function): Promise<void>;
  exposeBinding(name: string, callback: (source: BindingSource, ...args: any[]) => any, options?: { handle?: boolean }): Promise<void>;

  waitForSelector(selector: string, options?: WaitForSelectorOptions): Promise<ElementHandle | null>;
  waitForFunction(pageFunction: Function | string, arg?: unknown, options?: TimeoutOption & { polling?: number | 'raf' }): Promise<JSHandle>;
  waitForLoadState(state?: 'load' | 'domcontentloaded' | 'networkidle', options?: TimeoutOption): Promise<void>;
  waitForURL(url: string | RegExp | ((url: URL) => boolean | Promise<boolean>), options?: TimeoutOption & { waitUntil?: 'load' | 'domcontentloaded' | 'networkidle' | 'commit' }): Promise<void>;
  waitForNavigation(options?: WaitForNavigationOptions): Promise<Response | null>;
  waitForTimeout(timeout: number): Promise<void>;
  waitForEvent<K extends keyof PageEventMap>(event: K, optionsOrPredicate?: number | ((event: PageEventMap[K]) => boolean | Promise<boolean>) | { predicate?: (event: PageEventMap[K]) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal }): Promise<PageEventMap[K]>;
  waitForRequest(urlOrPredicate: string | RegExp | ((request: Request) => boolean | Promise<boolean>), options?: TimeoutOption): Promise<Request>;
  waitForResponse(urlOrPredicate: string | RegExp | ((response: Response) => boolean | Promise<boolean>), options?: TimeoutOption): Promise<Response>;

  // Page-level route returns a Disposable that reverses the
  // registration (a ferridriver extension mirroring Playwright's
  // internal DisposableStub at client/page.ts:535).
  route(url: string | RegExp | ((url: URL) => boolean), handler: (route: Route, request: Request) => void | Promise<void>, options?: { times?: number }): Promise<Disposable>;
  routeFromHAR(har: string, options?: { notFound?: 'abort' | 'fallback'; url?: string | RegExp; update?: boolean; updateContent?: 'embed' | 'attach' }): Promise<void>;
  unroute(url: string | RegExp | ((url: URL) => boolean), handler?: (route: Route, request: Request) => void | Promise<void>): Promise<void>;
  unrouteAll(options?: { behavior?: 'wait' | 'ignoreErrors' | 'default' }): Promise<void>;
  routeWebSocket(url: string | RegExp | ((url: URL) => boolean), handler: (ws: WebSocketRoute) => void | Promise<void>): Promise<void>;
  /**
   * ferridriver extension: answer requests from `ferrimock` mocks, the ones
   * registered with `http.get(...)` and the like and those in files.
   */
  routeMock(options?: RouteMockOptions): Promise<MockRouteHandle>;
  routeMock(handlers: unknown[], options?: RouteMockOptions): Promise<MockRouteHandle>;

  screenshot(options?: ScreenshotOptions): Promise<Buffer>;
  /** Chromium, and Firefox over BiDi, which ignores what BiDi has no field for. */
  pdf(options?: PDFOptions): Promise<Buffer>;
  /** Chromium DevTools performance trace events. Chromium only. */
  startTracing(categories?: string[]): Promise<void>;
  stopTracing(): Promise<Array<Record<string, unknown>>>;
  metrics(): Promise<Array<{ name: string; value: number }>>;
  /** Playwright's `page.coverage`: JavaScript and CSS coverage, Chromium only. */
  readonly coverage: Coverage;
  /** Chromium precise JavaScript coverage from the DevTools Profiler domain. */
  startJSCoverage(options?: { callCount?: boolean; detailed?: boolean; allowTriggeredUpdates?: boolean }): Promise<Record<string, unknown>>;
  takeJSCoverage(): Promise<{ result: Array<Record<string, unknown>>; timestamp: number }>;
  stopJSCoverage(): Promise<Record<string, unknown>>;
  /** Chromium sampled JavaScript CPU profile from the DevTools Profiler domain. */
  startCPUProfile(): Promise<Record<string, unknown>>;
  stopCPUProfile(): Promise<{ profile: Record<string, unknown> }>;

  // A ferridriver extension, not a Playwright method: Playwright's
  // `page.accessibility` is the accessibility TREE, a different
  // question. This runs axe-core in the page and reports what it found.
  // Needs the engine on disk: `ferridriver install axe`.
  checkAccessibility(options?: AccessibilityOptions): Promise<AccessibilityReport>;

  // Lighthouse SEO, Best Practices, and Security header audits over the
  // live page, ported from Lighthouse's own source.
  checkPageQuality(options?: PageQualityOptions): Promise<PageQualityReport>;

  /**
   * Record a Chrome performance trace (plus optional JS/CSS coverage and
   * Blink selector stats) and return Core Web Vitals, Lighthouse v12
   * Performance scoring, Lantern simulated projections, main-thread
   * diagnostics, waterfall requests, and DevTools insights. Chromium only.
   */
  analyzePerformance(options?: PerformanceOptions): Promise<PerformanceReport>;

  /**
   * Run a unified Lighthouse-style audit across Performance, Accessibility,
   * Best Practices, SEO, and Security headers, computing 0–100 category
   * scores and evaluating optional CI budget thresholds.
   */
  audit(options?: AuditOptions): Promise<AuditReport>;

  // Capture a V8 heap snapshot, garbage collected first, and hand back
  // a handle with the queries on it. Chromium-only: the format is V8's,
  // so this rejects with Unsupported on webkit and bidi.
  takeHeapSnapshot(): Promise<HeapSnapshot>;

  // The tools the page offers about itself, from its own answer to a
  // `devtoolstooldiscovery` event. A DOM event rather than a protocol,
  // so it answers the same on every backend.
  developerTools(): Promise<PageToolGroup[]>;
  executeDeveloperTool(name: string, params?: Record<string, unknown>): Promise<unknown>;

  // Highlight elements under the cursor and resolve with a Locator for
  // whichever one is clicked. Waits as long as the reader takes;
  // `cancelPickLocator` ends it without a selection and rejects the
  // pending call. `ferridriver codegen --pick-locator` is this from a
  // terminal.
  pickLocator(): Promise<Locator>;

  // Visual annotation: a person pins elements in an overlay on the page and
  // sends them as a batch. Works in every browser that draws; only Chromium also tells where
  // event handlers and CSS rules are written, and sees into closed shadow roots.
  annotateSupport(): 'full' | 'unsupported';
  annotate(options?: AnnotateOptions): Promise<AnnotationBatch>;
  enableAnnotations(options?: AnnotateOptions): Promise<void>;
  disableAnnotations(): Promise<void>;
  annotations(): Promise<AnnotationBatch[]>;
  /** Tell the person something about a sent pin, named by id or number. */
  answerAnnotation(
    batchId: string,
    pin: string | number,
    message: string,
    options?: { status?: 'question' | 'resolved' | 'dismissed' },
  ): Promise<Annotation>;
  /** Take the messages people wrote about sent pins that nobody has taken yet. */
  annotationReplies(): Promise<{ batchId: string; pin: Annotation }[]>;
  verifyAnnotations(batchOrId: string | AnnotationBatch, options?: VerifyAnnotationsOptions): Promise<AnnotationVerifyReport>;
  cancelPickLocator(): Promise<void>;
  hideHighlight(): Promise<void>;

  setViewportSize(size: { width: number; height: number }): Promise<void>;
  viewportSize(): { width: number; height: number } | null;
  setExtraHTTPHeaders(headers: Record<string, string>): Promise<void>;
  emulateMedia(options?: { media?: 'screen' | 'print' | null; colorScheme?: 'light' | 'dark' | 'no-preference' | null; reducedMotion?: 'reduce' | 'no-preference' | null; forcedColors?: 'active' | 'none' | null; contrast?: 'more' | 'less' | 'no-preference' | null }): Promise<void>;
  setDefaultTimeout(timeout: number): void;
  setDefaultNavigationTimeout(timeout: number): void;

  // The Node emitter surface Playwright exposes: registrations chain,
  // removal is by function identity.
  on<K extends keyof PageEventMap>(event: K, handler: (arg: PageEventMap[K]) => void): this;
  addListener<K extends keyof PageEventMap>(event: K, handler: (arg: PageEventMap[K]) => void): this;
  once<K extends keyof PageEventMap>(event: K, handler: (arg: PageEventMap[K]) => void): this;
  prependListener<K extends keyof PageEventMap>(event: K, handler: (arg: PageEventMap[K]) => void): this;
  prependOnceListener<K extends keyof PageEventMap>(event: K, handler: (arg: PageEventMap[K]) => void): this;
  off<K extends keyof PageEventMap>(event: K, handler?: (arg: PageEventMap[K]) => void): this;
  removeListener<K extends keyof PageEventMap>(event: K, handler?: (arg: PageEventMap[K]) => void): this;
  removeAllListeners(event?: PageEvent): this;
  removeAllListeners(event: PageEvent | undefined, options: { behavior?: 'wait' | 'ignoreErrors' | 'default' }): Promise<void>;
  listeners(event: PageEvent): ((arg: unknown) => void)[];
  rawListeners(event: PageEvent): ((arg: unknown) => void)[];
  listenerCount(event: PageEvent): number;
  eventNames(): PageEvent[];
  setMaxListeners(max: number): this;
  getMaxListeners(): number;

  keyboard: Keyboard;
  mouse: Mouse;
  touchscreen: Touchscreen;
  clock: Clock;
  // Context-bound API request client (page.request IS context.request):
  // shares the browser context's cookies in both directions.
  request: APIRequestContext;
  context(): BrowserContext;
  opener(): Promise<Page | null>;
  video(): Video | null;
  readonly screencast: Screencast;
  // ferridriver extensions: driver-side WebStorage accessors and a
  // page-to-markdown snapshot.
  readonly localStorage: WebStorage;
  readonly sessionStorage: WebStorage;
  markdown(): Promise<string>;
}

export interface Touchscreen {
  tap(x: number, y: number): Promise<void>;
}

export interface Disposable {
  dispose(): Promise<void>;
  [Symbol.asyncDispose]?(): Promise<void>;
}

export interface ScreencastFrame {
  data: Buffer;
  timestamp: number;
  viewportWidth: number;
  viewportHeight: number;
}

export interface ScreencastStartOptions {
  path?: string;
  size?: { width: number; height: number };
  fps?: number;
  quality?: number;
  onFrame?: (frame: ScreencastFrame) => void | Promise<void>;
}

export interface ScreencastActionStyle {
  point?: string | Record<string, string>;
  highlight?: string | Record<string, string>;
  title?: string | Record<string, string>;
}

export interface ScreencastShowActionsOptions {
  position?: 'top-left' | 'top' | 'top-right' | 'bottom-left' | 'bottom' | 'bottom-right';
  duration?: number;
  fontSize?: number;
  cursor?: boolean;
  style?: ScreencastActionStyle;
}

export interface Screencast {
  start(options?: ScreencastStartOptions): Promise<Disposable>;
  stop(): Promise<void>;
  showActions(options?: ScreencastShowActionsOptions): Promise<Disposable>;
  hideActions(): Promise<void>;
  showOverlay(html: string, options?: { duration?: number }): Promise<Disposable>;
  hideOverlay(id?: string): Promise<void>;
  showOverlays(): Promise<void>;
  hideOverlays(): Promise<void>;
  showChapter(title: string, options?: { description?: string; duration?: number }): Promise<void>;
}

/** What an `exposeBinding` callback is called with first: where the call came from. */
export interface BindingSource {
  context: BrowserContext;
  page: Page;
  frame: Frame;
}

export interface Cookie {
  name: string;
  value: string;
  domain?: string;
  path?: string;
  url?: string;
  expires?: number;
  httpOnly?: boolean;
  secure?: boolean;
  sameSite?: 'Strict' | 'Lax' | 'None';
  partitionKey?: string;
}

/** One IndexedDB database of an origin, as Playwright's `storageState` writes it. */
export interface IndexedDBDatabase {
  name: string;
  version: number;
  stores: Array<{
    name: string;
    autoIncrement: boolean;
    keyPath?: string;
    keyPathArray?: string[];
    records: Array<{ key?: unknown; keyEncoded?: unknown; value?: unknown; valueEncoded?: unknown }>;
    indexes: Array<{ name: string; keyPath?: string; keyPathArray?: string[]; multiEntry: boolean; unique: boolean }>;
  }>;
}

/** One file or directory of an origin's private file system. */
export interface OPFSEntry {
  path: string;
  type: 'file' | 'directory';
  base64?: string;
}

export interface StorageState {
  cookies: Cookie[];
  origins: Array<{
    origin: string;
    localStorage: Array<{ name: string; value: string }>;
    /** Present when asked for with `storageState({ indexedDB: true })`. */
    indexedDB?: IndexedDBDatabase[];
    /** Present when asked for with `storageState({ opfs: true })`. */
    opfs?: OPFSEntry[];
  }>;
  credentials?: VirtualCredential[];
}

/** A WebAuthn passkey; every binary field is base64url. */
export interface VirtualCredential {
  id: string;
  rpId: string;
  userHandle: string;
  privateKey: string;
  publicKey: string;
  signCount: number;
}

/** The context's virtual WebAuthn authenticator. */
export interface Credentials {
  create(rpId: string, options?: { id?: string; userHandle?: string; privateKey?: string; publicKey?: string; signCount?: number }): Promise<VirtualCredential>;
  get(options?: { id?: string; rpId?: string }): Promise<VirtualCredential[]>;
  delete(id: string): Promise<void>;
  install(): Promise<void>;
}

export interface DebuggerLocation {
  file: string;
  line?: number;
  column?: number;
}

export interface DebuggerPausedDetails {
  location: DebuggerLocation;
  title: string;
}

export interface Debugger {
  on(event: 'pausedstatechanged', listener: () => void): this;
  once(event: 'pausedstatechanged', listener: () => void): this;
  addListener(event: 'pausedstatechanged', listener: () => void): this;
  removeListener(event: 'pausedstatechanged', listener: () => void): this;
  off(event: 'pausedstatechanged', listener?: () => void): this;
  prependListener(event: 'pausedstatechanged', listener: () => void): this;
  requestPause(): Promise<void>;
  resume(): Promise<void>;
  next(): Promise<void>;
  runTo(location: DebuggerLocation): Promise<void>;
  pausedDetails(): DebuggerPausedDetails | null;
}

export interface RouteMockOptions {
  /** A folder of mock files. */
  dir?: string;
  /** One mock file: YAML, JSON, HAR or a GraphQL schema. */
  file?: string;
  files?: string[];
  /** A file or a folder, whichever it is. */
  path?: string;
  /** Mocks written out here, in the format of the files. */
  yaml?: string;
  json?: string;
  har?: string;
  harOptions?: {
    /** Answer as slowly as the recording did. Default true. */
    preserveLatency?: boolean;
    /** How a recorded URL has to match. Default `'hostScoped'`. */
    urlMatching?: 'exact' | 'hostScoped' | 'pathOnly';
  };
  /** Only requests whose URL matches are looked at. */
  url?: string | RegExp;
  /** What a request no mock answers gets. Default `'continue'`: the network. */
  notFound?: 'continue' | 'abort' | { status: number; body?: string };
  /** Keep a list of those requests for `unmatched()`. */
  trackUnmatched?: boolean;
  /** Set false to leave out the handlers registered from script. */
  drainRegistered?: boolean;
}

export interface MockStats {
  hits: number;
  misses: number;
  networkErrors: number;
  upstreamPatches: number;
  canariesApplied: number;
}

export interface MockCoverage {
  mockId: string;
  count: number;
  priority: number;
  enabled: boolean;
  sourceFile?: string;
}

export interface MockCoverageReport {
  served: MockCoverage[];
  unused: MockCoverage[];
  totalMatches: number;
  /** `machine.state` of each state nothing reached. */
  unreachedStates: string[];
  /** `machine.state --event->` of each move nothing made. */
  untakenEdges: string[];
}

export interface UnmatchedRequests {
  requests: { method: string; path: string; count: number; firstSeen: string; lastSeen: string }[];
  total: number;
  /** How many more there were than the list holds. */
  dropped: number;
}

/** The mocks one `routeMock()` put in place. */
export interface MockRouteHandle {
  dispose(): Promise<void>;
  /** The same as `dispose()`. */
  remove(): Promise<void>;
  mockCount(): number;
  stats(): MockStats;
  coverage(): MockCoverageReport;
  unmatched(): UnmatchedRequests;
  /** Throws unless mock `id` answered `expected` times, at least once by default. Returns how often it did. */
  verify(
    id: string,
    expected?: number | 'never' | 'once' | 'called' | { exactly?: number; atLeast?: number; atMost?: number; never?: boolean }
  ): number;
}

export interface BrowserContext {
  newPage(options?: { background?: boolean }): Promise<Page>;
  // Playwright's pages() is synchronous; ferridriver resolves the list
  // from the Rust browser state, so it is a promise here.
  pages(): Page[];
  /** @deprecated Always empty: background pages went with Manifest V2 extensions. */
  backgroundPages(): Page[];
  /** The service workers running in the context. Chromium only; empty elsewhere. */
  serviceWorkers(): Worker[];
  readonly debugger: Debugger;
  /** What every `routeMock()` still in place has answered. */
  activeMocks(): { mockCount: number; stats: MockStats; coverage: MockCoverageReport }[];
  /** Takes all of them away, with the handlers registered since. Answers how many. */
  clearMocks(): Promise<number>;
  // pages() after asking the browser which windows it has: a classic
  // WebDriver session is not told of one opened behind its back.
  discoverPages(): Promise<Page[]>;
  close(): Promise<void>;
  cookies(urls?: string | string[]): Promise<Cookie[]>;
  addCookies(cookies: Cookie[]): Promise<void>;
  clearCookies(options?: { name?: string | RegExp; domain?: string | RegExp; path?: string | RegExp }): Promise<void>;
  // ferridriver extension mirroring the NAPI binding.
  deleteCookie(name: string, domain?: string): Promise<void>;
  setStorageState(state: StorageState): Promise<void>;
  setHTTPCredentials(credentials: HttpCredentials | HttpCredentials[] | null): Promise<void>;
  isClosed(): Promise<boolean>;
  grantPermissions(permissions: string[], options?: { origin?: string }): Promise<void>;
  clearPermissions(): Promise<void>;
  setGeolocation(geolocation: { latitude: number; longitude: number; accuracy?: number } | null): Promise<void>;
  setOffline(offline: boolean): Promise<void>;
  /** For the pages open now and the ones opened later. */
  setUserAgent(userAgent: string): Promise<void>;
  /** ferridriver extension, Chromium only: throttle every page; `null` lifts it. */
  setNetworkConditions(conditions: NetworkPreset | NetworkConditions | null): Promise<void>;
  /** ferridriver extension, Chromium only: slow the CPU by `rate` (4 is four times slower); `null` lifts it. */
  setCPUThrottling(rate: number | null): Promise<void>;
  setExtraHTTPHeaders(headers: Record<string, string>): Promise<void>;
  storageState(options?: { path?: string; indexedDB?: boolean; opfs?: boolean; credentials?: boolean }): Promise<StorageState>;
  addInitScript(script: Function | string | { content?: string; path?: string }, arg?: unknown, options?: EvaluateOptions): Promise<Disposable>;
  // Context-level expose returns a Disposable that unregisters the
  // binding and removes the page-side window proxy (a ferridriver
  // extension over Playwright's void return).
  exposeFunction(name: string, callback: Function): Promise<Disposable>;
  exposeBinding(name: string, callback: (source: BindingSource, ...args: any[]) => any, options?: { handle?: boolean }): Promise<Disposable>;
  route(url: string | RegExp | ((url: URL) => boolean), handler: (route: Route, request: Request) => void | Promise<void>, options?: { times?: number }): Promise<void>;
  routeWebSocket(url: string | RegExp | ((url: URL) => boolean), handler: (ws: WebSocketRoute) => void | Promise<void>): Promise<void>;
  /**
   * ferridriver extension: answer requests from `ferrimock` mocks, the ones
   * registered with `http.get(...)` and the like and those in files.
   */
  routeMock(options?: RouteMockOptions): Promise<MockRouteHandle>;
  routeMock(handlers: unknown[], options?: RouteMockOptions): Promise<MockRouteHandle>;
  unroute(url: string | RegExp | ((url: URL) => boolean), handler?: (route: Route, request: Request) => void | Promise<void>): Promise<void>;
  unrouteAll(options?: { behavior?: 'wait' | 'ignoreErrors' | 'default' }): Promise<void>;
  waitForEvent<K extends keyof BrowserContextEventMap>(event: K, optionsOrPredicate?: number | ((event: BrowserContextEventMap[K]) => boolean | Promise<boolean>) | { predicate?: (event: BrowserContextEventMap[K]) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal }): Promise<BrowserContextEventMap[K]>;
  on<K extends keyof BrowserContextEventMap>(event: K, handler: (arg: BrowserContextEventMap[K]) => void): this;
  addListener<K extends keyof BrowserContextEventMap>(event: K, handler: (arg: BrowserContextEventMap[K]) => void): this;
  once<K extends keyof BrowserContextEventMap>(event: K, handler: (arg: BrowserContextEventMap[K]) => void): this;
  prependListener<K extends keyof BrowserContextEventMap>(event: K, handler: (arg: BrowserContextEventMap[K]) => void): this;
  prependOnceListener<K extends keyof BrowserContextEventMap>(event: K, handler: (arg: BrowserContextEventMap[K]) => void): this;
  off<K extends keyof BrowserContextEventMap>(event: K, handler?: (arg: BrowserContextEventMap[K]) => void): this;
  removeListener<K extends keyof BrowserContextEventMap>(event: K, handler?: (arg: BrowserContextEventMap[K]) => void): this;
  removeAllListeners(event?: string): this;
  removeAllListeners(event: string | undefined, options: { behavior?: 'wait' | 'ignoreErrors' | 'default' }): Promise<void>;
  listeners(event: string): ((arg: unknown) => void)[];
  rawListeners(event: string): ((arg: unknown) => void)[];
  listenerCount(event: string): number;
  eventNames(): string[];
  setMaxListeners(max: number): this;
  getMaxListeners(): number;
  setDefaultTimeout(timeout: number): void;
  setDefaultNavigationTimeout(timeout: number): void;
  newCDPSession(page: Page): Promise<CDPSession>;
  browser(): Browser | null;
  credentials: Credentials;
  clock: Clock;
  tracing: Tracing;
  // Context-bound API request client sharing this context's cookies in
  // both directions.
  request: APIRequestContext;
  routeFromHAR(har: string, options?: { notFound?: 'abort' | 'fallback'; url?: string | RegExp; update?: boolean; updateContent?: 'embed' | 'attach' }): Promise<void>;
  // ferridriver extension: arm video recording for pages opened after
  // this call (Playwright takes recordVideo as a context-creation
  // option only).
  setRecordVideo(options: { dir: string; size?: { width: number; height: number } }): Promise<void>;
}

export interface Tracing {
  /** Nests the actions up to `groupEnd()` under one entry in the trace viewer. */
  group(name: string, options?: { location?: { file: string; line?: number; column?: number } }): void;
  groupEnd(): void;
  start(options?: { title?: string; screenshots?: boolean; snapshots?: boolean; sources?: boolean }): Promise<void>;
  startChunk(options?: { title?: string }): Promise<void>;
  stopChunk(options?: { path?: string }): Promise<void>;
  stop(options?: { path?: string }): Promise<void>;
  // ferridriver extensions: standalone HAR recording without a full
  // trace.
  startHar(path: string): Promise<void>;
  stopHar(): Promise<void>;
}

export interface Video {
  path(): Promise<string>;
  saveAs(path: string): Promise<void>;
  delete(): Promise<void>;
}

/** Every knob `chromium().launch()` reads. */
export interface LaunchOptions {
  /** Keep Chromium's sandbox; it is turned off unless this is `true`. */
  chromiumSandbox?: boolean;
  firefoxUserPrefs?: { [key: string]: string | number | boolean };
  headless?: boolean;
  executablePath?: string;
  args?: string[];
  /** Chromium unpacked extension directories loaded at startup. */
  extensions?: string[];
  channel?: string;
  env?: { [key: string]: string | undefined };
  slowMo?: number;
  timeout?: number;
  downloadsPath?: string;
  tracesDir?: string;
  /**
   * `true` drops every bundled switch; a list drops the named ones.
   * Chromium-only: it is the only launch path with a switch list, and
   * the others reject the option rather than filter nothing.
   */
  ignoreDefaultArgs?: boolean | string[];
  proxy?: { server: string; bypass?: string; username?: string; password?: string };
}

export interface BrowserType {
  name(): string;
  executablePath(): string | null;
  launch(options?: LaunchOptions): Promise<Browser>;
  connect(wsEndpoint: string, options?: ConnectOptions): Promise<Browser>;
  connectOverCDP(
    endpointURL: string,
    options?: {
      headers?: Record<string, string>;
      slowMo?: number;
      timeout?: number;
      artifactsDir?: string;
      noDefaults?: boolean;
      isLocal?: boolean;
    }
  ): Promise<Browser>;
  launchPersistentContext(userDataDir: string, options?: BrowserContextOptions & LaunchOptions): Promise<BrowserContext>;
  /**
   * Launch the browser and serve its own protocol to other processes: the
   * DevTools Protocol for Chromium, WebDriver BiDi for Firefox, whose
   * clients share its one BiDi session. `token`, when set, must come with
   * every client as `Authorization: Bearer <token>` or a `token` query
   * parameter.
   */
  launchServer(options?: LaunchOptions & { host?: string; port?: number; wsPath?: string; token?: string }): Promise<BrowserServer>;
}

/** Playwright's `BrowserServer`: a launched browser other processes connect to. */
export interface BrowserServer {
  /** The WebSocket URL a client dials, token included when there is one. */
  wsEndpoint(): string;
  /** Stop serving and close the browser. */
  close(): Promise<void>;
}

/** Connection options, including W3C capabilities for WebDriver HTTP endpoints. */
export interface ConnectOptions {
  headers?: Record<string, string>;
  slowMo?: number;
  timeout?: number;
  exposeNetwork?: string;
  capabilities?: Record<string, unknown>;
}

/** Credentials for HTTP authentication, as Playwright's `httpCredentials`. */
export interface HttpCredentials {
  username: string;
  password: string;
  /** Restricts the credentials to one origin (`scheme://host:port`). */
  origin?: string;
  send?: 'always' | 'unauthorized';
}

/** The throttling presets Chrome DevTools offers, with its numbers. */
export type NetworkPreset = 'slow-3g' | 'slow-4g' | 'fast-4g';

export interface NetworkConditions {
  /** Added round-trip latency in milliseconds. */
  latency?: number;
  /** Bytes per second; omitted or -1 leaves the direction unthrottled. */
  downloadThroughput?: number;
  uploadThroughput?: number;
}

/** Per-origin client TLS certificate for mutual TLS (mTLS). */
export interface ClientCertificate {
  origin: string;
  cert?: Buffer | Uint8Array | string;
  certPath?: string;
  key?: Buffer | Uint8Array | string;
  keyPath?: string;
  pfx?: Buffer | Uint8Array | string;
  pfxPath?: string;
  passphrase?: string;
}

export interface BrowserContextOptions {
  viewport?: { width: number; height: number } | 'maximized' | null;
  userAgent?: string;
  locale?: string;
  timezoneId?: string;
  geolocation?: { latitude: number; longitude: number; accuracy?: number };
  permissions?: string[];
  extraHTTPHeaders?: Record<string, string>;
  httpCredentials?: HttpCredentials | HttpCredentials[];
  offline?: boolean;
  /** ferridriver extension, Chromium only. */
  networkConditions?: NetworkPreset | NetworkConditions;
  /** ferridriver extension, Chromium only: CPU slowdown factor. */
  cpuThrottling?: number;
  /** Defaults to `'light'`; `null` turns the emulation off, and the page follows the browser. */
  colorScheme?: 'light' | 'dark' | 'no-preference' | null;
  reducedMotion?: 'reduce' | 'no-preference' | null;
  forcedColors?: 'active' | 'none' | null;
  contrast?: 'more' | 'no-preference' | null;
  /** Record a video of every page into `dir`, scaled to `size` at `fps`. */
  recordVideo?: { dir: string; size?: { width: number; height: number }; fps?: number };
  isMobile?: boolean;
  hasTouch?: boolean;
  deviceScaleFactor?: number;
  javaScriptEnabled?: boolean;
  bypassCSP?: boolean;
  ignoreHTTPSErrors?: boolean;
  /** Custom root CA certificates (inline PEM strings or paths to PEM files). */
  caCerts?: string[];
  /** Per-origin client TLS certificates for mTLS authentication. */
  clientCertificates?: ClientCertificate[];
  acceptDownloads?: boolean;
  baseURL?: string;
  storageState?: string | StorageState;
  proxy?: { server: string; bypass?: string; username?: string; password?: string };
  serviceWorkers?: 'allow' | 'block';
  screen?: { width: number; height: number };
  /**
   * Make the selector-taking methods (`page.click(selector)`,
   * `page.textContent(selector)`, ...) throw when the selector matches
   * more than one element. Defaults to false. Locator APIs ignore this
   * and are always strict.
   */
  strictSelectors?: boolean;
  /** Locators find only visible elements, and `first()`, `last()` and `nth()` count only those. */
  locateOnlyVisible?: boolean;
  /**
   * Record a HAR archive of everything the context requests, written
   * when the context closes. A `.zip` path packs bodies as separate
   * entries; anything else writes JSON with bodies inlined.
   */
  recordHar?: {
    path: string;
    content?: 'omit' | 'embed' | 'attach';
    mode?: 'full' | 'minimal';
    /** @deprecated Use `content: 'omit'`. */
    omitContent?: boolean;
    urlFilter?: string | RegExp;
  };
}

export interface Browser {
  /**
   * Publishes this browser under `title` for other clients to attach to.
   * `token` (a ferridriver extension to Playwright's option bag) is what TCP
   * clients must present; a `host` beyond loopback gets a generated one when
   * unset. The returned endpoint carries it as `?token=`.
   */
  bind(title: string, options?: { workspaceDir?: string; metadata?: Record<string, unknown>; host?: string; port?: number; token?: string }): Promise<{ endpoint: string }>;
  unbind(): Promise<void>;
  newContext(options?: BrowserContextOptions): Promise<BrowserContext>;
  newPage(options?: BrowserContextOptions): Promise<Page>;
  contexts(): BrowserContext[];
  version(): string;
  /** The browser's own user agent, whatever its contexts override. */
  userAgent(): string;
  browserType(): BrowserType;
  isConnected(): boolean;
  close(): Promise<void>;
  newBrowserCDPSession(): Promise<CDPSession>;
  startTracing(page?: Page, options?: { path?: string; screenshots?: boolean; categories?: string[] }): Promise<void>;
  stopTracing(): Promise<Buffer>;
  waitForEvent(event: 'context' | 'disconnected', optionsOrPredicate?: number | ((event: unknown) => boolean | Promise<boolean>) | { predicate?: (event: unknown) => boolean | Promise<boolean>; timeout?: number; signal?: AbortSignal }): Promise<unknown>;
  on(event: 'context' | 'disconnected', handler: (arg: unknown) => void): this;
  addListener(event: 'context' | 'disconnected', handler: (arg: unknown) => void): this;
  once(event: 'context' | 'disconnected', handler: (arg: unknown) => void): this;
  prependListener(event: 'context' | 'disconnected', handler: (arg: unknown) => void): this;
  prependOnceListener(event: 'context' | 'disconnected', handler: (arg: unknown) => void): this;
  off(event: 'context' | 'disconnected', handler?: (arg: unknown) => void): this;
  removeListener(event: 'context' | 'disconnected', handler?: (arg: unknown) => void): this;
  removeAllListeners(event?: string): this;
  listeners(event: string): ((arg: unknown) => void)[];
  rawListeners(event: string): ((arg: unknown) => void)[];
  listenerCount(event: string): number;
  eventNames(): string[];
  setMaxListeners(max: number): this;
  getMaxListeners(): number;
}

export interface WebStorage {
  getItem(name: string): Promise<string | null>;
  setItem(name: string, value: string): Promise<void>;
  removeItem(name: string): Promise<void>;
  clear(): Promise<void>;
  items(): Promise<Array<{ name: string; value: string }>>;
}

export interface APIResponse {
  redirected(): boolean;
  unfollowedRedirect(): boolean;
  url(): string;
  status(): number;
  statusText(): string;
  ok(): boolean;
  headers(): Record<string, string>;
  headersArray(): Array<{ name: string; value: string }>;
  header(name: string): string | null;
  serverAddr(): Promise<{ ipAddress: string; port: number } | null>;
  // The server certificate, or null without TLS. The negotiated
  // protocol version is not reported.
  securityDetails(): Promise<{
    protocol?: string;
    subjectName?: string;
    issuer?: string;
    validFrom?: number;
    validTo?: number;
  } | null>;
  // Milliseconds from startTime; -1 for a phase that did not happen.
  // secureConnectionStart is always -1.
  timing(): {
    startTime: number;
    domainLookupStart: number;
    domainLookupEnd: number;
    connectStart: number;
    secureConnectionStart: number;
    connectEnd: number;
    requestStart: number;
    responseStart: number;
    responseEnd: number;
  };
  body(): Promise<Buffer>;
  text(): Promise<string>;
  json(): Promise<unknown>;
  dispose(): Promise<void>;
}

export interface APIRequestOptions {
  redirect?: 'follow' | 'manual' | 'error';
  headers?: Record<string, string>;
  data?: string | Uint8Array | Buffer | object;
  // ferridriver extension: explicit JSON body (Playwright routes
  // serializable bodies through `data`).
  json?: unknown;
  form?: Record<string, string | number | boolean>;
  multipart?: Record<
    string,
    string | number | boolean | { name: string; mimeType?: string; buffer: Uint8Array | Buffer | string }
  >;
  params?: Record<string, string | number | boolean> | URLSearchParams | string;
  timeout?: number;
  failOnStatusCode?: boolean;
  ignoreHTTPSErrors?: boolean;
  maxRedirects?: number;
  maxRetries?: number;
}

/** Playwright's `request.newContext(options?)` bag. */
export interface APIRequestNewContextOptions {
  baseURL?: string;
  extraHTTPHeaders?: Record<string, string>;
  httpCredentials?: HttpCredentials | HttpCredentials[];
  ignoreHTTPSErrors?: boolean;
  /** Custom root CA certificates (inline PEM strings or paths to PEM files). */
  caCerts?: string[];
  /** Per-origin client TLS certificates for mTLS authentication. */
  clientCertificates?: ClientCertificate[];
  timeout?: number;
  userAgent?: string;
  failOnStatusCode?: boolean;
  maxRedirects?: number;
  /** A file path or an object; its cookies seed the new context. */
  storageState?: string | StorageState;
  /**
   * An HTTP(S) or SOCKS proxy every request goes through. `socks5` resolves
   * names on the proxy; credentials are sent to HTTP and SOCKS5 proxies.
   */
  proxy?: { server: string; bypass?: string; username?: string; password?: string };
}

export interface APIRequestContext {
  readonly tracing: Tracing;
  /**
   * Playwright's `request.newContext(options?)`: a standalone context
   * with its own cookies, under the same network policy as this one.
   */
  newContext(options?: APIRequestNewContextOptions): Promise<APIRequestContext>;
  storageState(): Promise<StorageState>;
  get(url: string, options?: APIRequestOptions): Promise<APIResponse>;
  post(url: string, options?: APIRequestOptions): Promise<APIResponse>;
  put(url: string, options?: APIRequestOptions): Promise<APIResponse>;
  patch(url: string, options?: APIRequestOptions): Promise<APIResponse>;
  delete(url: string, options?: APIRequestOptions): Promise<APIResponse>;
  head(url: string, options?: APIRequestOptions): Promise<APIResponse>;
  fetch(urlOrRequest: string | Request, options?: APIRequestOptions & { method?: string }): Promise<APIResponse>;
  // The cookies of the browser context a `context.request` is bound to,
  // or of a standalone client's own jar.
  cookies(urls?: string | string[]): Promise<Cookie[]>;
  addCookies(cookies: Cookie[]): Promise<void>;
  clearCookies(options?: { name?: string | RegExp; domain?: string | RegExp; path?: string | RegExp }): Promise<void>;
  dispose(): Promise<void>;
}

// The QuickJS environment provides Node-parity `Buffer` and the
// web-platform text codecs (UTF-8 only) as globals.
// ── Reporters ────────────────────────────────────────────────────────
//
// `reporter = [{ name = "./reporters/my-reporter.ts" }]` in
// `ferridriver.toml` names a module whose DEFAULT EXPORT is a reporter
// class; it is constructed with `new` and handed the entry's options
// plus `configDir` and `outputDir`.
//
// There are two interfaces, and which one a class implements is decided
// by `version()`: a class whose `version()` returns `'v2'` is a
// `ReporterV2` and its `onBegin` takes the suite alone; anything else
// is a `Reporter` and its `onBegin` takes the config first. A `Reporter`
// never receives `onConfigure`.

export interface ReporterTestError {
  message?: string;
  stack?: string;
  location?: Location;
  snippet?: string;
}

export interface ReporterAttachment {
  name: string;
  contentType: string;
  path?: string;
  body?: Buffer;
}

export interface ReporterFullProject {
  id: string;
  name: string;
  testDir: string;
  testMatch: string[];
  testIgnore: string[];
  outputDir: string;
  timeout: number;
  retries: number;
  repeatEach: number;
  workers?: number;
  metadata: Record<string, unknown>;
}

export interface ReporterFullConfig {
  rootDir: string;
  version: string;
  workers: number;
  projects: ReporterFullProject[];
  /** The projects selected to run once `--project` has been applied. */
  filteredProjects: ReporterFullProject[];
  /** The runner process's command line. */
  argv: string[];
  failOnFlakyTests: boolean;
  forbidOnly: boolean;
  fullyParallel: boolean;
  globalSetup: string[];
  globalTeardown: string[];
  globalTimeout: number;
  grep: string | null;
  grepInvert: string | null;
  maxFailures: number;
  metadata: Record<string, unknown>;
  preserveOutput: string;
  quiet: boolean;
  reporter: [string, Record<string, unknown>][];
  shard: { current: number; total: number } | null;
  updateSnapshots: string;
}

export interface ReporterTestStep {
  title: string;
  category: string;
  duration: number;
  startTime: Date;
  error?: ReporterTestError;
  location?: Location;
  /// What complements the title: `test.step(…, { subtitle })`.
  subtitle?: string;
  /// The parameters the step was given: `test.step(…, { params })`.
  params?: { [key: string]: any };
  annotations: TestDetailsAnnotation[];
  attachments: ReporterAttachment[];
  steps: ReporterTestStep[];
  parent?: ReporterTestStep;
  titlePath(): string[];
}

export interface ReporterTestResult {
  retry: number;
  workerIndex: number;
  parallelIndex: number;
  duration: number;
  startTime: Date;
  status?: 'passed' | 'failed' | 'timedOut' | 'skipped' | 'flaky' | 'interrupted';
  error?: ReporterTestError;
  errors: ReporterTestError[];
  stdout: string[];
  stderr: string[];
  attachments: ReporterAttachment[];
  annotations: TestDetailsAnnotation[];
  steps: ReporterTestStep[];
}

export interface ReporterTestCase {
  id: string;
  title: string;
  type: 'test';
  location: Location;
  expectedStatus: 'passed' | 'failed';
  timeout: number;
  retries: number;
  repeatEachIndex: number;
  tags: string[];
  annotations: TestDetailsAnnotation[];
  results: ReporterTestResult[];
  parent: ReporterSuite;
  titlePath(): string[];
  outcome(): 'skipped' | 'expected' | 'unexpected' | 'flaky';
  ok(): boolean;
}

export interface ReporterSuite {
  title: string;
  type: 'root' | 'project' | 'file' | 'describe';
  location?: Location;
  suites: ReporterSuite[];
  tests: ReporterTestCase[];
  parent?: ReporterSuite;
  titlePath(): string[];
  entries(): (ReporterSuite | ReporterTestCase)[];
  allTests(): ReporterTestCase[];
  project(): ReporterFullProject | undefined;
}

export interface ReporterFullResult {
  status: 'passed' | 'failed' | 'timedout' | 'interrupted';
  startTime: Date;
  duration: number;
}

/// The handle `preprocess` may edit the corpus through. Every method
/// throws once `preprocess` has returned.
export interface ReporterTestRun {
  exclude(target: ReporterTestCase | ReporterSuite): void;
  skip(target: ReporterTestCase | ReporterSuite, reason?: string): void;
  fixme(target: ReporterTestCase | ReporterSuite, reason?: string): void;
  fail(target: ReporterTestCase | ReporterSuite, reason?: string): void;
  skipSharding(): void;
  mode(suite: ReporterSuite): 'default' | 'parallel' | 'serial';
}

export interface ReporterPreprocessParams {
  config: ReporterFullConfig;
  suite: ReporterSuite;
  testRun: ReporterTestRun;
}

/// The original reporter interface: `onBegin` takes the config, and
/// `onConfigure` is never called.
export interface Reporter {
  preprocess?(params: ReporterPreprocessParams): void | Promise<void>;
  onBegin?(config: ReporterFullConfig, suite: ReporterSuite): void;
  onTestBegin?(test: ReporterTestCase, result: ReporterTestResult): void;
  onStdOut?(chunk: string, test?: ReporterTestCase, result?: ReporterTestResult): void;
  onStdErr?(chunk: string, test?: ReporterTestCase, result?: ReporterTestResult): void;
  onTestEnd?(test: ReporterTestCase, result: ReporterTestResult): void;
  onStepBegin?(test: ReporterTestCase, result: ReporterTestResult, step: ReporterTestStep): void;
  onStepEnd?(test: ReporterTestCase, result: ReporterTestResult, step: ReporterTestStep): void;
  onError?(error: ReporterTestError, workerInfo?: WorkerInfo): void;
  onEnd?(result: ReporterFullResult): void | Promise<{ status?: ReporterFullResult['status'] } | undefined | void>;
  onExit?(): void | Promise<void>;
  printsToStdio?(): boolean;
}

/// The current reporter interface. A class implementing it MUST declare
/// `version(): 'v2'` — that is how the two are told apart.
export interface ReporterV2 {
  version(): 'v2';
  onConfigure?(config: ReporterFullConfig): void;
  preprocess?(params: ReporterPreprocessParams): void | Promise<void>;
  onBegin?(suite: ReporterSuite): void;
  onTestBegin?(test: ReporterTestCase, result: ReporterTestResult): void;
  onStdOut?(chunk: string, test?: ReporterTestCase, result?: ReporterTestResult): void;
  onStdErr?(chunk: string, test?: ReporterTestCase, result?: ReporterTestResult): void;
  onTestEnd?(test: ReporterTestCase, result: ReporterTestResult): void;
  onStepBegin?(test: ReporterTestCase, result: ReporterTestResult, step: ReporterTestStep): void;
  onStepEnd?(test: ReporterTestCase, result: ReporterTestResult, step: ReporterTestStep): void;
  onError?(error: ReporterTestError, workerInfo?: WorkerInfo): void;
  onEnd?(result: ReporterFullResult): void | Promise<{ status?: ReporterFullResult['status'] } | undefined | void>;
  onExit?(): void | Promise<void>;
  printsToStdio?(): boolean;
}

/**
 * Managed host-process controls. Use these for a local Appium/WebDriver
 * service or a simulator/emulator command; the session-owned process group is
 * stopped automatically when the script session ends.
 */
export interface Commands {
  exec(name: string, vars?: Record<string, unknown>): Promise<CommandOutput>;
  run(name: string, vars?: Record<string, unknown>): Promise<CommandOutput>;
  start(name: string, vars?: Record<string, unknown>): { name: string; pid: number };
  open(name: string, vars?: Record<string, unknown>): { name: string; pid: number };
  write(name: string, data?: string): Promise<void>;
  read(name: string, timeoutMs?: number): Promise<string>;
  waitForOutput(name: string, text: string, timeoutMs?: number): Promise<string>;
  wait(name: string, timeoutMs?: number): Promise<number>;
  status(name: string): Record<string, unknown>;
  stop(name: string): Promise<void>;
}

export interface CommandOutput {
  code?: number;
  stdout?: string;
  stderr?: string;
  [key: string]: unknown;
}

declare global {
  // Browser types, independent of the project's own backend. chromium()
  // accepts a transport override
  // (pipe is the default CDP transport).
  const chromium: CallableBrowserType<{ transport?: 'pipe' | 'ws' }>;
  const firefox: CallableBrowserType;
  const webkit: CallableBrowserType;
  const safari: CallableBrowserType;
  const ladybird: CallableBrowserType;
  const lightpanda: CallableBrowserType;
  function analyzeTrace(
    trace: string | Uint8Array | ArrayBuffer | Array<Record<string, unknown>> | { traceEvents: Array<Record<string, unknown>> },
    options?: AnalyzeTraceOptions,
  ): PerformanceReport;
  const HeapSnapshot: HeapSnapshotConstructor;
  const commands: Commands;

  // `require` serves the native specifiers; `require.resolve` answers a
  // path the way Node does, relative to the file that wrote the call.
  const require: {
    (specifier: string): unknown;
    resolve(specifier: string): string;
  };

  // Node's `fs`, as a global. The same object `import fs from "node:fs"`
  // answers with: sync entry points plus `fs.promises`. A relative path
  // resolves against the process working directory, as in Node.
  interface Stats {
    isFile(): boolean;
    isDirectory(): boolean;
    isSymbolicLink(): boolean;
    size: number;
    mtimeMs: number;
  }

  interface Dirent {
    name: string;
    isFile(): boolean;
    isDirectory(): boolean;
    isSymbolicLink(): boolean;
  }

  interface FsPromises {
    access(path: string, mode?: number): Promise<void>;
    readFile(path: string): Promise<Buffer>;
    readFile(path: string, options: string | { encoding: string }): Promise<string>;
    writeFile(path: string, data: string | Uint8Array, options?: string | { encoding?: string }): Promise<void>;
    rename(from: string, to: string): Promise<void>;
    readdir(path: string, options?: { recursive?: boolean }): Promise<string[]>;
    readdir(path: string, options: { withFileTypes: true; recursive?: boolean }): Promise<Dirent[]>;
    mkdir(path: string, options?: { recursive?: boolean; mode?: number }): Promise<string | undefined>;
    mkdtemp(prefix: string): Promise<string>;
    rm(path: string, options?: { recursive?: boolean; force?: boolean }): Promise<void>;
    rmdir(path: string, options?: { recursive?: boolean }): Promise<void>;
    stat(path: string): Promise<Stats>;
    lstat(path: string): Promise<Stats>;
    realpath(path: string): Promise<string>;
    chmod(path: string, mode: number | string): Promise<void>;
    symlink(target: string, path: string, type?: string): Promise<void>;
    constants: { F_OK: number; R_OK: number; W_OK: number; X_OK: number };
  }

  const fs: {
    promises: FsPromises;
    constants: { F_OK: number; R_OK: number; W_OK: number; X_OK: number };
    accessSync(path: string, mode?: number): void;
    existsSync(path: string): boolean;
    readFileSync(path: string): Buffer;
    readFileSync(path: string, options: string | { encoding: string }): string;
    writeFileSync(path: string, data: string | Uint8Array, options?: string | { encoding?: string }): void;
    readdirSync(path: string, options?: { recursive?: boolean }): string[];
    readdirSync(path: string, options: { withFileTypes: true; recursive?: boolean }): Dirent[];
    mkdirSync(path: string, options?: { recursive?: boolean; mode?: number }): string | undefined;
    mkdtempSync(prefix: string): string;
    rmSync(path: string, options?: { recursive?: boolean; force?: boolean }): void;
    rmdirSync(path: string, options?: { recursive?: boolean }): void;
    statSync(path: string): Stats;
    lstatSync(path: string): Stats;
    realpathSync(path: string): string;
    chmodSync(path: string, mode: number | string): void;
    renameSync(from: string, to: string): void;
    symlinkSync(target: string, path: string, type?: string): void;
  };

  class Buffer extends Uint8Array {
    static from(value: string | ArrayBuffer | Uint8Array | number[], encoding?: 'utf8' | 'utf-8' | 'base64' | 'hex'): Buffer;
    static isBuffer(value: unknown): value is Buffer;
    static concat(buffers: Buffer[]): Buffer;
    static alloc(size: number): Buffer;
    toString(encoding?: 'utf8' | 'utf-8' | 'base64' | 'hex'): string;
  }

  class TextEncoder {
    readonly encoding: 'utf-8';
    encode(input?: string): Uint8Array;
  }

  class TextDecoder {
    constructor(label?: string);
    readonly encoding: string;
    decode(input?: Uint8Array | ArrayBuffer | number[]): string;
  }
}
