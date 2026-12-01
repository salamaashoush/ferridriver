// In-page predicates WebdriverIO 7 evaluates for isDisplayed, isClickable,
// isDisplayedInViewport and isFocused, adapted from webdriverio/build/scripts
// (MIT, Copyright (c) OpenJS Foundation and other contributors). Running the
// same scripts is what makes a shimmed suite reach the verdicts it did under
// WebdriverIO, since none of these are protocol commands there either.
//
// Each is passed to `evaluate` as a function, so it must be self-contained:
// helpers are declared inside it, never referenced from module scope.

import type { ClickVerdict } from './types';

export function isElementDisplayed(element: Element): boolean {
  function nodeIsElement(node: Node | null): boolean {
    if (!node) return false;
    switch (node.nodeType) {
      case Node.ELEMENT_NODE:
      case Node.DOCUMENT_NODE:
      case Node.DOCUMENT_FRAGMENT_NODE:
        return true;
      default:
        return false;
    }
  }
  function enclosingNodeOrSelfMatchingPredicate(targetNode: Node | null, predicate: (n: Node) => boolean): Node | null {
    for (let node = targetNode; node && node !== targetNode!.ownerDocument; node = node.parentNode) {
      if (predicate(node)) return node;
    }
    return null;
  }
  function parentElementForElement(el: Node | null): Node | null {
    if (!el) return null;
    return enclosingNodeOrSelfMatchingPredicate(el.parentNode, nodeIsElement);
  }
  function enclosingElementOrSelfMatchingPredicate(target: Node, predicate: (n: Node) => boolean): Node | null {
    for (let el: Node | null = target; el && el !== target.ownerDocument; el = parentElementForElement(el)) {
      if (predicate(el)) return el;
    }
    return null;
  }
  function cascadedStylePropertyForElement(el: Node | null, property: string): string | null {
    if (!el || !property) return null;
    if (el instanceof window.ShadowRoot) el = el.host;
    if (!(el instanceof Element)) return cascadedStylePropertyForElement(parentElementForElement(el), property);
    const value = window.getComputedStyle(el).getPropertyValue(property);
    if (value && value !== 'inherit') return value;
    return cascadedStylePropertyForElement(parentElementForElement(el), property);
  }
  function elementSubtreeHasNonZeroDimensions(el: Element): boolean {
    const box = el.getBoundingClientRect();
    if (box.width > 0 && box.height > 0) return true;
    if (el.tagName.toUpperCase() === 'PATH' && box.width + box.height > 0) {
      const strokeWidth = cascadedStylePropertyForElement(el, 'stroke-width');
      return !!strokeWidth && parseInt(strokeWidth, 10) > 0;
    }
    if (cascadedStylePropertyForElement(el, 'overflow') === 'hidden') return false;
    return Array.from(el.childNodes).some((child) => {
      if (child.nodeType === Node.TEXT_NODE) return true;
      if (nodeIsElement(child)) return elementSubtreeHasNonZeroDimensions(child as Element);
      return false;
    });
  }
  function isElementSubtreeHiddenByOverflow(el: Element | null): boolean {
    if (!el) return false;
    if (cascadedStylePropertyForElement(el, 'overflow') !== 'hidden') return false;
    if (!el.childNodes.length) return false;
    return Array.from(el.childNodes).every((child) => {
      if (child.nodeType === Node.TEXT_NODE) return false;
      if (!nodeIsElement(child)) return true;
      if (!elementSubtreeHasNonZeroDimensions(child as Element)) return true;
      return isElementSubtreeHiddenByOverflow(child as Element);
    });
  }
  function isElementInsideShadowRoot(el: Node | null): boolean {
    if (!el) return false;
    if (el.parentNode && (el.parentNode as ShadowRoot).host) return true;
    return isElementInsideShadowRoot(el.parentNode);
  }

  if (!isElementInsideShadowRoot(element) && !document.contains(element)) return false;
  switch (element.tagName.toUpperCase()) {
    case 'BODY':
      return true;
    case 'SCRIPT':
    case 'NOSCRIPT':
      return false;
    case 'OPTGROUP':
    case 'OPTION': {
      const select = enclosingNodeOrSelfMatchingPredicate(element, (e) => (e as Element).tagName?.toUpperCase() === 'SELECT');
      return select ? isElementDisplayed(select as Element) : false;
    }
    case 'INPUT':
      if ((element as HTMLInputElement).type === 'hidden') return false;
      break;
    default:
      break;
  }
  if (cascadedStylePropertyForElement(element, 'visibility') !== 'visible') return false;
  const zeroOpacity = !!enclosingElementOrSelfMatchingPredicate(
    element,
    (e) => Number(cascadedStylePropertyForElement(e, 'opacity')) === 0,
  );
  const displayNone = !!enclosingElementOrSelfMatchingPredicate(
    element,
    (e) => cascadedStylePropertyForElement(e, 'display') === 'none',
  );
  if (zeroOpacity || displayNone) return false;
  if (!elementSubtreeHasNonZeroDimensions(element)) return false;
  if (isElementSubtreeHiddenByOverflow(element)) return false;
  return true;
}

