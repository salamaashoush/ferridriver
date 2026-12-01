// WebdriverIO selector strategies, lowered to the Playwright selector that
// finds the same element, in the order webdriverio/build/utils/findStrategy.js
// tries them. Only strategies with a faithful lowering are accepted; the rest
// fail by name rather than matching something else.

export interface Lowered {
  selector: string;
  /** An XPath that starts at the document root, even when chained from an element. */
  absolute: boolean;
  /** What to use instead of `selector` when the lookup is chained from an element. */
  scoped?: string;
}

/**
 * WebDriver's Find Element From Element runs CSS as `querySelectorAll` on the
 * element: the selector matches against the whole document and only the
 * results must be descendants, so `.wrapper .target` from the `.wrapper`
 * itself finds its target. Playwright's CSS engine matches inside the scope
 * alone, which finds nothing there.
 */
export const QUERY_SELECTOR_ENGINE = 'wdio-css';

export function querySelectorEngine(): {
  query(root: ParentNode, selector: string): Element | null;
  queryAll(root: ParentNode, selector: string): Element[];
} {
  return {
    query: (root, selector) => root.querySelector(selector),
    queryAll: (root, selector) => Array.from(root.querySelectorAll(selector)),
  };
}

function xpathLiteral(text: string): string {
  if (!text.includes('"')) return `"${text}"`;
  if (!text.includes("'")) return `'${text}'`;
  return `concat(${text
    .split('"')
    .map((part) => `"${part}"`)
    .join(`, '"', `)})`;
}

// webdriverio's XPATH_SELECTOR_REGEXP: tag, then `.class` or `#id`, then
// `[attr]` or `[attr="value"]`, then `=text` or `*=text`.
const ELEMENT_WITH_TEXT = new RegExp(
  [
    /^([a-z0-9|-]*)/,
    /(?:(\.|#)(-?[_a-zA-Z]+[_a-zA-Z0-9-]*))?/,
    /(?:\[(-?[_a-zA-Z]+[_a-zA-Z0-9-]*)(?:=(?:"|')([a-zA-z0-9\-_. ]+)(?:"|'))?\])?/,
    /(\*)?=(.+)$/,
  ]
    .map((rx) => rx.source)
    .join(''),
);

const UNSUPPORTED = ['aria/', '-android', '-ios', 'android=', 'ios=', '~'];

export function lowerSelector(selector: string): Lowered {
  const s = selector.trim();

  if (/^\(*\.{0,2}\//.test(s) || s === '..' || s === '.') {
    return { selector: `xpath=${s}`, absolute: /^\(*\//.test(s) };
  }

  // WebDriver's link text strategies compare a link's rendered text, which
  // normalize-space approximates for the text nodes it is made of.
  if (s.startsWith('=') || s.startsWith('*=')) {
    const contains = s.startsWith('*=');
    const text = s.slice(contains ? 2 : 1);
    const predicate = contains
      ? `contains(normalize-space(.), ${xpathLiteral(text)})`
      : `normalize-space(.) = ${xpathLiteral(text)}`;
    return { selector: `xpath=.//a[${predicate}]`, absolute: false };
  }

  if (s.startsWith('id=')) {
    return { selector: `xpath=.//*[@id = ${xpathLiteral(s.slice(3))}]`, absolute: false };
  }

  for (const strategy of UNSUPPORTED) {
    if (s.startsWith(strategy)) {
      throw new Error(`selector strategy "${strategy}" is not supported by the ferridriver WebdriverIO shim: ${s}`);
    }
  }

  const tagName = /^<([0-9a-zA-Z-]+)(?: \/)*>$/.exec(s);
  if (tagName) {
    return { selector: `css=${tagName[1]}`, absolute: false };
  }

  const withText = ELEMENT_WITH_TEXT.exec(s);
  if (withText) {
    const [, tag, prefix, name, attrName, attrValue, partial, query] = withText;
    const conditions: string[] = [];
    if (prefix) conditions.push(`contains(@${prefix === '.' ? 'class' : 'id'}, ${xpathLiteral(name!)})`);
    if (attrName) conditions.push(attrValue ? `contains(@${attrName}, ${xpathLiteral(attrValue)})` : `@${attrName}`);
    conditions.push(partial ? `contains(., ${xpathLiteral(query!)})` : `normalize-space() = ${xpathLiteral(query!)}`);
    return { selector: `xpath=.//${tag || '*'}[${conditions.join(' and ')}]`, absolute: false };
  }

  // WebdriverIO's deep selector pierces shadow roots; Playwright's CSS engine
  // already does.
  if (s.includes('>>>')) return { selector: `css=${s.replace(/\s*>>>\s*/g, ' ')}`, absolute: false };
  return { selector: `css=${s}`, absolute: false, scoped: `${QUERY_SELECTOR_ENGINE}=${s}` };
}
