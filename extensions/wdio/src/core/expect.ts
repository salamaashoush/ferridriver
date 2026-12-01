// expect-webdriverio 1's matchers, routed by what is being asserted on: a
// WebdriverIO element, an element array or `browser` gets them; any other
// value goes to the runtime's own `expect`, which is the Jest-shaped one
// expect-webdriverio extends. The base `expect` is left untouched, so
// Playwright-style assertions elsewhere in the run keep their meaning.

import { browser } from './browser';
import { WdioElement } from './element';
import { waitUntil } from './state';
import type { ElementArrayOrigin } from './types';

interface MatcherOptions {
  wait?: number;
  interval?: number;
  ignoreCase?: boolean;
  trim?: boolean;
  containing?: boolean;
  gte?: number;
  lte?: number;
  eq?: number;
}

export const expectOptions = { wait: 2000, interval: 100 };

export function setOptions(options: Partial<typeof expectOptions>): void {
  for (const [key, value] of Object.entries(options)) {
    if (key in expectOptions && typeof value === 'number') expectOptions[key as keyof typeof expectOptions] = value;
  }
}

/** expect-webdriverio's `waitUntil`: retry until the condition reaches the asserted polarity. */
async function settle(condition: () => Promise<boolean>, isNot: boolean, options: MatcherOptions): Promise<boolean> {
  const wait = options.wait ?? expectOptions.wait;
  const interval = options.interval ?? expectOptions.interval;
  if (wait === 0) return condition();
  try {
    await waitUntil(async () => isNot !== (await condition()), { timeout: wait, interval });
    return !isNot;
  } catch {
    return isNot;
  }
}

function compareText(
  actual: unknown,
  expected: string | RegExp,
  { ignoreCase = false, trim = false, containing = false }: MatcherOptions,
): boolean {
  if (typeof actual !== 'string') return false;
  let a = trim ? actual.trim() : actual;
  if (expected instanceof RegExp) return expected.test(a);
  let e = expected;
  if (ignoreCase) {
    a = a.toLowerCase();
    e = e.toLowerCase();
  }
  return containing ? a.includes(e) : a === e;
}

function compareNumbers(actual: number, { gte = 1, lte = 0, eq }: MatcherOptions): boolean {
  if (typeof eq === 'number') return actual === eq;
  if (lte > 0 && actual > lte) return false;
  return actual >= gte;
}

interface Outcome {
  pass: boolean;
  message: string;
}

type Matcher = (received: unknown, isNot: boolean, args: unknown[]) => Promise<Outcome>;

function subject(received: unknown): string {
  if (received instanceof WdioElement) return `$(\`${received.selector}\`)`;
  if (received === browser) return 'browser';
  return '$$(...)';
}

function describe(received: unknown, isNot: boolean, phrase: string, expected?: unknown, actual?: unknown): string {
  let message = `Expect ${subject(received)} ${isNot ? 'not ' : ''}to ${phrase}`;
  if (expected !== undefined || actual !== undefined) {
    message += `\n\nExpected: ${JSON.stringify(expected)}\nReceived: ${JSON.stringify(actual)}`;
  }
  return message;
}

function optionsAt(args: unknown[], i: number): MatcherOptions {
  const o = args[i];
  return o && typeof o === 'object' && !(o instanceof RegExp) ? (o as MatcherOptions) : {};
}

/** A predicate matcher: `toBeDisplayed`, `toBeEnabled`, ... */
function be(phrase: string, probe: (el: WdioElement) => Promise<boolean>): Matcher {
  return async (received, isNot, args) => {
    const el = received as WdioElement;
    const options = optionsAt(args, 0);
    const pass = await settle(
      async () => {
        try {
          return await probe(el);
        } catch {
          return false;
        }
      },
      isNot,
      options,
    );
    return { pass, message: describe(received, isNot, phrase) };
  };
}

/** A value matcher: read something off the element and compare it as text. */
function have(phrase: string, read: (el: WdioElement, args: unknown[]) => Promise<unknown>, expectedAt = 0): Matcher {
  return async (received, isNot, args) => {
    const el = received as WdioElement;
    const expected = args[expectedAt] as string | RegExp;
    const options = { ...optionsAt(args, expectedAt + 1) };
    if (phrase.endsWith('containing')) options.containing = true;
    let actual: unknown;
    const pass = await settle(
      async () => {
        actual = await read(el, args);
        return compareText(actual, expected, options);
      },
      isNot,
      options,
    );
    return { pass, message: describe(received, isNot, phrase, expected, actual) };
  };
}

function hasClass(containing: boolean): Matcher {
  return async (received, isNot, args) => {
    const el = received as WdioElement;
    const expected = String(args[0]);
    const options = optionsAt(args, 1);
    let actual: string | null = null;
    const pass = await settle(
      async () => {
        actual = await el.getAttribute('class');
        if (actual === null) return false;
        const classes = actual.split(' ');
        return containing ? classes.some((c) => c.includes(expected)) : classes.includes(expected);
      },
      isNot,
      options,
    );
    return { pass, message: describe(received, isNot, `have class ${expected}`, expected, actual) };
  };
}

