// @testing-library/webdriverio's queries. The real package injects
// dom-testing-library into the page; here role and label queries go through
// Playwright's own engines, which compute accessible names and roles to the
// same specification, and the attribute and text queries run in the page with
// dom-testing-library's matching rules (a node's OWN text, normalised, exact
// by default), which Playwright's `getByText` does not share.

import type { Locator } from '@ferridriver/test';

import { browser } from './browser';
import { chainable } from './chain';
import { WdioElement } from './element';
import { sleep } from './state';

export const tlConfig = { asyncUtilTimeout: 1000, testIdAttribute: 'data-testid' };

export function configure(config: Partial<typeof tlConfig>): void {
  Object.assign(tlConfig, config);
}

type Matcher = string | RegExp | number;

interface QueryOptions {
  exact?: boolean;
  name?: string | RegExp;
  description?: string | RegExp;
  hidden?: boolean;
  level?: number;
  selected?: boolean;
  checked?: boolean;
  pressed?: boolean;
  expanded?: boolean;
  selector?: string;
  ignore?: string | false;
  [key: string]: unknown;
}

interface WaitForOptions {
  timeout?: number;
  interval?: number;
}

const QUERY_TYPES = ['Role', 'Text', 'LabelText', 'PlaceholderText', 'TestId', 'AltText', 'Title', 'DisplayValue'] as const;
type QueryType = (typeof QUERY_TYPES)[number];

interface PageMatcher {
  kind: 'string' | 'regex';
  value: string;
  flags: string;
  exact: boolean;
}

/** What the in-page query is told to find. */
interface InPageQuery {
  type: string;
  matcher: PageMatcher;
  selector: string;
  ignore: string | false;
  testIdAttribute: string;
  tag: string;
}

function pageMatcher(matcher: Matcher, exact = true): PageMatcher {
  if (matcher instanceof RegExp) return { kind: 'regex', value: matcher.source, flags: matcher.flags, exact };
  return { kind: 'string', value: String(matcher), flags: '', exact };
}

const TAG_ATTRIBUTE = 'data-wdio-testing-lib-element-id';

// `tagMatches` runs in the page, where the wrapper `inPageQuery` builds
// declares this; nothing in this module defines it.
declare const TAG_ATTRIBUTE_NAME: string;

/** Find matches under `container` in the page, tag each, and return the tags. */
function tagMatches(
  container: Element,
  spec: InPageQuery,
): string[] {
  const normalize = (text: string) => text.trim().replace(/\s+/g, ' ');
  const test = (text: string | null | undefined): boolean => {
    if (text === null || text === undefined) return false;
    const m = spec.matcher;
    const normalized = normalize(text);
    if (m.kind === 'regex') return new RegExp(m.value, m.flags).test(normalized);
    return m.exact ? normalized === m.value : normalized.toLowerCase().includes(m.value.toLowerCase());
  };
  const all = (selector: string) => Array.from(container.querySelectorAll(selector));
  let found: Element[] = [];
  switch (spec.type) {
    case 'Text':
      found = all(spec.selector).filter((el) => {
        if (spec.ignore && el.matches(spec.ignore)) return false;
        const own = Array.from(el.childNodes)
          .filter((n) => n.nodeType === Node.TEXT_NODE)
          .map((n) => n.textContent ?? '')
          .join('');
        return test(own);
      });
      break;
    case 'TestId':
      found = all(`[${spec.testIdAttribute}]`).filter((el) => test(el.getAttribute(spec.testIdAttribute)));
      break;
    case 'PlaceholderText':
      found = all('[placeholder]').filter((el) => test(el.getAttribute('placeholder')));
      break;
    case 'AltText':
      found = all('img,input,area').filter((el) => test(el.getAttribute('alt')));
      break;
    case 'Title':
      found = all('[title], svg > title').filter((el) =>
        el.tagName.toLowerCase() === 'title' ? test(el.textContent) : test(el.getAttribute('title')),
      );
      break;
    case 'DisplayValue':
      found = all('input,select,textarea').filter((el) => {
        if (el instanceof HTMLSelectElement) {
          return Array.from(el.options).some((o) => o.selected && test(o.textContent));
        }
        return test((el as HTMLInputElement).value);
      });
      break;
    default:
      break;
  }
  return found.map((el, i) => {
    let id = el.getAttribute(TAG_ATTRIBUTE_NAME);
    if (!id) {
      id = `${spec.tag}-${i}`;
      el.setAttribute(TAG_ATTRIBUTE_NAME, id);
    }
    return id;
  });
}


function inPageQuery(): (container: Element, spec: InPageQuery) => string[] {
  return new Function(
    'container',
    'spec',
    `const TAG_ATTRIBUTE_NAME = ${JSON.stringify(TAG_ATTRIBUTE)};\nreturn (${tagMatches.toString()})(container, spec);`,
  ) as never;
}

let tagCounter = 0;

/** Every element the query matches, in document order. */
async function resolveAll(container: WdioElement, type: QueryType, matcher: Matcher, options: QueryOptions): Promise<WdioElement[]> {
  const describe = `${type}:${String(matcher)}`;
  if (type === 'Role' || type === 'LabelText') {
    const collection = playwrightQuery(container.locator, type, matcher, options);
    const n = await collection.count();
    const out: WdioElement[] = [];
    for (let i = 0; i < n; i += 1) {
      const el = new WdioElement(describe, container, container.root, collection, i);
      if (options.description !== undefined && !(await hasDescription(el, options.description))) continue;
      out.push(el);
    }
    return out;
  }
  const tag = `q${++tagCounter}`;
  const ids = await container.locator.evaluate(inPageQuery() as never, {
    type,
    matcher: pageMatcher(matcher, options.exact ?? true),
    selector: options.selector ?? '*',
    ignore: options.ignore ?? 'script, style',
    testIdAttribute: tlConfig.testIdAttribute,
    tag,
  });
  return (ids as string[]).map(
    (id) => new WdioElement(describe, container, container.root, container.root.locator(`[${TAG_ATTRIBUTE}="${id}"]`)),
  );
}