export function isElementInViewport(elem: Element): boolean {
  const rect = elem.getBoundingClientRect();
  const windowHeight = window.innerHeight || document.documentElement.clientHeight;
  const windowWidth = window.innerWidth || document.documentElement.clientWidth;
  const vertInView = rect.top <= windowHeight && rect.top + rect.height > 0;
  const horInView = rect.left <= windowWidth && rect.left + rect.width > 0;
  return vertInView && horInView;
}

export function isElementClickable(elem: Element): boolean {
  function overlapping(context: Document | ShadowRoot): (Element | null)[] {
    const box = elem.getBoundingClientRect();
    const out = [context.elementFromPoint(box.left + elem.clientWidth / 2, box.top + elem.clientHeight / 2)];
    const first = elem.getClientRects()[0];
    if (first) out.push(context.elementFromPoint(first.left + first.width / 2, first.top + first.height / 2));
    return out;
  }
  function matches(fromPoint: (Element | null)[]): boolean {
    if (fromPoint.some((e) => e === elem || (e !== null && elem.contains(e)))) return true;
    let shadowed: (Element | null)[] = [];
    for (const host of fromPoint) {
      if (host && host.shadowRoot) shadowed = shadowed.concat(overlapping(host.shadowRoot));
    }
    shadowed = shadowed.filter((e) => !fromPoint.includes(e));
    return shadowed.length > 0 && matches(shadowed);
  }
  function inViewport(): boolean {
    const rect = elem.getBoundingClientRect();
    const h = window.innerHeight || document.documentElement.clientHeight;
    const w = window.innerWidth || document.documentElement.clientWidth;
    return rect.top <= h && rect.top + rect.height > 0 && rect.left <= w && rect.left + rect.width > 0;
  }
  function clickable(): boolean {
    return inViewport() && (elem as HTMLButtonElement).disabled !== true && matches(overlapping(document));
  }
  if (!clickable()) {
    elem.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    if (!clickable()) {
      elem.scrollIntoView({ block: 'center', inline: 'center' });
      return clickable();
    }
  }
  return true;
}

export function isElementFocused(elem: Element): boolean {
  return elem === document.activeElement;
}

// WebDriver's Get Element Text is the rendered text, and empty for an
// element that is not displayed.
export function renderedText(elem: Element, displayed: boolean): string {
  if (!displayed) return '';
  const text = (elem as HTMLElement).innerText ?? elem.textContent ?? '';
  return text
    .split('\n')
    .map((line) => line.replace(/[ \t ]+$/g, '').replace(/^[ \t ]+/g, ''))
    .join('\n')
    .trim();
}

/**
 * WebDriver's Element Click checks, as chromedriver runs them: the element is
 * scrolled into view, then whatever is at the centre of its first box must be
 * the element or inside it. The answer is the click point in this frame's
 * viewport, or why the click cannot happen there.
 */
export function clickPoint(elem: Element): ClickVerdict {
  const html = elem as HTMLElement;
  if (html.offsetParent === null && getComputedStyle(elem).position !== 'fixed' && elem.tagName !== 'BODY') {
    const box = elem.getBoundingClientRect();
    if (box.width === 0 && box.height === 0) return { error: 'not interactable' };
  }
  const probe = (): ClickVerdict => {
    const rect = Array.from(elem.getClientRects()).find((r) => r.width > 0 && r.height > 0) ?? elem.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return { error: 'not interactable' };
    const x = rect.left + rect.width / 2;
    const y = rect.top + rect.height / 2;
    let hit = elem.ownerDocument.elementFromPoint(x, y);
    while (hit && hit.shadowRoot) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    if (hit && (hit === elem || elem.contains(hit))) return { x, y };
    // A label's click lands on its control, which may sit elsewhere.
    if (hit && elem instanceof HTMLLabelElement && elem.control && (hit === elem.control || elem.control.contains(hit))) {
      return { x, y };
    }
    const by = hit ? `<${hit.tagName.toLowerCase()}${hit.id ? ` id="${hit.id}"` : ''}${hit.className && typeof hit.className === 'string' ? ` class="${hit.className}"` : ''}>` : undefined;
    return { error: 'intercepted', by };
  };
  // Avoid scrolling when the element is already in view and unobstructed
  // (e.g. a hover menu that closes on scroll). Otherwise centre it as
  // chromedriver does, where `block: 'end'` parks it under a sticky footer.
  const first = probe();
  if ('x' in first) return first;
  elem.scrollIntoView({ block: 'center', inline: 'center' });
  return probe();
}