const textOf = (el: WdioElement) => el.getText();
const valueOf = (el: WdioElement) => el.getValue();
const hrefOf = (el: WdioElement) => el.getAttribute('href');

const ELEMENT_MATCHERS: Record<string, Matcher> = {
  toBeDisplayed: be('be displayed', (el) => el.isDisplayed()),
  toBeVisible: be('be visible', (el) => el.isDisplayed()),
  toBeDisplayedInViewport: be('be displayed in viewport', (el) => el.isDisplayedInViewport()),
  toBeVisibleInViewport: be('be visible in viewport', (el) => el.isDisplayedInViewport()),
  toExist: be('exist', (el) => el.isExisting()),
  toBeExisting: be('be existing', (el) => el.isExisting()),
  toBePresent: be('be present', (el) => el.isExisting()),
  toBeClickable: be('be clickable', (el) => el.isClickable()),
  toBeEnabled: be('be enabled', (el) => el.isEnabled()),
  toBeDisabled: be('be disabled', async (el) => !(await el.isEnabled())),
  toBeFocused: be('be focused', (el) => el.isFocused()),
  toBeSelected: be('be selected', (el) => el.isSelected()),
  toBeChecked: be('be checked', (el) => el.isSelected()),
  toHaveText: have('have text', textOf),
  toHaveTextContaining: have('have text containing', textOf),
  toHaveValue: have('have value', valueOf),
  toHaveValueContaining: have('have value containing', valueOf),
  toHaveHref: have('have href', hrefOf),
  toHaveLink: have('have link', hrefOf),
  toHaveHrefContaining: have('have href containing', hrefOf),
  toHaveLinkContaining: have('have link containing', hrefOf),
  toHaveId: have('have id', (el) => el.getAttribute('id')),
  toHaveElementClass: hasClass(false),
  toHaveClass: hasClass(false),
  toHaveElementClassContaining: hasClass(true),
  toHaveClassContaining: hasClass(true),
  toHaveAttributeContaining: have('have attribute containing', (el, a) => el.getAttribute(String(a[0])), 1),
  toHaveAttrContaining: have('have attribute containing', (el, a) => el.getAttribute(String(a[0])), 1),
  toHaveAttribute: attributeMatcher,
  toHaveAttr: attributeMatcher,
  toHaveElementProperty: propertyMatcher,
  toHaveProperty: propertyMatcher,
  toHaveChildren: async (received, isNot, args) => {
    const el = received as WdioElement;
    const size = args[0];
    const options: MatcherOptions =
      typeof size === 'number' ? { eq: size } : { ...(size as MatcherOptions | undefined), ...optionsAt(args, 1) };
    let actual = 0;
    const pass = await settle(
      async () => {
        actual = (await el.$$('./*')).length;
        return compareNumbers(actual, options);
      },
      isNot,
      options,
    );
    return { pass, message: describe(received, isNot, 'have children', size, actual) };
  },
};

async function attributeMatcher(received: unknown, isNot: boolean, args: unknown[]): Promise<Outcome> {
  const el = received as WdioElement;
  const name = String(args[0]);
  const expected = args[1] as string | RegExp | undefined;
  const options = optionsAt(args, 2);
  let actual: string | null = null;
  const pass = await settle(
    async () => {
      actual = await el.getAttribute(name);
      if (actual === null) return false;
      return expected === undefined ? true : compareText(actual, expected, options);
    },
    isNot,
    options,
  );
  return { pass, message: describe(received, isNot, `have attribute ${name}`, expected, actual) };
}

async function propertyMatcher(received: unknown, isNot: boolean, args: unknown[]): Promise<Outcome> {
  const el = received as WdioElement;
  const name = String(args[0]);
  const expected = args[1];
  const options = optionsAt(args, 2);
  let actual: unknown;
  const pass = await settle(
    async () => {
      actual = await el.getProperty(name);
      if (actual === null || actual === undefined) return false;
      if (expected === undefined) return true;
      return typeof expected === 'string' || expected instanceof RegExp
        ? compareText(String(actual), expected, options)
        : actual === expected;
    },
    isNot,
    options,
  );
  return { pass, message: describe(received, isNot, `have property ${name}`, expected, actual) };
}

function browserText(phrase: string, read: () => Promise<string>): Matcher {
  return async (received, isNot, args) => {
    const expected = args[0] as string | RegExp;
    const options = { ...optionsAt(args, 1) };
    if (phrase.endsWith('containing')) options.containing = true;
    let actual = '';
    const pass = await settle(
      async () => {
        actual = await read();
        return compareText(actual, expected, options);
      },
      isNot,
      options,
    );
    return { pass, message: describe(received, isNot, phrase, expected, actual) };
  };
}

const BROWSER_MATCHERS: Record<string, Matcher> = {
  toHaveUrl: browserText('have url', () => browser.getUrl()),
  toHaveUrlContaining: browserText('have url containing', () => browser.getUrl()),
  toHaveTitle: browserText('have title', () => browser.getTitle()),
  toHaveTitleContaining: browserText('have title containing', () => browser.getTitle()),
};