function playwrightQuery(scope: Locator, type: 'Role' | 'LabelText', matcher: Matcher, options: QueryOptions): Locator {
  if (type === 'LabelText') {
    return scope.getByLabel(matcher instanceof RegExp ? matcher : String(matcher), { exact: options.exact ?? true });
  }
  const roleOptions: Record<string, unknown> = { includeHidden: options.hidden === true };
  if (options.name !== undefined) {
    roleOptions.name = options.name;
    if (typeof options.name === 'string') roleOptions.exact = options.exact ?? true;
  }
  for (const key of ['level', 'selected', 'checked', 'pressed', 'expanded'] as const) {
    if (options[key] !== undefined) roleOptions[key] = options[key];
  }
  return scope.getByRole(String(matcher) as never, roleOptions);
}

async function hasDescription(el: WdioElement, expected: string | RegExp): Promise<boolean> {
  const description = await el.locator.evaluate((node) => {
    const ids = (node.getAttribute('aria-describedby') ?? '').split(/\s+/).filter(Boolean);
    const fromIds = ids.map((id) => document.getElementById(id)?.textContent ?? '').join(' ');
    return (fromIds || node.getAttribute('aria-description') || '').trim().replace(/\s+/g, ' ');
  });
  return expected instanceof RegExp ? expected.test(description) : description === expected;
}

function describeQuery(type: QueryType, matcher: Matcher, options: QueryOptions): string {
  if (type === 'Role') {
    return `the role "${String(matcher)}"${options.name !== undefined ? ` and name "${String(options.name)}"` : ''}`;
  }
  const what: Record<QueryType, string> = {
    Role: 'role',
    Text: 'text',
    LabelText: 'label',
    PlaceholderText: 'placeholder text',
    TestId: `${tlConfig.testIdAttribute}`,
    AltText: 'alt text',
    Title: 'title',
    DisplayValue: 'display value',
  };
  return `the ${what[type]}: ${String(matcher)}`;
}

async function getAll(container: WdioElement, type: QueryType, matcher: Matcher, options: QueryOptions): Promise<WdioElement[]> {
  const found = await resolveAll(container, type, matcher, options);
  if (found.length === 0) throw new Error(`Unable to find an element with ${describeQuery(type, matcher, options)}`);
  return found;
}

async function getOne(container: WdioElement, type: QueryType, matcher: Matcher, options: QueryOptions): Promise<WdioElement> {
  const found = await getAll(container, type, matcher, options);
  if (found.length > 1) {
    throw new Error(`Found multiple elements with ${describeQuery(type, matcher, options)}`);
  }
  return found[0]!;
}

/** dom-testing-library's `waitFor`: retry the callback until it stops throwing. */
async function waitFor<T>(callback: () => Promise<T>, options: WaitForOptions = {}): Promise<T> {
  const timeout = options.timeout ?? tlConfig.asyncUtilTimeout;
  const interval = options.interval ?? 50;
  const deadline = Date.now() + timeout;
  for (;;) {
    try {
      return await callback();
    } catch (e) {
      if (Date.now() >= deadline) throw e;
    }
    await sleep(interval);
  }
}

type Query = (this: unknown, matcher: Matcher, options?: QueryOptions, waitForOptions?: WaitForOptions) => Promise<unknown>;

function queriesFor(container: () => WdioElement): Record<string, Query> {
  const out: Record<string, Query> = {};
  for (const type of QUERY_TYPES) {
    out[`getBy${type}`] = (m, o = {}) => getOne(container(), type, m, o);
    out[`getAllBy${type}`] = (m, o = {}) => getAll(container(), type, m, o);
    out[`queryBy${type}`] = async (m, o = {}) => {
      const found = await resolveAll(container(), type, m, o);
      if (found.length > 1) throw new Error(`Found multiple elements with ${describeQuery(type, m, o)}`);
      return found[0] ?? null;
    };
    out[`queryAllBy${type}`] = (m, o = {}) => resolveAll(container(), type, m, o);
    out[`findBy${type}`] = (m, o = {}, w) => waitFor(() => getOne(container(), type, m, o), w);
    out[`findAllBy${type}`] = (m, o = {}, w) => waitFor(() => getAll(container(), type, m, o), w);
  }
  return out;
}

export function within(element: WdioElement): Record<string, Query> {
  return queriesFor(() => element);
}

export const getQueriesForElement = within;

/** @testing-library/webdriverio's `setupBrowser`: every query on `browser` and on elements, plain and `$`-chainable. */
export function setupBrowser(target: typeof browser = browser): Record<string, Query> {
  const body = () => target.$('body');
  const queries = queriesFor(body);
  for (const [name, query] of Object.entries(queries)) {
    target.addCommand(name, query as never);
    target.addCommand(`${name}$`, ((...args: Parameters<Query>) => chainable(query(...args))) as never);
    target.addCommand(
      name,
      function (this: WdioElement, ...args: Parameters<Query>) {
        return within(this)[name]!(...args);
      } as never,
      true,
    );
    target.addCommand(
      `${name}$`,
      function (this: WdioElement, ...args: Parameters<Query>) {
        return chainable(within(this)[name]!(...args));
      } as never,
      true,
    );
  }
  return queries;
}