const ARRAY_MATCHERS: Record<string, Matcher> = {
  toBeElementsArrayOfSize: async (received, isNot, args) => {
    const size = args[0];
    const options: MatcherOptions =
      typeof size === 'number' ? { eq: size } : { ...(size as MatcherOptions | undefined), ...optionsAt(args, 1) };
    let actual = 0;
    const first = (await received) as WdioElement[] & { selector?: string; parent?: WdioElement };
    const pass = await settle(
      async () => {
        const els = first.selector
          ? await (first.parent ? first.parent.$$(first.selector) : browser.$$(first.selector))
          : first;
        actual = els.length;
        return compareNumbers(actual, options);
      },
      isNot,
      options,
    );
    return { pass, message: describe(received, isNot, 'be elements array of size', size, actual) };
  },
};

/** What `$$` resolves to (tagged with its selector, so possibly empty), or a non-empty array of elements. */
function isElementArray(v: unknown): boolean {
  if (!Array.isArray(v)) return false;
  if (typeof (v as ElementArrayOrigin).selector === 'string') return true;
  return v.length > 0 && v.every((x) => x instanceof WdioElement);
}

function isThenable(v: unknown): v is PromiseLike<unknown> {
  return (typeof v === 'object' || typeof v === 'function') && v !== null && typeof (v as PromiseLike<unknown>).then === 'function';
}

function matchersFor(received: unknown): Record<string, Matcher> | undefined {
  if (received instanceof WdioElement) return ELEMENT_MATCHERS;
  if (received === browser) return BROWSER_MATCHERS;
  if (isElementArray(received)) return ARRAY_MATCHERS;
  return undefined;
}

type BaseExpect = ((actual: unknown, ...rest: unknown[]) => Record<string, unknown>) & Record<string, unknown>;

function assertion(base: BaseExpect, received: unknown, matchers: Record<string, Matcher>, isNot: boolean): unknown {
  return new Proxy(
    {},
    {
      get(_target, name) {
        if (name === 'not') return assertion(base, received, matchers, !isNot);
        if (typeof name === 'string' && matchers[name]) {
          const matcher = matchers[name];
          return async (...args: unknown[]) => {
            const outcome = await matcher(received, isNot, args);
            if (outcome.pass === isNot) throw new Error(outcome.message);
          };
        }
        const fallback = base(received) as Record<string | symbol, unknown>;
        const target = (isNot ? fallback.not : fallback) as Record<string | symbol, unknown>;
        const value = target[name];
        return typeof value === 'function' ? (value as (...a: unknown[]) => unknown).bind(target) : value;
      },
    },
  );
}

/**
 * A subject still being resolved (`$$(...)`, `findByRole$(...)`): as
 * expect-webdriverio does, await it, then assert on what it became.
 */
function deferredAssertion(base: BaseExpect, pending: PromiseLike<unknown>, isNot: boolean): unknown {
  return new Proxy(
    {},
    {
      get(_target, name) {
        if (name === 'not') return deferredAssertion(base, pending, !isNot);
        if (name === 'then') return undefined;
        // Jest's own promise assertions take the promise itself.
        if (name === 'resolves' || name === 'rejects') {
          const direct = base(pending) as Record<string, Record<string, unknown>>;
          return isNot ? direct.not![name] : direct[name];
        }
        return async (...args: unknown[]) => {
          const received = await pending;
          // A `queryBy*$` that found nothing resolves to null; to a WebdriverIO
          // matcher that is an element that does not exist.
          if ((received === null || received === undefined) && typeof name === 'string' && ELEMENT_MATCHERS[name]) {
            if (!isNot) throw new Error(`Expect element ${String(name).replace(/^to/, 'to ')}, but the query found none`);
            return undefined;
          }
          const matchers = matchersFor(received);
          const target = (matchers ? assertion(base, received, matchers, isNot) : isNot ? base(received).not : base(received)) as Record<
            string | symbol,
            (...a: unknown[]) => unknown
          >;
          const method = target[name];
          if (typeof method !== 'function') throw new TypeError(`expect(...).${String(name)} is not a function`);
          return method.apply(target, args);
        };
      },
    },
  );
}

/** The `expect` a WebdriverIO suite sees. */
export function createExpect(base: BaseExpect): BaseExpect {
  return new Proxy(base, {
    // `expect.objectContaining(...)`, `expect.extend(...)`: the runtime's
    // methods need the real `expect` as `this`, not this proxy.
    get(target, prop) {
      const value: unknown = Reflect.get(target, prop, target);
      return typeof value === 'function' ? (value as (...a: unknown[]) => unknown).bind(target) : value;
    },
    apply(target, thisArg, args: unknown[]) {
      const received = args[0];
      if (received instanceof Promise || (isThenable(received) && !(received instanceof WdioElement))) {
        return deferredAssertion(target, received, false);
      }
      const matchers = matchersFor(received);
      if (!matchers) return Reflect.apply(target, thisArg, args);
      return assertion(target, received, matchers, false);
    },
  });
}
