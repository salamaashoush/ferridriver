import hudCss from './annotateHud.css?inline';

export type HudMode = 'collect' | 'enable' | 'idle';
export type AnnotationKind = 'element' | 'region' | 'text_selection';
export type AnnotationIntent = 'fix' | 'layout' | 'copy' | 'bug' | 'question';

export interface AnnotateConfig {
  tagName: string;
  nonce: string;
  mode: HudMode;
  prompt?: string;
}

export interface ViewportRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface SetupStep {
  action: string;
  selector: string;
  label?: string;
}

export interface PinPayload {
  pinId: string;
  number: number;
  kind: AnnotationKind;
  intent: AnnotationIntent;
  note: string;
  clientX: number;
  clientY: number;
  rect: ViewportRect;
  tag: string;
  id?: string;
  testId?: string;
  classes: string[];
  innerText?: string;
  selectedText?: string;
  outerHTML?: string;
  isFixed: boolean;
  exactSelector?: string;
  regionChildren: string[];
  setupSteps: SetupStep[];
  isTopFrame: boolean;
  tampered: boolean;
  createdAtMs: number;
}

export type AgentLifecycleState =
  | 'idle'
  | 'sending'
  | 'sent'
  | 'working'
  | 'verified'
  | 'regressed'
  | 'error';

export type PinVerifyBadgeState = 'sent' | 'verified' | 'regressed' | 'removed' | 'ambiguous';

export interface AgentPinStatus {
  pinId: string;
  number?: number;
  intent?: AnnotationIntent;
  note?: string;
  label?: string;
  status: PinVerifyBadgeState;
  deltaSummary?: string;
  issues?: string[];
}

export interface AgentStatusPayload {
  state: AgentLifecycleState;
  batchId?: string;
  passed?: boolean;
  pinCount?: number;
  summary?: string;
  pins?: AgentPinStatus[];
}

export interface AnnotateControllerApi {
  reconfigure(config: Partial<AnnotateConfig>): void;
  setMode(mode: HudMode, prompt?: string): void;
  setCaptureHidden(hidden: boolean): void;
  showToast(message: string): void;
  setAgentStatus(status: AgentStatusPayload): void;
  takePinTarget(pinId: string): Element | null;
  updatePinPreview(pinId: string, label: string): void;
  getHostElement(): Element | null;
  destroy(): void;
}

declare global {
  // Isolated-world CDP binding injected via Runtime.addBinding.
  // Never exposed to Main World.
  var __fd_annotate_emit__: ((payload: string) => void) | undefined;
  var __fdAnnotateConfig: AnnotateConfig | undefined;
  var __fdAnnotateCtrl: AnnotateControllerApi | undefined;
}

type ToolMode = 'element' | 'region' | 'interact';
type ThemePref = 'auto' | 'dark' | 'light';
type DrawerTab = 'drafts' | 'sent';

interface WeakRefLike<T extends object> {
  deref(): T | undefined;
}

function makeWeakRef<T extends object>(value: T): WeakRefLike<T> {
  const Ctor = (globalThis as { WeakRef?: new <U extends object>(v: U) => WeakRefLike<U> }).WeakRef;
  if (typeof Ctor === 'function') {
    return new Ctor(value);
  }
  return { deref: () => value };
}

interface PinRecord {
  payload: PinPayload;
  elRef?: WeakRefLike<Element>;
  badgeEl: HTMLButtonElement;
  highlightEl: HTMLDivElement;
  previewLabel?: string;
  nudgeStack: Element[];
  offscreen: boolean;
}

interface SentPinRecord {
  payload: PinPayload;
  elRef?: WeakRefLike<Element>;
  badgeEl?: HTMLButtonElement;
  highlightEl?: HTMLDivElement;
  previewLabel?: string;
  verifyStatus: PinVerifyBadgeState;
  deltaSummary?: string;
  issues?: string[];
  offscreen: boolean;
}

interface SentBatchRecord {
  clientBatchId: string;
  batchId?: string;
  status: AgentLifecycleState;
  summary?: string;
  createdAtMs: number;
  pins: SentPinRecord[];
}

const INTENTS: readonly AnnotationIntent[] = ['fix', 'layout', 'copy', 'bug', 'question'];
const INTENT_LABELS: Record<AnnotationIntent, string> = {
  fix: 'Fix',
  layout: 'Layout',
  copy: 'Copy',
  bug: 'Bug',
  question: 'Question',
};

const MAX_PIN_TARGETS = 64;
const MAX_SETUP_STEPS = 3;
const MAX_TEXT_LEN = 300;
const MAX_OUTER_HTML_LEN = 800;
const MAX_SELECTED_TEXT_LEN = 500;
const MAX_REGION_CHILDREN = 12;
const MAX_SENT_BATCHES = 10;
const MAX_REPAIRS_PER_SEC = 5;

const IS_MAC = (() => {
  try {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
    const plat = nav.userAgentData?.platform || navigator.platform || navigator.userAgent || '';
    return /mac|iphone|ipad|ipod/i.test(plat);
  } catch {
    return false;
  }
})();

const SEND_SHORTCUT = IS_MAC ? '⌘↵' : 'Ctrl↵';

const HOST_STYLE_TEXT =
  [
    'position: fixed !important',
    'inset: 0 auto auto 0 !important',
    'width: 0 !important',
    'height: 0 !important',
    'overflow: visible !important',
    'padding: 0 !important',
    'border: 0 !important',
    'margin: 0 !important',
    'background: transparent !important',
    'pointer-events: none !important',
    'z-index: 2147483647 !important',
  ].join('; ') + ';';

// ---- Crisp inline Lucide SVGs (14x14 / 16x16, stroke-width 1.75, zero innerHTML) ----

const SVG_NS = 'http://www.w3.org/2000/svg';

type IconName =
  | 'grip'
  | 'crosshair'
  | 'region'
  | 'hand'
  | 'eye'
  | 'eyeOff'
  | 'snowflake'
  | 'ellipsis'
  | 'trash'
  | 'send'
  | 'check'
  | 'alert'
  | 'alertCircle'
  | 'chevronDown'
  | 'chevronUp'
  | 'chevronRight'
  | 'x'
  | 'copy'
  | 'theme'
  | 'quote';

type SvgNodeSpec = [tag: string, attrs: Record<string, string>];

const ICON_SPECS: Record<IconName, SvgNodeSpec[]> = {
  grip: [
    ['circle', { cx: '9', cy: '6', r: '1.2', fill: 'currentColor', stroke: 'none' }],
    ['circle', { cx: '15', cy: '6', r: '1.2', fill: 'currentColor', stroke: 'none' }],
    ['circle', { cx: '9', cy: '12', r: '1.2', fill: 'currentColor', stroke: 'none' }],
    ['circle', { cx: '15', cy: '12', r: '1.2', fill: 'currentColor', stroke: 'none' }],
    ['circle', { cx: '9', cy: '18', r: '1.2', fill: 'currentColor', stroke: 'none' }],
    ['circle', { cx: '15', cy: '18', r: '1.2', fill: 'currentColor', stroke: 'none' }],
  ],
  crosshair: [
    ['circle', { cx: '12', cy: '12', r: '7' }],
    ['line', { x1: '22', y1: '12', x2: '18', y2: '12' }],
    ['line', { x1: '6', y1: '12', x2: '2', y2: '12' }],
    ['line', { x1: '12', y1: '6', x2: '12', y2: '2' }],
    ['line', { x1: '12', y1: '22', x2: '12', y2: '18' }],
  ],
  region: [
    ['path', { d: 'M5 3a2 2 0 0 0-2 2' }],
    ['path', { d: 'M19 3a2 2 0 0 1 2 2' }],
    ['path', { d: 'M21 19a2 2 0 0 1-2 2' }],
    ['path', { d: 'M5 21a2 2 0 0 1-2-2' }],
    ['path', { d: 'M9 3h1' }],
    ['path', { d: 'M14 3h1' }],
    ['path', { d: 'M9 21h1' }],
    ['path', { d: 'M14 21h1' }],
    ['path', { d: 'M3 9v1' }],
    ['path', { d: 'M3 14v1' }],
    ['path', { d: 'M21 9v1' }],
    ['path', { d: 'M21 14v1' }],
  ],
  hand: [
    ['path', { d: 'M18 11V6a2 2 0 0 0-2-2 2 2 0 0 0-2 2' }],
    ['path', { d: 'M14 10V4a2 2 0 0 0-2-2 2 2 0 0 0-2 2v6' }],
    ['path', { d: 'M10 10.5V6a2 2 0 0 0-2-2 2 2 0 0 0-2 2v8' }],
    ['path', { d: 'M18 8a2 2 0 1 1 4 0v6a8 8 0 0 1-8 8h-2c-2.8 0-4.5-.9-5.9-2.5L3.3 16a2 2 0 0 1 3-2.6L8 15' }],
  ],
  eye: [
    ['path', { d: 'M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7Z' }],
    ['circle', { cx: '12', cy: '12', r: '3' }],
  ],
  eyeOff: [
    ['path', { d: 'M9.9 4.2A10.9 10.9 0 0 1 12 4c6.5 0 10 8 10 8a18.5 18.5 0 0 1-2.2 3.2' }],
    ['path', { d: 'M6.6 6.6A18.2 18.2 0 0 0 2 12s3.5 8 10 8a10.6 10.6 0 0 0 5.4-1.5' }],
    ['line', { x1: '2', y1: '2', x2: '22', y2: '22' }],
  ],
  snowflake: [
    ['line', { x1: '12', y1: '2', x2: '12', y2: '22' }],
    ['line', { x1: '2', y1: '12', x2: '22', y2: '12' }],
    ['path', { d: 'm20 16-4-4 4-4' }],
    ['path', { d: 'm4 8 4 4-4 4' }],
    ['path', { d: 'm16 4-4 4-4-4' }],
    ['path', { d: 'm8 20 4-4 4 4' }],
  ],
  ellipsis: [
    ['circle', { cx: '5', cy: '12', r: '1.3', fill: 'currentColor', stroke: 'none' }],
    ['circle', { cx: '12', cy: '12', r: '1.3', fill: 'currentColor', stroke: 'none' }],
    ['circle', { cx: '19', cy: '12', r: '1.3', fill: 'currentColor', stroke: 'none' }],
  ],
  trash: [
    ['path', { d: 'M3 6h18' }],
    ['path', { d: 'M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6' }],
    ['path', { d: 'M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2' }],
  ],
  send: [
    ['path', { d: 'm5 12 7-7 7 7' }],
    ['path', { d: 'M12 19V5' }],
  ],
  check: [['path', { d: 'M20 6 9 17l-5-5' }]],
  alert: [
    ['path', { d: 'm21.7 18-8-14a2 2 0 0 0-3.4 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.7-3Z' }],
    ['line', { x1: '12', y1: '9', x2: '12', y2: '13' }],
    ['circle', { cx: '12', cy: '17', r: '0.8', fill: 'currentColor', stroke: 'none' }],
  ],
  alertCircle: [
    ['circle', { cx: '12', cy: '12', r: '9' }],
    ['line', { x1: '12', y1: '8', x2: '12', y2: '12' }],
    ['circle', { cx: '12', cy: '16', r: '0.8', fill: 'currentColor', stroke: 'none' }],
  ],
  chevronDown: [['path', { d: 'm6 9 6 6 6-6' }]],
  chevronUp: [['path', { d: 'm18 15-6-6-6 6' }]],
  chevronRight: [['path', { d: 'm9 18 6-6-6-6' }]],
  x: [
    ['line', { x1: '18', y1: '6', x2: '6', y2: '18' }],
    ['line', { x1: '6', y1: '6', x2: '18', y2: '18' }],
  ],
  copy: [
    ['rect', { x: '9', y: '9', width: '13', height: '13', rx: '2' }],
    ['path', { d: 'M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1' }],
  ],
  theme: [
    ['circle', { cx: '12', cy: '12', r: '9' }],
    ['path', { d: 'M12 3v18' }],
    ['path', { d: 'M12 8a4 4 0 0 1 0 8', fill: 'currentColor', stroke: 'none' }],
  ],
  quote: [
    ['path', { d: 'M10 11H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v6a4 4 0 0 1-4 4' }],
    ['path', { d: 'M20 11h-4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v6a4 4 0 0 1-4 4' }],
  ],
};

function makeIcon(name: IconName, size = 14, extraClass?: string): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('width', String(size));
  svg.setAttribute('height', String(size));
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '1.75');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  svg.setAttribute('class', extraClass ? `fd-svg ${extraClass}` : 'fd-svg');
  for (const [tag, attrs] of ICON_SPECS[name]) {
    const child = document.createElementNS(SVG_NS, tag);
    for (const [k, v] of Object.entries(attrs)) {
      child.setAttribute(k, v);
    }
    svg.appendChild(child);
  }
  return svg;
}

// ---- DOM & Selector Helpers ----

function escapeCssIdent(value: string): string {
  if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
    return CSS.escape(value);
  }
  return value.replace(/([^\w-])/g, '\\$1');
}

function escapeCssAttr(value: string): string {
  return value.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
}

function truncateText(text: string | null | undefined, max: number): string | undefined {
  if (!text) return undefined;
  const cleaned = text.replace(/\s+/g, ' ').trim();
  if (!cleaned) return undefined;
  return cleaned.length > max ? cleaned.slice(0, max - 1) + '…' : cleaned;
}

function getTestId(el: Element): string | undefined {
  return (
    el.getAttribute('data-testid') ||
    el.getAttribute('data-test-id') ||
    el.getAttribute('data-cy') ||
    undefined
  );
}

function getClassList(el: Element): string[] {
  if (!el.classList || el.classList.length === 0) return [];
  const out: string[] = [];
  for (let i = 0; i < el.classList.length && out.length < 24; i++) {
    const cls = el.classList[i];
    if (cls) out.push(cls);
  }
  return out;
}

function isFixedOrSticky(el: Element): boolean {
  let cur: Element | null = el;
  let hops = 0;
  while (cur && hops < 32) {
    try {
      const pos = getComputedStyle(cur).position;
      if (pos === 'fixed' || pos === 'sticky') return true;
    } catch {
      break;
    }
    cur = cur.parentElement;
    hops++;
  }
  return false;
}

function queryCount(root: Document | ShadowRoot, selector: string): number {
  try {
    return root.querySelectorAll(selector).length;
  } catch {
    return 0;
  }
}

function exactSelectorInRoot(el: Element, root: Document | ShadowRoot): string {
  const id = el.getAttribute('id');
  if (id && id.length <= 128) {
    const sel = '#' + escapeCssIdent(id);
    if (queryCount(root, sel) === 1) return sel;
  }

  const testIdAttrs = ['data-testid', 'data-test-id', 'data-cy'];
  for (const attr of testIdAttrs) {
    const val = el.getAttribute(attr);
    if (val && val.length <= 128) {
      const sel = `[${attr}="${escapeCssAttr(val)}"]`;
      if (queryCount(root, sel) === 1) return sel;
    }
  }

  const segments: string[] = [];
  let cur: Element | null = el;
  let depth = 0;
  while (cur && depth < 14) {
    const tag = cur.tagName.toLowerCase();
    if (tag === 'html' || tag === 'body') {
      segments.unshift(tag);
      const joined = segments.join(' > ');
      if (queryCount(root, joined) === 1) return joined;
      break;
    }

    const curId = cur.getAttribute('id');
    if (curId && curId.length <= 128) {
      const idSeg = '#' + escapeCssIdent(curId);
      segments.unshift(idSeg);
      const joined = segments.join(' > ');
      if (queryCount(root, joined) === 1) return joined;
      segments.shift();
    }

    const curTestId = cur.getAttribute('data-testid');
    if (curTestId && curTestId.length <= 128) {
      const tidSeg = `[data-testid="${escapeCssAttr(curTestId)}"]`;
      segments.unshift(tidSeg);
      const joined = segments.join(' > ');
      if (queryCount(root, joined) === 1) return joined;
      segments.shift();
    }

    let seg = tag;
    const parent: Element | null = cur.parentElement;
    if (parent) {
      let sameTagCount = 0;
      let indexOfType = 0;
      for (let i = 0; i < parent.children.length; i++) {
        const sibling = parent.children[i];
        if (sibling.tagName === cur.tagName) {
          sameTagCount++;
          if (sibling === cur) indexOfType = sameTagCount;
        }
      }
      if (sameTagCount > 1 && indexOfType > 0) {
        seg = `${tag}:nth-of-type(${indexOfType})`;
      }
    }

    segments.unshift(seg);
    const candidate = segments.join(' > ');
    if (queryCount(root, candidate) === 1) return candidate;

    cur = parent;
    depth++;
  }

  return segments.join(' > ') || el.tagName.toLowerCase();
}

export function exactSelector(el: Element): string {
  const parts: string[] = [];
  let cur: Element | null = el;
  let hops = 0;
  while (cur && hops < 8) {
    const rootNode = cur.getRootNode();
    if (rootNode instanceof ShadowRoot) {
      parts.unshift(exactSelectorInRoot(cur, rootNode));
      cur = rootNode.host;
    } else {
      parts.unshift(exactSelectorInRoot(cur, document));
      break;
    }
    hops++;
  }
  return parts.join(' >> ');
}

function crumbLabel(el: Element): string {
  const tag = el.tagName.toLowerCase();
  const id = el.getAttribute('id');
  if (id && id.length <= 24) return `${tag}#${id}`;
  const firstClass = el.classList?.[0];
  if (firstClass && firstClass.length <= 22) return `${tag}.${firstClass}`;
  return tag;
}

function shortTagLabel(el: Element): string {
  const tag = el.tagName.toLowerCase();
  const id = el.getAttribute('id');
  if (id) return `<${tag}#${id}>`;
  const testId = getTestId(el);
  if (testId) return `<${tag} [data-testid=${testId}]>`;
  const firstClass = el.classList?.[0];
  if (firstClass && firstClass.length <= 28) return `<${tag}.${firstClass}>`;
  return `<${tag}>`;
}

function getDomBreadcrumbs(el: Element, host: Element | null, maxDepth = 4): Element[] {
  const chain: Element[] = [];
  let cur: Element | null = el;
  while (cur && chain.length < maxDepth) {
    if (cur === host || cur === document.documentElement) break;
    chain.unshift(cur);
    if (cur === document.body) break;
    cur = cur.parentElement;
  }
  return chain;
}

function formatCompactPadding(cs: CSSStyleDeclaration): string | null {
  const t = Math.round(parseFloat(cs.paddingTop) || 0);
  const r = Math.round(parseFloat(cs.paddingRight) || 0);
  const b = Math.round(parseFloat(cs.paddingBottom) || 0);
  const l = Math.round(parseFloat(cs.paddingLeft) || 0);
  if (t === 0 && r === 0 && b === 0 && l === 0) return null;
  if (t === r && r === b && b === l) return `pad ${t}`;
  if (t === b && r === l) return `pad ${t}/${r}`;
  return `pad ${t}/${r}/${b}/${l}`;
}

function isInteractiveTarget(el: Element, cs: CSSStyleDeclaration): boolean {
  const tag = el.tagName.toLowerCase();
  if (tag === 'button' || tag === 'a' || tag === 'input' || tag === 'select' || tag === 'textarea' || tag === 'summary') {
    return true;
  }
  const role = el.getAttribute('role');
  if (role && /^(button|link|tab|menuitem|checkbox|radio|switch|option)$/.test(role)) {
    return true;
  }
  if (el.hasAttribute('tabindex') && el.getAttribute('tabindex') !== '-1') return true;
  return cs.cursor === 'pointer';
}

function computeStylePeek(el: Element, rect: ViewportRect): { summary: string; smallTarget: boolean } | null {
  try {
    const cs = getComputedStyle(el);
    const parts: string[] = [];
    const disp = cs.display;
    if (disp) parts.push(disp);

    if (disp === 'flex' || disp === 'inline-flex' || disp === 'grid' || disp === 'inline-grid') {
      const gapVal = cs.gap;
      if (gapVal && gapVal !== 'normal' && gapVal !== '0px') {
        parts.push(`gap ${gapVal}`);
      }
    }

    const pad = formatCompactPadding(cs);
    if (pad) parts.push(pad);

    const fs = cs.fontSize ? `${Math.round(parseFloat(cs.fontSize))}px` : '';
    const fw = cs.fontWeight || '';
    if (fs) parts.push(fw ? `${fs}/${fw}` : fs);

    const interactive = isInteractiveTarget(el, cs);
    const smallTarget =
      interactive && rect.width > 0 && rect.height > 0 && (rect.width < 44 || rect.height < 44);

    if (parts.length === 0 && !smallTarget) return null;
    return { summary: parts.join(' · '), smallTarget };
  } catch {
    return null;
  }
}

function rectFromDom(r: DOMRect | DOMRectReadOnly): ViewportRect {
  return {
    x: Math.round(r.left * 100) / 100,
    y: Math.round(r.top * 100) / 100,
    width: Math.round(r.width * 100) / 100,
    height: Math.round(r.height * 100) / 100,
  };
}

function rectsIntersect(a: ViewportRect, b: ViewportRect): boolean {
  return a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y;
}

function overlapArea(a: ViewportRect, b: ViewportRect): number {
  const x1 = Math.max(a.x, b.x);
  const y1 = Math.max(a.y, b.y);
  const x2 = Math.min(a.x + a.width, b.x + b.width);
  const y2 = Math.min(a.y + a.height, b.y + b.height);
  if (x2 <= x1 || y2 <= y1) return 0;
  return (x2 - x1) * (y2 - y1);
}

function intersectRect(a: ViewportRect, b: ViewportRect): ViewportRect | null {
  const x1 = Math.max(a.x, b.x);
  const y1 = Math.max(a.y, b.y);
  const x2 = Math.min(a.x + a.width, b.x + b.width);
  const y2 = Math.min(a.y + a.height, b.y + b.height);
  if (x2 <= x1 || y2 <= y1) return null;
  return { x: x1, y: y1, width: x2 - x1, height: y2 - y1 };
}

function isCompletelyOffscreen(rect: ViewportRect): boolean {
  if (rect.width <= 0 && rect.height <= 0) return true;
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  return rect.x + rect.width < -2 || rect.x > vw + 2 || rect.y + rect.height < -2 || rect.y > vh + 2;
}

function isClippedByScrollAncestor(el: Element, elRect: ViewportRect): boolean {
  let cur: Element | null = el.parentElement;
  let hops = 0;
  let visible: ViewportRect | null = {
    x: 0,
    y: 0,
    width: window.innerWidth,
    height: window.innerHeight,
  };
  while (cur && cur !== document.documentElement && hops < 24) {
    try {
      const style = getComputedStyle(cur);
      const ox = style.overflowX;
      const oy = style.overflowY;
      if (
        ox === 'auto' ||
        ox === 'scroll' ||
        ox === 'hidden' ||
        ox === 'clip' ||
        oy === 'auto' ||
        oy === 'scroll' ||
        oy === 'hidden' ||
        oy === 'clip'
      ) {
        visible = visible ? intersectRect(visible, rectFromDom(cur.getBoundingClientRect())) : null;
        if (!visible) return true;
      }
    } catch {
      break;
    }
    cur = cur.parentElement;
    hops++;
  }
  if (!visible) return true;
  return !rectsIntersect(elRect, visible);
}

function collectRegionChildren(region: ViewportRect, host: Element): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  const all = document.querySelectorAll(
    'button,a,input,select,textarea,h1,h2,h3,h4,h5,h6,img,svg,label,p,li,td,th,[role],[data-testid]',
  );
  for (let i = 0; i < all.length && out.length < MAX_REGION_CHILDREN; i++) {
    const el = all[i];
    if (el === host || host.contains(el)) continue;
    const r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) continue;
    if (!rectsIntersect(region, rectFromDom(r))) continue;
    const tag = el.tagName.toLowerCase();
    const text = truncateText(el.textContent, 48);
    const id = el.getAttribute('id');
    const summary = id ? `<${tag}#${id}>${text ? ` "${text}"` : ''}` : `<${tag}>${text ? ` "${text}"` : ''}`;
    if (!seen.has(summary)) {
      seen.add(summary);
      out.push(summary);
    }
  }
  return out;
}

function formatMarkdown(pins: PinPayload[]): string {
  const lines: string[] = [`## UI Annotations (${location.href})`, ''];
  for (const p of pins) {
    const target = p.exactSelector || `<${p.tag}>`;
    const dims = `${Math.round(p.rect.width)}×${Math.round(p.rect.height)}`;
    const note = p.note.trim() || '(no note)';
    lines.push(`### #${p.number} [${p.intent}] \`${target}\` (${dims})`);
    if (p.selectedText) {
      lines.push(`> "${p.selectedText}"`);
    }
    lines.push(note);
    lines.push('');
  }
  return lines.join('\n').trim();
}

function pinTargetSummary(payload: PinPayload, previewLabel?: string): string {
  if (previewLabel) return previewLabel;
  if (payload.kind === 'region') {
    return `region ${Math.round(payload.rect.width)}×${Math.round(payload.rect.height)}`;
  }
  if (payload.exactSelector && payload.exactSelector.length <= 44) return payload.exactSelector;
  if (payload.id) return `<${payload.tag}#${payload.id}>`;
  if (payload.testId) return `[data-testid="${payload.testId}"]`;
  return `<${payload.tag}>`;
}

function pinDimsText(payload: PinPayload): string {
  const w = Math.round(payload.rect.width);
  const h = Math.round(payload.rect.height);
  if (payload.kind === 'region') return `region · ${w}×${h}`;
  if (payload.kind === 'text_selection') return `text · ${w}×${h}`;
  return `<${payload.tag}> · ${w}×${h}`;
}

export function installAnnotateHud(initialConfig: AnnotateConfig): AnnotateControllerApi {
  let config: AnnotateConfig = { ...initialConfig };
  const isTopFrame = (() => {
    try {
      return window === window.top;
    } catch {
      return false;
    }
  })();

  let mode: HudMode = config.mode;
  let tool: ToolMode = 'element';
  let themePref: ThemePref = 'auto';
  let altHeld = false;
  let animationsFrozen = false;
  let pinsVisible = true;
  let showSentPins = true;
  let captureHidden = false;
  let tampered = false;
  let destroyed = false;
  let internalMutating = false;
  let nextPinSeq = 1;
  let nextClientBatchSeq = 1;

  let drawerOpen = false;
  let drawerTab: DrawerTab = 'drafts';
  let menuOpen = false;
  let agentStatus: AgentStatusPayload = { state: 'idle' };

  // Composer tracking for smart Escape & ghost-pin prevention
  let activePinId: string | null = null;
  let activePinIsNew = false;
  let activePinTouched = false;

  // DOM references
  let host: HTMLElement | null = null;
  let shadow: ShadowRoot | null = null;
  let root: HTMLDivElement | null = null;
  let hoverBox: HTMLDivElement | null = null;
  let haloBox: HTMLDivElement | null = null;
  let hoverTip: HTMLDivElement | null = null;
  let pinTooltip: HTMLDivElement | null = null;
  let regionBox: HTMLDivElement | null = null;
  let regionDims: HTMLDivElement | null = null;
  let selectionChip: HTMLButtonElement | null = null;

  // Dock references
  let pillWrap: HTMLDivElement | null = null;
  let promptBanner: HTMLDivElement | null = null;
  let statusBtn: HTMLButtonElement | null = null;
  let statusDotEl: HTMLSpanElement | null = null;
  let statusTextEl: HTMLSpanElement | null = null;
  let statusChevEl: SVGSVGElement | null = null;
  let btnElem: HTMLButtonElement | null = null;
  let btnRegion: HTMLButtonElement | null = null;
  let btnInteract: HTMLButtonElement | null = null;
  let btnEye: HTMLButtonElement | null = null;
  let btnFreeze: HTMLButtonElement | null = null;
  let btnMenu: HTMLButtonElement | null = null;
  let btnSubmit: HTMLButtonElement | null = null;

  // Overflow menu references
  let menuEl: HTMLDivElement | null = null;
  let menuCopyBtn: HTMLButtonElement | null = null;
  let menuClearBtn: HTMLButtonElement | null = null;
  let menuSentBtn: HTMLButtonElement | null = null;
  let menuSentMeta: HTMLSpanElement | null = null;
  let menuThemeBtn: HTMLButtonElement | null = null;
  let menuThemeMeta: HTMLSpanElement | null = null;
  let menuCloseBtn: HTMLButtonElement | null = null;
  let menuCloseLabel: HTMLSpanElement | null = null;

  // Drawer references
  let drawerEl: HTMLDivElement | null = null;
  let tabDraftsBtn: HTMLButtonElement | null = null;
  let tabSentBtn: HTMLButtonElement | null = null;
  let offscreenPillEl: HTMLSpanElement | null = null;
  let drawerBodyEl: HTMLDivElement | null = null;
  let drawerFootEl: HTMLDivElement | null = null;
  let drawerClearBtn: HTMLButtonElement | null = null;
  let drawerCopyBtn: HTMLButtonElement | null = null;
  let drawerSendBtn: HTMLButtonElement | null = null;

  // Popover composer references
  let popoverEl: HTMLDivElement | null = null;
  let popNumEl: HTMLSpanElement | null = null;
  let popBreadcrumbsEl: HTMLDivElement | null = null;
  let popDimsEl: HTMLSpanElement | null = null;
  let popProvEl: HTMLSpanElement | null = null;
  let popStylePeekEl: HTMLDivElement | null = null;
  let popTextarea: HTMLTextAreaElement | null = null;
  let popIntentBtns: HTMLButtonElement[] = [];
  let btnPopSave: HTMLButtonElement | null = null;
  let btnPopSendNow: HTMLButtonElement | null = null;

  let toastEl: HTMLDivElement | null = null;
  let toastTimer: ReturnType<typeof setTimeout> | null = null;

  let hoveredEl: Element | null = null;
  let hoverNudgeStack: Element[] = [];

  let draggingRegion = false;
  let dragStartX = 0;
  let dragStartY = 0;
  let dragCurX = 0;
  let dragCurY = 0;

  let draggingPill = false;
  let pillDragOffsetX = 0;
  let pillDragOffsetY = 0;
  let pillPos: { left: number; top: number } | null = null;

  let freezeStyleEl: HTMLStyleElement | null = null;
  const pausedAnimations = new Set<Animation>();

  const pins = new Map<string, PinRecord>();
  const pinOrder: string[] = [];
  const sentBatches: SentBatchRecord[] = [];
  // Bounded FIFO map (max 64 entries) for Rust fallback DOM resolution.
  const pinTargets = new Map<string, Element>();
  const pendingSetupSteps: SetupStep[] = [];

  let docObserver: MutationObserver | null = null;
  let hostObserver: MutationObserver | null = null;
  let resizeObserver: ResizeObserver | null = null;
  let mountWaitObserver: MutationObserver | null = null;
  let rafId: number | null = null;
  let lastTamperEmitAt = 0;
  const repairTimestamps: number[] = [];

  function emit(type: string, data: Record<string, unknown> = {}): void {
    const fn = globalThis.__fd_annotate_emit__;
    if (typeof fn !== 'function') return;
    try {
      fn(
        JSON.stringify({
          nonce: config.nonce,
          type,
          tampered,
          ...data,
        }),
      );
    } catch {
      // Binding channel unavailable during teardown/navigation.
    }
  }

  function withInternalMutation(fn: () => void): void {
    internalMutating = true;
    try {
      fn();
    } finally {
      // Drain MutationRecords synchronously BEFORE returning so our own DOM/style
      // updates never schedule an asynchronous tamper callback microtask.
      docObserver?.takeRecords();
      hostObserver?.takeRecords();
      internalMutating = false;
    }
  }

  function canAttemptRepair(): boolean {
    const now = Date.now();
    while (repairTimestamps.length > 0 && now - repairTimestamps[0] >= 1000) {
      repairTimestamps.shift();
    }
    if (repairTimestamps.length >= MAX_REPAIRS_PER_SEC) {
      return false;
    }
    repairTimestamps.push(now);
    return true;
  }

  function shadowHasActiveElement(): boolean {
    if (!shadow) return false;
    return shadow.activeElement !== null;
  }

  function isOwnEvent(e: Event): boolean {
    if (!host) return false;
    if (e.target === host) return true;
    const rel = (e as FocusEvent | MouseEvent).relatedTarget;
    if (rel === host) return true;
    if (typeof e.composedPath === 'function') {
      const path = e.composedPath();
      if (path.includes(host)) return true;
    }
    return false;
  }

  function isEffectiveInteract(): boolean {
    return tool === 'interact' || altHeld;
  }

  function isHudActive(): boolean {
    return mode === 'collect' || mode === 'enable';
  }

  function applyTheme(): void {
    if (!root) return;
    if (themePref === 'auto') {
      root.removeAttribute('data-fd-theme');
    } else {
      root.setAttribute('data-fd-theme', themePref);
    }
  }

  function applyHostStyles(el: HTMLElement): void {
    withInternalMutation(() => {
      el.setAttribute('popover', 'manual');
      el.setAttribute('aria-hidden', 'true');
      el.setAttribute('data-fd-internal', '1');
      el.style.cssText = HOST_STYLE_TEXT;
      if (captureHidden || !isHudActive()) {
        el.style.setProperty('display', 'none', 'important');
        el.style.setProperty('visibility', 'hidden', 'important');
      }
    });
  }

  function promotePopover(): void {
    if (!host || !host.isConnected || captureHidden || !isHudActive()) return;
    withInternalMutation(() => {
      try {
        if (typeof host!.showPopover === 'function') {
          host!.showPopover();
        }
      } catch {
        // Ignore if popover already open or unsupported.
      }
    });
  }

  function showToast(message: string): void {
    if (!toastEl || !isTopFrame) return;
    toastEl.textContent = message;
    toastEl.classList.add('fd-toast-show');
    if (toastTimer !== null) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      toastEl?.classList.remove('fd-toast-show');
      toastTimer = null;
    }, 2400);
  }

  function storePinTarget(pinId: string, el: Element | null): void {
    if (!el) return;
    if (pinTargets.has(pinId)) {
      pinTargets.delete(pinId);
    } else if (pinTargets.size >= MAX_PIN_TARGETS) {
      const oldest = pinTargets.keys().next().value;
      if (oldest !== undefined) pinTargets.delete(oldest);
    }
    pinTargets.set(pinId, el);
  }

  function showHalo(el: Element | null): void {
    if (!haloBox) return;
    if (!el || !el.isConnected) {
      haloBox.classList.add('fd-hidden');
      return;
    }
    const r = el.getBoundingClientRect();
    if (r.width <= 0 && r.height <= 0) {
      haloBox.classList.add('fd-hidden');
      return;
    }
    haloBox.style.left = `${r.left}px`;
    haloBox.style.top = `${r.top}px`;
    haloBox.style.width = `${r.width}px`;
    haloBox.style.height = `${r.height}px`;
    haloBox.classList.remove('fd-hidden');
  }

  function hideHalo(): void {
    haloBox?.classList.add('fd-hidden');
  }

  function hidePinTooltip(): void {
    pinTooltip?.classList.add('fd-hidden');
  }

  function showPinTooltip(
    badgeEl: HTMLElement,
    payload: PinPayload,
    previewLabel?: string,
    verifyStatus?: PinVerifyBadgeState,
    deltaSummary?: string,
  ): void {
    if (!pinTooltip || activePinId === payload.pinId) return;
    pinTooltip.textContent = '';
    pinTooltip.dataset.intent = payload.intent;

    const head = document.createElement('div');
    head.className = 'fd-pin-tip-head';

    const intentChip = document.createElement('span');
    intentChip.className = 'fd-pin-tip-intent';
    intentChip.dataset.intent = payload.intent;
    intentChip.textContent = `#${payload.number} ${INTENT_LABELS[payload.intent]}`;

    const labelSpan = document.createElement('span');
    labelSpan.className = 'fd-pin-tip-label';
    labelSpan.textContent = pinTargetSummary(payload, previewLabel);

    head.append(intentChip, labelSpan);
    pinTooltip.appendChild(head);

    const noteLine = document.createElement('div');
    noteLine.className = 'fd-pin-tip-note';
    const trimmed = payload.note.trim();
    if (trimmed) {
      noteLine.textContent = trimmed;
    } else {
      noteLine.classList.add('fd-muted-italic');
      noteLine.textContent = 'No note added';
    }
    pinTooltip.appendChild(noteLine);

    if (verifyStatus && verifyStatus !== 'sent') {
      const statusLine = document.createElement('div');
      statusLine.className = verifyStatus === 'regressed' ? 'fd-drawer-delta fd-delta-err' : 'fd-drawer-delta';
      statusLine.textContent = deltaSummary
        ? `${verifyStatus.toUpperCase()} · ${deltaSummary}`
        : verifyStatus.toUpperCase();
      pinTooltip.appendChild(statusLine);
    }

    pinTooltip.classList.remove('fd-hidden');
    const br = badgeEl.getBoundingClientRect();
    const tr = pinTooltip.getBoundingClientRect();
    const left = Math.min(Math.max(8, br.left + br.width / 2 - tr.width / 2), Math.max(8, window.innerWidth - tr.width - 8));
    let top = br.top - tr.height - 8;
    if (top < 8) top = Math.min(window.innerHeight - tr.height - 8, br.bottom + 8);
    pinTooltip.style.left = `${left}px`;
    pinTooltip.style.top = `${Math.max(8, top)}px`;
  }

  function closeMenu(): void {
    menuOpen = false;
    menuEl?.classList.add('fd-hidden');
  }

  function positionMenu(): void {
    if (!menuEl || !btnMenu || !menuOpen) return;
    const br = btnMenu.getBoundingClientRect();
    const mr = menuEl.getBoundingClientRect();
    const left = Math.min(Math.max(8, br.right - mr.width), Math.max(8, window.innerWidth - mr.width - 8));
    let top = br.top - mr.height - 8;
    if (top < 8) top = Math.min(window.innerHeight - mr.height - 8, br.bottom + 8);
    menuEl.style.left = `${left}px`;
    menuEl.style.top = `${Math.max(8, top)}px`;
  }

  function updateMenuUi(): void {
    if (!menuEl) return;
    if (menuCopyBtn) menuCopyBtn.disabled = pinOrder.length === 0;
    if (menuClearBtn) menuClearBtn.disabled = pinOrder.length === 0;
    if (menuSentMeta) menuSentMeta.textContent = showSentPins ? 'Shown' : 'Hidden';
    if (menuThemeMeta) {
      menuThemeMeta.textContent = themePref === 'auto' ? 'Auto' : themePref === 'dark' ? 'Dark' : 'Light';
    }
    if (menuCloseLabel) {
      menuCloseLabel.textContent = mode === 'collect' ? 'Cancel session' : 'Minimize HUD';
    }
  }

  function positionDrawer(): void {
    if (!drawerEl || !pillWrap || !drawerOpen) return;
    const pr = pillWrap.getBoundingClientRect();
    const dr = drawerEl.getBoundingClientRect();
    const w = dr.width || Math.min(360, window.innerWidth - 16);
    const h = dr.height || 260;

    const left = Math.min(Math.max(8, pr.left + pr.width / 2 - w / 2), Math.max(8, window.innerWidth - w - 8));
    const spaceAbove = pr.top - 10;
    const spaceBelow = window.innerHeight - pr.bottom - 10;
    let top: number;
    if (spaceAbove >= h || spaceAbove >= spaceBelow) {
      top = Math.max(8, pr.top - h - 8);
    } else {
      top = Math.min(window.innerHeight - h - 8, pr.bottom + 8);
    }
    drawerEl.style.left = `${left}px`;
    drawerEl.style.top = `${Math.max(8, top)}px`;
  }

  function countOffscreenPins(): number {
    let count = 0;
    for (const rec of pins.values()) {
      if (rec.offscreen) count++;
    }
    if (showSentPins && sentBatches.length > 0) {
      for (const sp of sentBatches[0].pins) {
        if (sp.badgeEl && sp.offscreen) count++;
      }
    }
    return count;
  }

  function totalSentPinCount(): number {
    let total = 0;
    for (const b of sentBatches) total += b.pins.length;
    return total;
  }

  function renderDrawer(): void {
    if (!drawerEl || !drawerBodyEl || !isTopFrame) return;
    drawerEl.classList.toggle('fd-hidden', !drawerOpen || !isHudActive());
    statusBtn?.classList.toggle('fd-drawer-open', drawerOpen);
    if (!drawerOpen || !isHudActive()) return;

    if (tabDraftsBtn) {
      tabDraftsBtn.textContent = `Drafts (${pinOrder.length})`;
      tabDraftsBtn.classList.toggle('fd-tab-active', drawerTab === 'drafts');
    }
    if (tabSentBtn) {
      tabSentBtn.textContent = `Sent (${totalSentPinCount()})`;
      tabSentBtn.classList.toggle('fd-tab-active', drawerTab === 'sent');
    }

    const offCount = countOffscreenPins();
    if (offscreenPillEl) {
      if (offCount > 0) {
        offscreenPillEl.textContent = `${offCount} off-screen`;
        offscreenPillEl.classList.remove('fd-hidden');
      } else {
        offscreenPillEl.classList.add('fd-hidden');
      }
    }

    drawerBodyEl.textContent = '';

    if (drawerTab === 'drafts') {
      if (pinOrder.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'fd-drawer-empty';
        empty.textContent = 'Click any element on the page to drop a pin, or Shift+Drag to capture a region.';
        drawerBodyEl.appendChild(empty);
      } else {
        for (const id of pinOrder) {
          const rec = pins.get(id);
          if (!rec) continue;
          const row = document.createElement('div');
          row.className = 'fd-drawer-item';
          row.setAttribute('role', 'button');
          row.tabIndex = 0;

          const badge = document.createElement('span');
          badge.className = 'fd-drawer-badge';
          badge.dataset.intent = rec.payload.intent;
          badge.textContent = `#${rec.payload.number}`;

          const main = document.createElement('div');
          main.className = 'fd-drawer-main';

          const top = document.createElement('div');
          top.className = 'fd-drawer-top';
          const target = document.createElement('span');
          target.className = 'fd-drawer-target';
          target.textContent = pinTargetSummary(rec.payload, rec.previewLabel);
          top.appendChild(target);
          main.appendChild(top);

          const trimmedNote = rec.payload.note.trim();
          if (trimmedNote) {
            const note = document.createElement('span');
            note.className = 'fd-drawer-note';
            note.textContent = trimmedNote;
            main.appendChild(note);
          } else {
            const warn = document.createElement('span');
            warn.className = 'fd-drawer-warn';
            warn.append(makeIcon('alert', 11), document.createTextNode('No note added'));
            main.appendChild(warn);
          }

          const trashBtn = document.createElement('button');
          trashBtn.type = 'button';
          trashBtn.className = 'fd-btn fd-btn-icon fd-btn-danger';
          trashBtn.title = 'Delete pin';
          trashBtn.appendChild(makeIcon('trash', 13));
          trashBtn.addEventListener('click', e => {
            if (!e.isTrusted) return;
            e.stopPropagation();
            hideHalo();
            deletePin(id);
          });

          row.addEventListener('pointerenter', () => {
            const el = rec.elRef?.deref() ?? null;
            showHalo(el);
          });
          row.addEventListener('pointerleave', () => hideHalo());
          row.addEventListener('click', e => {
            if (!e.isTrusted) return;
            e.stopPropagation();
            hideHalo();
            focusPinFromDrawer(id);
          });

          row.append(badge, main, trashBtn);
          drawerBodyEl.appendChild(row);
        }
      }

      if (drawerFootEl) drawerFootEl.classList.remove('fd-hidden');
      if (drawerClearBtn) drawerClearBtn.disabled = pinOrder.length === 0;
      if (drawerCopyBtn) drawerCopyBtn.disabled = pinOrder.length === 0;
      if (drawerSendBtn) {
        drawerSendBtn.disabled = pinOrder.length === 0;
        drawerSendBtn.textContent = '';
        if (pinOrder.length > 0) {
          const kbd = document.createElement('span');
          kbd.className = 'fd-kbd';
          kbd.textContent = SEND_SHORTCUT;
          drawerSendBtn.append(
            makeIcon('send', 13),
            document.createTextNode(`Send ${pinOrder.length} to Agent`),
            kbd,
          );
        } else {
          drawerSendBtn.textContent = 'Send to Agent';
        }
      }
    } else {
      if (drawerFootEl) drawerFootEl.classList.add('fd-hidden');
      if (sentBatches.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'fd-drawer-empty';
        empty.textContent = 'Submitted batches and live verification results will appear here.';
        drawerBodyEl.appendChild(empty);
      } else {
        for (const batch of sentBatches) {
          const group = document.createElement('div');
          group.className = 'fd-batch-group';

          const head = document.createElement('div');
          head.className = 'fd-batch-head';

          const idSpan = document.createElement('span');
          idSpan.className = 'fd-batch-id';
          idSpan.textContent = batch.batchId || 'Sending batch…';

          const pill = document.createElement('span');
          pill.className = 'fd-batch-pill';
          pill.dataset.state = batch.status;
          if (batch.status === 'verified') {
            pill.append(makeIcon('check', 11), document.createTextNode('Verified'));
          } else if (batch.status === 'regressed') {
            pill.append(makeIcon('alertCircle', 11), document.createTextNode('Regressed'));
          } else if (batch.status === 'error') {
            pill.append(makeIcon('alert', 11), document.createTextNode('Failed'));
          } else if (batch.status === 'sending') {
            pill.textContent = 'Sending…';
          } else {
            pill.textContent = 'Agent working…';
          }

          head.append(idSpan, pill);
          group.appendChild(head);

          const pinList = document.createElement('div');
          pinList.className = 'fd-batch-pins';
          for (const sp of batch.pins) {
            const row = document.createElement('button');
            row.type = 'button';
            row.className = 'fd-drawer-item';

            const badge = document.createElement('span');
            badge.className = 'fd-drawer-badge';
            badge.dataset.intent = sp.payload.intent;
            if (sp.verifyStatus === 'verified') {
              badge.classList.add('fd-badge-verified');
              badge.append(makeIcon('check', 10), document.createTextNode(`${sp.payload.number}`));
            } else if (sp.verifyStatus === 'regressed') {
              badge.classList.add('fd-badge-regressed');
              badge.append(makeIcon('alertCircle', 10), document.createTextNode(`${sp.payload.number}`));
            } else if (sp.verifyStatus === 'removed' || sp.verifyStatus === 'ambiguous') {
              badge.classList.add('fd-badge-muted');
              badge.textContent = `#${sp.payload.number}`;
            } else {
              badge.textContent = `#${sp.payload.number}`;
            }

            const main = document.createElement('div');
            main.className = 'fd-drawer-main';

            const target = document.createElement('span');
            target.className = 'fd-drawer-target';
            target.textContent = pinTargetSummary(sp.payload, sp.previewLabel);
            main.appendChild(target);

            if (sp.payload.note.trim()) {
              const note = document.createElement('span');
              note.className = 'fd-drawer-note';
              note.textContent = sp.payload.note.trim();
              main.appendChild(note);
            }

            if (sp.deltaSummary || (sp.issues && sp.issues.length > 0)) {
              const delta = document.createElement('span');
              delta.className =
                sp.verifyStatus === 'regressed' ? 'fd-drawer-delta fd-delta-err' : 'fd-drawer-delta';
              delta.textContent = sp.deltaSummary || (sp.issues ? sp.issues.join(' · ') : '');
              main.appendChild(delta);
            }

            row.addEventListener('pointerenter', () => showHalo(sp.elRef?.deref() ?? null));
            row.addEventListener('pointerleave', () => hideHalo());
            row.addEventListener('click', e => {
              if (!e.isTrusted) return;
              e.stopPropagation();
              const el = sp.elRef?.deref();
              if (el && el.isConnected) {
                el.scrollIntoView({ behavior: 'smooth', block: 'center', inline: 'center' });
                setTimeout(() => {
                  scheduleReposition();
                  showHalo(el);
                  setTimeout(hideHalo, 900);
                }, 260);
              }
            });

            row.append(badge, main);
            pinList.appendChild(row);
          }

          group.appendChild(pinList);
          drawerBodyEl.appendChild(group);
        }
      }
    }

    positionDrawer();
  }

  function focusPinFromDrawer(pinId: string): void {
    const rec = pins.get(pinId);
    if (!rec) return;
    drawerOpen = false;
    renderDrawer();
    const el = rec.elRef?.deref();
    if (el && el.isConnected) {
      el.scrollIntoView({ behavior: 'smooth', block: 'center', inline: 'center' });
      setTimeout(() => {
        positionPinElements(rec);
        openPopoverForPin(pinId, false);
      }, 220);
    } else {
      openPopoverForPin(pinId, false);
    }
  }

  function updatePillUi(): void {
    if (!pillWrap || !isTopFrame) return;
    const active = isHudActive();
    pillWrap.classList.toggle('fd-hidden', !active);
    if (!active) {
      drawerEl?.classList.add('fd-hidden');
      closeMenu();
      return;
    }

    if (promptBanner) {
      const p = config.prompt?.trim();
      if (p) {
        promptBanner.textContent = p;
        promptBanner.classList.remove('fd-hidden');
      } else {
        promptBanner.classList.add('fd-hidden');
      }
    }

    const interact = isEffectiveInteract();
    const draftCount = pinOrder.length;

    if (statusDotEl && statusTextEl) {
      statusTextEl.textContent = '';
      let showChevron = draftCount > 0 || sentBatches.length > 0;
      if (interact) {
        statusDotEl.dataset.state = 'interact';
        statusTextEl.textContent = draftCount > 0 ? `Interact · ${draftCount}` : 'Interact';
      } else if (draftCount > 0) {
        statusDotEl.dataset.state = 'drafts';
        statusTextEl.textContent = `${draftCount} unsent`;
      } else if (agentStatus.state === 'sending') {
        statusDotEl.dataset.state = 'sending';
        statusTextEl.textContent = 'Sending…';
        showChevron = false;
      } else if (agentStatus.state === 'sent' || agentStatus.state === 'working') {
        statusDotEl.dataset.state = 'working';
        statusTextEl.textContent = 'Agent working…';
      } else if (agentStatus.state === 'verified') {
        statusDotEl.dataset.state = 'verified';
        statusTextEl.append(document.createTextNode('Verified '), makeIcon('check', 12));
      } else if (agentStatus.state === 'regressed') {
        statusDotEl.dataset.state = 'regressed';
        statusTextEl.textContent = 'Regressions';
      } else if (agentStatus.state === 'error') {
        statusDotEl.dataset.state = 'error';
        statusTextEl.textContent = 'Send failed';
      } else {
        statusDotEl.dataset.state = 'ready';
        statusTextEl.textContent = mode === 'collect' ? 'Agent waiting' : 'Ready';
      }
      if (statusChevEl) {
        statusChevEl.classList.toggle('fd-hidden', !showChevron);
      }
    }

    btnElem?.classList.toggle('fd-btn-active', !interact && tool === 'element');
    btnRegion?.classList.toggle('fd-btn-active', !interact && tool === 'region');
    btnInteract?.classList.toggle('fd-btn-active', interact);
    btnFreeze?.classList.toggle('fd-btn-toggled', animationsFrozen);

    if (btnEye) {
      btnEye.textContent = '';
      btnEye.appendChild(makeIcon(pinsVisible ? 'eye' : 'eyeOff', 14));
      btnEye.classList.toggle('fd-btn-toggled', !pinsVisible);
      btnEye.title = pinsVisible ? 'Hide pins (H)' : 'Show pins (H)';
    }

    if (btnSubmit) {
      btnSubmit.textContent = '';
      if (draftCount === 0) {
        btnSubmit.disabled = true;
        const full = document.createElement('span');
        full.className = 'fd-cta-full';
        full.textContent = 'Click page to pin';
        const short = document.createElement('span');
        short.className = 'fd-cta-short';
        short.textContent = 'Pin';
        btnSubmit.append(full, short);
      } else {
        btnSubmit.disabled = false;
        const full = document.createElement('span');
        full.className = 'fd-cta-full';
        full.textContent = `Send ${draftCount} to Agent`;
        const short = document.createElement('span');
        short.className = 'fd-cta-short';
        short.textContent = `Send ${draftCount}`;
        const kbd = document.createElement('span');
        kbd.className = 'fd-kbd';
        kbd.textContent = SEND_SHORTCUT;
        btnSubmit.append(makeIcon('send', 13), full, short, kbd);
      }
    }

    updateMenuUi();
    positionPill();
    renderDrawer();
    updatePopoverFooterButtons();
  }

  function positionPill(): void {
    if (!pillWrap || !isTopFrame) return;
    if (!pillPos) {
      pillWrap.style.left = '50%';
      pillWrap.style.bottom = '16px';
      pillWrap.style.top = 'auto';
      pillWrap.style.transform = 'translateX(-50%)';
    } else {
      const rect = pillWrap.getBoundingClientRect();
      const maxX = Math.max(8, window.innerWidth - (rect.width || 320) - 8);
      const maxY = Math.max(8, window.innerHeight - (rect.height || 42) - 8);
      const clampedX = Math.min(Math.max(8, pillPos.left), maxX);
      const clampedY = Math.min(Math.max(8, pillPos.top), maxY);
      pillWrap.style.left = `${clampedX}px`;
      pillWrap.style.top = `${clampedY}px`;
      pillWrap.style.bottom = 'auto';
      pillWrap.style.transform = 'none';
    }
    if (drawerOpen) positionDrawer();
    if (menuOpen) positionMenu();
  }

  function hideHover(): void {
    hoveredEl = null;
    hoverNudgeStack = [];
    hoverBox?.classList.add('fd-hidden');
    hoverTip?.classList.add('fd-hidden');
  }

  function renderHover(el: Element): void {
    if (!hoverBox || !hoverTip) return;
    const r = el.getBoundingClientRect();
    if (r.width <= 0 && r.height <= 0) {
      hideHover();
      return;
    }
    hoverBox.style.left = `${r.left}px`;
    hoverBox.style.top = `${r.top}px`;
    hoverBox.style.width = `${r.width}px`;
    hoverBox.style.height = `${r.height}px`;
    hoverBox.classList.remove('fd-hidden');

    hoverTip.textContent = '';
    const tagSpan = document.createElement('span');
    tagSpan.className = 'fd-hover-tag';
    tagSpan.textContent = shortTagLabel(el);
    const dimsSpan = document.createElement('span');
    dimsSpan.className = 'fd-hover-dims';
    dimsSpan.textContent = `${Math.round(r.width)}×${Math.round(r.height)}`;
    const hintSpan = document.createElement('span');
    hintSpan.className = 'fd-hover-hint';
    hintSpan.textContent = 'Shift+Drag region · Alt interact';
    hoverTip.append(tagSpan, dimsSpan, hintSpan);
    hoverTip.classList.remove('fd-hidden');

    const tipRect = hoverTip.getBoundingClientRect();
    let tipTop = r.top - tipRect.height - 6;
    if (tipTop < 8) tipTop = Math.min(window.innerHeight - tipRect.height - 8, r.bottom + 6);
    const tipLeft = Math.min(Math.max(8, r.left), Math.max(8, window.innerWidth - tipRect.width - 8));
    hoverTip.style.left = `${tipLeft}px`;
    hoverTip.style.top = `${Math.max(8, tipTop)}px`;
  }

  function hideSelectionChip(): void {
    selectionChip?.classList.add('fd-hidden');
  }

  function updateSelectionChip(): void {
    if (!selectionChip || !isHudActive() || activePinId !== null) {
      hideSelectionChip();
      return;
    }
    const sel = window.getSelection();
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) {
      hideSelectionChip();
      return;
    }
    const text = truncateText(sel.toString(), MAX_SELECTED_TEXT_LEN);
    if (!text) {
      hideSelectionChip();
      return;
    }
    const anchor = sel.anchorNode;
    if (host && anchor && (anchor === host || host.contains(anchor))) {
      hideSelectionChip();
      return;
    }
    const rect = sel.getRangeAt(0).getBoundingClientRect();
    if (rect.width <= 0 && rect.height <= 0) {
      hideSelectionChip();
      return;
    }
    const left = Math.min(Math.max(8, rect.left + rect.width / 2 - 58), Math.max(8, window.innerWidth - 134));
    const top = rect.top > 38 ? rect.top - 34 : Math.min(window.innerHeight - 36, rect.bottom + 8);
    selectionChip.style.left = `${left}px`;
    selectionChip.style.top = `${top}px`;
    selectionChip.classList.remove('fd-hidden');
  }

  function positionPinElements(rec: PinRecord): void {
    let rect = rec.payload.rect;
    let dimmed = false;
    let offscreen = false;

    if (rec.elRef) {
      const el = rec.elRef.deref();
      if (el && el.isConnected) {
        const domRect = el.getBoundingClientRect();
        rect = rectFromDom(domRect);
        rec.payload.rect = rect;
        offscreen = isCompletelyOffscreen(rect);
        if (!offscreen) {
          dimmed = isClippedByScrollAncestor(el, rect);
        }
      } else {
        offscreen = true;
      }
    } else {
      offscreen = isCompletelyOffscreen(rect);
    }

    rec.offscreen = offscreen;
    const hideCanvas = offscreen || !pinsVisible;

    rec.highlightEl.classList.toggle('fd-pin-offscreen', hideCanvas);
    rec.badgeEl.classList.toggle('fd-pin-offscreen', hideCanvas);
    if (hideCanvas) return;

    rec.highlightEl.style.left = `${rect.x}px`;
    rec.highlightEl.style.top = `${rect.y}px`;
    rec.highlightEl.style.width = `${rect.width}px`;
    rec.highlightEl.style.height = `${rect.height}px`;
    rec.highlightEl.classList.toggle('fd-pin-dimmed', dimmed);

    const bx = Math.min(Math.max(14, rect.x + rect.width), window.innerWidth - 14);
    const by = Math.min(Math.max(14, rect.y), window.innerHeight - 14);
    rec.badgeEl.style.left = `${bx}px`;
    rec.badgeEl.style.top = `${by}px`;
    rec.badgeEl.classList.toggle('fd-pin-dimmed', dimmed);
    rec.badgeEl.classList.toggle('fd-pin-active', activePinId === rec.payload.pinId);
  }

  function positionSentPinElements(sp: SentPinRecord): void {
    if (!sp.badgeEl || !sp.highlightEl) return;
    let rect = sp.payload.rect;
    let offscreen = false;
    let dimmed = false;

    if (sp.elRef) {
      const el = sp.elRef.deref();
      if (el && el.isConnected) {
        rect = rectFromDom(el.getBoundingClientRect());
        sp.payload.rect = rect;
        offscreen = isCompletelyOffscreen(rect);
        if (!offscreen) dimmed = isClippedByScrollAncestor(el, rect);
      } else {
        offscreen = true;
      }
    } else {
      offscreen = isCompletelyOffscreen(rect);
    }

    sp.offscreen = offscreen;
    const hideCanvas = offscreen || !pinsVisible || !showSentPins;
    sp.highlightEl.classList.toggle('fd-pin-offscreen', hideCanvas);
    sp.badgeEl.classList.toggle('fd-pin-offscreen', hideCanvas);
    if (hideCanvas) return;

    sp.highlightEl.style.left = `${rect.x}px`;
    sp.highlightEl.style.top = `${rect.y}px`;
    sp.highlightEl.style.width = `${rect.width}px`;
    sp.highlightEl.style.height = `${rect.height}px`;
    sp.highlightEl.classList.toggle('fd-pin-dimmed', dimmed);

    const bx = Math.min(Math.max(14, rect.x + rect.width), window.innerWidth - 14);
    const by = Math.min(Math.max(14, rect.y), window.innerHeight - 14);
    sp.badgeEl.style.left = `${bx}px`;
    sp.badgeEl.style.top = `${by}px`;
    sp.badgeEl.classList.toggle('fd-pin-dimmed', dimmed);
  }

  function scheduleReposition(): void {
    if (rafId !== null || destroyed) return;
    rafId = requestAnimationFrame(() => {
      rafId = null;
      for (const rec of pins.values()) {
        positionPinElements(rec);
      }
      for (const batch of sentBatches) {
        for (const sp of batch.pins) {
          positionSentPinElements(sp);
        }
      }
      if (hoveredEl && hoveredEl.isConnected && !activePinId && tool === 'element' && !isEffectiveInteract()) {
        renderHover(hoveredEl);
      }
      if (activePinId) {
        const rec = pins.get(activePinId);
        if (rec) positionPopover(rec.payload.rect);
      }
      positionPill();
      if (drawerOpen) {
        const offCount = countOffscreenPins();
        if (offscreenPillEl) {
          if (offCount > 0) {
            offscreenPillEl.textContent = `${offCount} off-screen`;
            offscreenPillEl.classList.remove('fd-hidden');
          } else {
            offscreenPillEl.classList.add('fd-hidden');
          }
        }
      }
    });
  }

  function renderPinBadgeContent(rec: PinRecord): void {
    rec.badgeEl.dataset.intent = rec.payload.intent;
    rec.highlightEl.dataset.intent = rec.payload.intent;
    rec.highlightEl.classList.toggle('fd-pin-region', rec.payload.kind === 'region');
    rec.badgeEl.textContent = `#${rec.payload.number}`;
  }

  function renderSentPinBadgeContent(sp: SentPinRecord): void {
    if (!sp.badgeEl || !sp.highlightEl) return;
    sp.badgeEl.dataset.intent = sp.payload.intent;
    sp.highlightEl.dataset.intent = sp.payload.intent;

    sp.badgeEl.classList.add('fd-pin-sent');
    sp.highlightEl.classList.add('fd-pin-sent');
    sp.badgeEl.classList.toggle('fd-pin-verified', sp.verifyStatus === 'verified');
    sp.highlightEl.classList.toggle('fd-pin-verified', sp.verifyStatus === 'verified');
    sp.badgeEl.classList.toggle('fd-pin-regressed', sp.verifyStatus === 'regressed');
    sp.highlightEl.classList.toggle('fd-pin-regressed', sp.verifyStatus === 'regressed');

    sp.badgeEl.textContent = '';
    if (sp.verifyStatus === 'verified') {
      sp.badgeEl.append(makeIcon('check', 11), document.createTextNode(`${sp.payload.number}`));
    } else if (sp.verifyStatus === 'regressed') {
      sp.badgeEl.append(makeIcon('alertCircle', 11), document.createTextNode(`${sp.payload.number}`));
    } else {
      sp.badgeEl.textContent = `#${sp.payload.number}`;
    }
  }

  function renumberPins(): void {
    pinOrder.forEach((id, idx) => {
      const rec = pins.get(id);
      if (!rec) return;
      rec.payload.number = idx + 1;
      renderPinBadgeContent(rec);
    });
    if (activePinId && popNumEl) {
      const rec = pins.get(activePinId);
      if (rec) popNumEl.textContent = `#${rec.payload.number}`;
    }
    updatePillUi();
  }

  // Real rendered rect 2D collision avoidance against BOTH viewport edges AND floating dock pill rect
  function positionPopover(targetRect: ViewportRect): void {
    if (!popoverEl) return;
    const measured = popoverEl.getBoundingClientRect();
    const popW = measured.width > 0 ? measured.width : Math.min(344, window.innerWidth - 16);
    const popH = measured.height > 0 ? measured.height : 250;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const margin = 8;
    const gap = 12;

    const dockRect: ViewportRect | null =
      pillWrap && !pillWrap.classList.contains('fd-hidden')
        ? rectFromDom(pillWrap.getBoundingClientRect())
        : null;

    const rawCandidates: Array<{ x: number; y: number }> = [
      // Right of target
      { x: targetRect.x + targetRect.width + gap, y: targetRect.y },
      // Left of target
      { x: targetRect.x - popW - gap, y: targetRect.y },
      // Below target
      { x: targetRect.x + targetRect.width / 2 - popW / 2, y: targetRect.y + targetRect.height + gap },
      // Above target
      { x: targetRect.x + targetRect.width / 2 - popW / 2, y: targetRect.y - popH - gap },
    ];

    let bestLeft = margin;
    let bestTop = margin;
    let bestScore = Number.POSITIVE_INFINITY;

    for (const raw of rawCandidates) {
      const clampedX = Math.min(Math.max(margin, raw.x), Math.max(margin, vw - popW - margin));
      const clampedY = Math.min(Math.max(margin, raw.y), Math.max(margin, vh - popH - margin));
      const cand: ViewportRect = { x: clampedX, y: clampedY, width: popW, height: popH };

      const shiftPenalty = (Math.abs(clampedX - raw.x) + Math.abs(clampedY - raw.y)) * 40;
      const dockOverlap = dockRect ? overlapArea(cand, dockRect) * 12 : 0;
      const targetOverlap = overlapArea(cand, targetRect) * 2;
      const score = dockOverlap + targetOverlap + shiftPenalty;

      if (score < bestScore) {
        bestScore = score;
        bestLeft = clampedX;
        bestTop = clampedY;
      }
    }

    // Final hard nudge above dock if still overlapping dock pill and space exists above dock
    if (dockRect) {
      const chosen: ViewportRect = { x: bestLeft, y: bestTop, width: popW, height: popH };
      if (overlapArea(chosen, dockRect) > 0) {
        const aboveDockY = dockRect.y - popH - 10;
        if (aboveDockY >= margin) {
          bestTop = aboveDockY;
        } else {
          const belowDockY = dockRect.y + dockRect.height + 10;
          if (belowDockY + popH <= vh - margin) {
            bestTop = belowDockY;
          }
        }
      }
    }

    popoverEl.style.left = `${Math.round(bestLeft)}px`;
    popoverEl.style.top = `${Math.round(bestTop)}px`;
  }

  function renderPopoverBreadcrumbs(rec: PinRecord): void {
    if (!popBreadcrumbsEl) return;
    popBreadcrumbsEl.textContent = '';

    const el = rec.payload.kind === 'element' ? rec.elRef?.deref() : undefined;
    if (!el || !el.isConnected) {
      const fallback = document.createElement('span');
      fallback.className = 'fd-crumb fd-crumb-current';
      fallback.textContent = rec.payload.kind === 'region' ? 'region' : `<${rec.payload.tag}>`;
      popBreadcrumbsEl.appendChild(fallback);
      return;
    }

    const chain = getDomBreadcrumbs(el, host, 4);
    chain.forEach((node, idx) => {
      if (idx > 0) {
        const sep = document.createElement('span');
        sep.className = 'fd-crumb-sep';
        sep.appendChild(makeIcon('chevronRight', 10));
        popBreadcrumbsEl!.appendChild(sep);
      }
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = idx === chain.length - 1 ? 'fd-crumb fd-crumb-current' : 'fd-crumb';
      btn.textContent = crumbLabel(node);
      btn.title = exactSelector(node);
      btn.addEventListener('pointerenter', () => {
        if (node !== el) showHalo(node);
      });
      btn.addEventListener('pointerleave', () => hideHalo());
      btn.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        hideHalo();
        if (node !== el) {
          retargetActivePin(node);
        }
      });
      popBreadcrumbsEl!.appendChild(btn);
    });
    popBreadcrumbsEl.scrollLeft = popBreadcrumbsEl.scrollWidth;
  }

  function renderPopoverMetaAndStyle(rec: PinRecord): void {
    if (popDimsEl) {
      popDimsEl.textContent = pinDimsText(rec.payload);
    }
    if (popProvEl) {
      if (rec.previewLabel) {
        popProvEl.textContent = rec.previewLabel;
        popProvEl.title = rec.previewLabel;
        popProvEl.classList.remove('fd-hidden');
      } else {
        popProvEl.textContent = '';
        popProvEl.classList.add('fd-hidden');
      }
    }
    if (popStylePeekEl) {
      const el = rec.payload.kind === 'element' ? rec.elRef?.deref() : undefined;
      const peek = el && el.isConnected ? computeStylePeek(el, rec.payload.rect) : null;
      popStylePeekEl.textContent = '';
      if (peek) {
        if (peek.summary) {
          const text = document.createElement('span');
          text.className = 'fd-style-text';
          text.textContent = peek.summary;
          text.title = peek.summary;
          popStylePeekEl.appendChild(text);
        }
        if (peek.smallTarget) {
          const warn = document.createElement('span');
          warn.className = 'fd-target-warn';
          warn.append(makeIcon('alert', 10), document.createTextNode('<44px target'));
          popStylePeekEl.appendChild(warn);
        }
        popStylePeekEl.classList.remove('fd-hidden');
      } else {
        popStylePeekEl.classList.add('fd-hidden');
      }
    }
  }

  function syncPopoverIntent(intent: AnnotationIntent): void {
    if (popoverEl) popoverEl.dataset.intent = intent;
    if (popNumEl) popNumEl.dataset.intent = intent;
    for (const btn of popIntentBtns) {
      btn.classList.toggle('fd-intent-active', btn.dataset.intent === intent);
    }
  }

  function updatePopoverFooterButtons(): void {
    if (btnPopSave) {
      btnPopSave.textContent = '';
      const kbd = document.createElement('span');
      kbd.className = 'fd-kbd';
      kbd.textContent = '↵';
      btnPopSave.append(document.createTextNode(activePinIsNew ? 'Add pin' : 'Done'), kbd);
    }
    if (btnPopSendNow) {
      const count = Math.max(1, pinOrder.length);
      btnPopSendNow.textContent = '';
      const kbd = document.createElement('span');
      kbd.className = 'fd-kbd';
      kbd.textContent = SEND_SHORTCUT;
      btnPopSendNow.append(
        makeIcon('send', 12),
        document.createTextNode(count === 1 ? 'Send now' : `Send ${count} to Agent`),
        kbd,
      );
    }
  }

  function openPopoverForPin(pinId: string, isNew = false): void {
    const rec = pins.get(pinId);
    if (!rec || !popoverEl || !popNumEl || !popTextarea) return;
    activePinId = pinId;
    activePinIsNew = isNew;
    activePinTouched = false;
    hideHover();
    hidePinTooltip();
    hideSelectionChip();
    closeMenu();

    popNumEl.textContent = `#${rec.payload.number}`;
    syncPopoverIntent(rec.payload.intent);
    renderPopoverBreadcrumbs(rec);
    renderPopoverMetaAndStyle(rec);
    popTextarea.value = rec.payload.note;
    updatePopoverFooterButtons();

    popoverEl.classList.remove('fd-hidden');
    positionPopover(rec.payload.rect);
    scheduleReposition();

    // Defer focus by a microtask so capture-on-drop completes cleanly first.
    queueMicrotask(() => {
      if (activePinId === pinId && popTextarea) {
        popTextarea.focus({ preventScroll: true });
        popTextarea.setSelectionRange(popTextarea.value.length, popTextarea.value.length);
      }
    });
  }

  function saveActivePopoverNote(closeAfter: boolean): void {
    if (!activePinId || !popTextarea) return;
    const rec = pins.get(activePinId);
    if (rec) {
      const nextNote = popTextarea.value.trim();
      if (rec.payload.note !== nextNote) {
        rec.payload.note = nextNote;
        emitPinUpdated(rec);
      }
    }
    if (closeAfter) {
      closePopover();
      renderDrawer();
    }
  }

  // Smart Escape / outside-click / close handler:
  // deletes untouched brand-new empty ghost pins, saves everything else!
  function dismissPopoverSmart(): void {
    if (!activePinId || !popTextarea) {
      closePopover();
      return;
    }
    const id = activePinId;
    const trimmed = popTextarea.value.trim();
    if (activePinIsNew && !activePinTouched && trimmed.length === 0) {
      deletePin(id);
      return;
    }
    saveActivePopoverNote(true);
  }

  function closePopover(): void {
    activePinId = null;
    activePinIsNew = false;
    activePinTouched = false;
    hideHalo();
    popoverEl?.classList.add('fd-hidden');
    scheduleReposition();
  }

  function emitPinUpdated(rec: PinRecord): void {
    emit('pin_updated', {
      pinId: rec.payload.pinId,
      intent: rec.payload.intent,
      note: rec.payload.note,
      rect: rec.payload.rect,
      tag: rec.payload.tag,
      id: rec.payload.id,
      testId: rec.payload.testId,
      classes: rec.payload.classes,
      innerText: rec.payload.innerText,
      outerHTML: rec.payload.outerHTML,
      isFixed: rec.payload.isFixed,
      exactSelector: rec.payload.exactSelector,
    });
  }

  function deletePin(pinId: string): void {
    const rec = pins.get(pinId);
    if (!rec) return;
    rec.badgeEl.remove();
    rec.highlightEl.remove();
    pins.delete(pinId);
    pinTargets.delete(pinId);
    const idx = pinOrder.indexOf(pinId);
    if (idx !== -1) pinOrder.splice(idx, 1);
    if (activePinId === pinId) closePopover();
    hidePinTooltip();
    renumberPins();
    emit('pin_deleted', { pinId });
  }

  function clearDraftPins(): void {
    closePopover();
    hidePinTooltip();
    const ids = [...pinOrder];
    for (const id of ids) {
      const rec = pins.get(id);
      if (rec) {
        rec.badgeEl.remove();
        rec.highlightEl.remove();
      }
      pins.delete(id);
      pinTargets.delete(id);
      emit('pin_deleted', { pinId: id });
    }
    pinOrder.length = 0;
    updatePillUi();
  }

  function undoLastPin(): void {
    const lastId = pinOrder[pinOrder.length - 1];
    if (!lastId) return;
    deletePin(lastId);
    showToast('Removed last pin');
  }

  function retargetActivePin(next: Element): void {
    if (!activePinId || next === host) return;
    const rec = pins.get(activePinId);
    if (!rec || rec.payload.kind !== 'element') return;

    activePinTouched = true;
    rec.elRef = makeWeakRef(next);
    rec.previewLabel = undefined;
    storePinTarget(rec.payload.pinId, next);
    if (resizeObserver) {
      try {
        resizeObserver.observe(next);
      } catch {
        // Ignore observe failures on exotic SVG/MathML nodes.
      }
    }

    const r = rectFromDom(next.getBoundingClientRect());
    rec.payload.rect = r;
    rec.payload.tag = next.tagName.toLowerCase();
    rec.payload.id = next.getAttribute('id') || undefined;
    rec.payload.testId = getTestId(next);
    rec.payload.classes = getClassList(next);
    rec.payload.innerText = truncateText((next as HTMLElement).innerText || next.textContent, MAX_TEXT_LEN);
    rec.payload.outerHTML = truncateText(next.outerHTML, MAX_OUTER_HTML_LEN);
    rec.payload.isFixed = isFixedOrSticky(next);
    rec.payload.exactSelector = exactSelector(next);

    renderPopoverBreadcrumbs(rec);
    renderPopoverMetaAndStyle(rec);
    positionPinElements(rec);
    positionPopover(r);
    renderDrawer();
    emitPinUpdated(rec);
  }

  function nudgeActivePin(direction: 'up' | 'down'): void {
    if (!activePinId) return;
    const rec = pins.get(activePinId);
    if (!rec || rec.payload.kind !== 'element' || !rec.elRef) return;
    const cur = rec.elRef.deref();
    if (!cur || !cur.isConnected) return;

    let next: Element | null = null;
    if (direction === 'up') {
      if (cur.parentElement && cur.parentElement !== document.documentElement) {
        rec.nudgeStack.push(cur);
        next = cur.parentElement;
      }
    } else {
      next = rec.nudgeStack.pop() || cur.firstElementChild;
    }
    if (!next || next === host) return;
    retargetActivePin(next);
  }

  function dropPin(opts: {
    kind: AnnotationKind;
    el: Element | null;
    clientX: number;
    clientY: number;
    rect: ViewportRect;
    selectedText?: string;
    regionChildren?: string[];
  }): void {
    if (!root) return;
    const pinId = `pin_${nextPinSeq++}`;
    const number = pinOrder.length + 1;
    const el = opts.el;

    const setupSteps = pendingSetupSteps.splice(0, pendingSetupSteps.length);
    const payload: PinPayload = {
      pinId,
      number,
      kind: opts.kind,
      intent: opts.kind === 'text_selection' ? 'copy' : 'fix',
      note: '',
      clientX: Math.round(opts.clientX * 100) / 100,
      clientY: Math.round(opts.clientY * 100) / 100,
      rect: opts.rect,
      tag: el ? el.tagName.toLowerCase() : opts.kind === 'region' ? 'region' : 'body',
      id: el?.getAttribute('id') || undefined,
      testId: el ? getTestId(el) : undefined,
      classes: el ? getClassList(el) : [],
      innerText: el ? truncateText((el as HTMLElement).innerText || el.textContent, MAX_TEXT_LEN) : undefined,
      selectedText: opts.selectedText,
      outerHTML: el ? truncateText(el.outerHTML, MAX_OUTER_HTML_LEN) : undefined,
      isFixed: el ? isFixedOrSticky(el) : false,
      exactSelector: el ? exactSelector(el) : undefined,
      regionChildren: opts.regionChildren || [],
      setupSteps,
      isTopFrame,
      tampered,
      createdAtMs: Date.now(),
    };

    // Store Element reference in bounded map for fallback DOM.describeNode resolution.
    storePinTarget(pinId, el);

    // Capture-on-drop: emit BEFORE opening/focusing the note popover!
    emit('pin_dropped', payload as unknown as Record<string, unknown>);

    const highlightEl = document.createElement('div');
    highlightEl.className = 'fd-pin-highlight';

    const badgeEl = document.createElement('button');
    badgeEl.type = 'button';
    badgeEl.className = 'fd-pin-badge';

    const rec: PinRecord = {
      payload,
      elRef: el ? makeWeakRef(el) : undefined,
      badgeEl,
      highlightEl,
      nudgeStack: [],
      offscreen: false,
    };

    badgeEl.addEventListener('pointerenter', () => {
      if (pins.has(pinId)) {
        showPinTooltip(badgeEl, rec.payload, rec.previewLabel);
      }
    });
    badgeEl.addEventListener('pointerleave', () => hidePinTooltip());
    badgeEl.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.preventDefault();
      e.stopPropagation();
      if (pins.has(pinId)) {
        openPopoverForPin(pinId, false);
      }
    });

    root.append(highlightEl, badgeEl);
    pins.set(pinId, rec);
    pinOrder.push(pinId);
    if (el && resizeObserver) {
      try {
        resizeObserver.observe(el);
      } catch {
        // Ignore observe failures.
      }
    }

    renderPinBadgeContent(rec);
    positionPinElements(rec);
    updatePillUi();
    openPopoverForPin(pinId, true);
  }

  function retireOlderSentCanvasOverlays(): void {
    // Keep canvas overlays for the newest submitted batch only; older batches stay in Sent drawer tab.
    for (const batch of sentBatches) {
      for (const sp of batch.pins) {
        sp.badgeEl?.remove();
        sp.highlightEl?.remove();
        sp.badgeEl = undefined;
        sp.highlightEl = undefined;
      }
    }
  }

  function submitBatch(): void {
    saveActivePopoverNote(true);
    if (pinOrder.length === 0) return;

    const orderedRecs = pinOrder
      .map(id => pins.get(id))
      .filter((r): r is PinRecord => r !== undefined);
    const orderedPins = orderedRecs.map(r => r.payload);

    emit('batch_submit', {
      mode,
      pins: orderedPins,
    });

    agentStatus = {
      state: 'sending',
      pinCount: orderedPins.length,
      summary: `Sending ${orderedPins.length} pin${orderedPins.length === 1 ? '' : 's'}…`,
    };

    if (mode === 'enable') {
      // Transition draft pins into muted persistent sent pins instead of deleting into a black hole.
      retireOlderSentCanvasOverlays();

      const sentPins: SentPinRecord[] = orderedRecs.map(rec => {
        // Re-bind badge click/hover for sent state by cloning/replacing listeners cleanly via a fresh badge.
        const oldBadge = rec.badgeEl;
        const sentBadge = document.createElement('button');
        sentBadge.type = 'button';
        sentBadge.className = 'fd-pin-badge fd-pin-sent';
        oldBadge.replaceWith(sentBadge);

        const sp: SentPinRecord = {
          payload: { ...rec.payload },
          elRef: rec.elRef,
          badgeEl: sentBadge,
          highlightEl: rec.highlightEl,
          previewLabel: rec.previewLabel,
          verifyStatus: 'sent',
          offscreen: rec.offscreen,
        };

        sentBadge.addEventListener('pointerenter', () => {
          showPinTooltip(sentBadge, sp.payload, sp.previewLabel, sp.verifyStatus, sp.deltaSummary);
        });
        sentBadge.addEventListener('pointerleave', () => hidePinTooltip());
        sentBadge.addEventListener('click', e => {
          if (!e.isTrusted) return;
          e.preventDefault();
          e.stopPropagation();
          hidePinTooltip();
          drawerTab = 'sent';
          drawerOpen = true;
          renderDrawer();
        });

        renderSentPinBadgeContent(sp);
        positionSentPinElements(sp);
        return sp;
      });

      const batchRec: SentBatchRecord = {
        clientBatchId: `client_${nextClientBatchSeq++}`,
        status: 'sending',
        summary: agentStatus.summary,
        createdAtMs: Date.now(),
        pins: sentPins,
      };
      sentBatches.unshift(batchRec);
      if (sentBatches.length > MAX_SENT_BATCHES) {
        const dropped = sentBatches.pop();
        if (dropped) {
          for (const sp of dropped.pins) {
            sp.badgeEl?.remove();
            sp.highlightEl?.remove();
          }
        }
      }

      pins.clear();
      pinOrder.length = 0;
      pinTargets.clear();
      drawerTab = 'sent';
    }

    updatePillUi();
  }

  function setAgentStatus(status: AgentStatusPayload): void {
    if (!status || typeof status !== 'object') return;
    agentStatus = { ...status };

    // Locate target sent batch (match by batchId or latest sending/sent/working batch).
    let targetBatch: SentBatchRecord | undefined;
    if (status.batchId) {
      targetBatch = sentBatches.find(b => b.batchId === status.batchId);
    }
    if (!targetBatch && sentBatches.length > 0) {
      targetBatch =
        sentBatches.find(b => !b.batchId && (b.status === 'sending' || b.status === 'sent' || b.status === 'working')) ||
        sentBatches[0];
    }

    if (targetBatch) {
      if (status.batchId) targetBatch.batchId = status.batchId;
      targetBatch.status = status.state;
      if (status.summary) targetBatch.summary = status.summary;

      if (Array.isArray(status.pins) && status.pins.length > 0) {
        for (const pStatus of status.pins) {
          const sp =
            targetBatch.pins.find(x => x.payload.pinId === pStatus.pinId) ||
            (typeof pStatus.number === 'number'
              ? targetBatch.pins.find(x => x.payload.number === pStatus.number)
              : undefined);
          if (!sp) continue;
          sp.verifyStatus = pStatus.status;
          if (pStatus.deltaSummary !== undefined) sp.deltaSummary = pStatus.deltaSummary;
          if (pStatus.issues !== undefined) sp.issues = pStatus.issues;
          if (pStatus.label && !sp.previewLabel) sp.previewLabel = pStatus.label;
          renderSentPinBadgeContent(sp);
          positionSentPinElements(sp);
        }
      } else if (status.state === 'verified') {
        for (const sp of targetBatch.pins) {
          sp.verifyStatus = 'verified';
          renderSentPinBadgeContent(sp);
        }
      } else if (status.state === 'regressed') {
        for (const sp of targetBatch.pins) {
          sp.verifyStatus = 'regressed';
          renderSentPinBadgeContent(sp);
        }
      }
    }

    if (status.summary) {
      showToast(status.summary);
    }
    updatePillUi();
  }

  function togglePinsVisibility(): void {
    pinsVisible = !pinsVisible;
    hidePinTooltip();
    for (const rec of pins.values()) {
      positionPinElements(rec);
    }
    for (const batch of sentBatches) {
      for (const sp of batch.pins) {
        positionSentPinElements(sp);
      }
    }
    updatePillUi();
    showToast(pinsVisible ? 'Pins visible' : 'Pins hidden');
  }

  function toggleFreezeAnimations(): void {
    animationsFrozen = !animationsFrozen;
    if (animationsFrozen) {
      if (!freezeStyleEl && document.documentElement) {
        freezeStyleEl = document.createElement('style');
        freezeStyleEl.setAttribute('data-fd-freeze', '1');
        freezeStyleEl.textContent =
          '*, *::before, *::after { animation-play-state: paused !important; transition-duration: 0s !important; }';
        document.documentElement.appendChild(freezeStyleEl);
      }
      try {
        for (const anim of document.getAnimations()) {
          if (anim.playState === 'running') {
            anim.pause();
            pausedAnimations.add(anim);
          }
        }
      } catch {
        // Ignore if getAnimations unavailable.
      }
      showToast('Animations frozen');
    } else {
      freezeStyleEl?.remove();
      freezeStyleEl = null;
      for (const anim of pausedAnimations) {
        try {
          anim.play();
        } catch {
          // Ignore finished/detached animations.
        }
      }
      pausedAnimations.clear();
      showToast('Animations resumed');
    }
    updatePillUi();
  }

  async function copyMarkdown(): Promise<void> {
    saveActivePopoverNote(false);
    const orderedPins = pinOrder
      .map(id => pins.get(id)?.payload)
      .filter((p): p is PinPayload => p !== undefined);
    if (orderedPins.length === 0) return;
    const md = formatMarkdown(orderedPins);
    try {
      await navigator.clipboard.writeText(md);
      showToast('Copied Markdown');
    } catch {
      const ta = document.createElement('textarea');
      ta.value = md;
      ta.style.cssText = 'position:fixed;left:-9999px;top:-9999px;';
      shadow?.appendChild(ta);
      ta.select();
      try {
        document.execCommand('copy');
        showToast('Copied Markdown');
      } catch {
        showToast('Clipboard blocked');
      }
      ta.remove();
    }
  }

  function deepElementFromPoint(x: number, y: number): Element | null {
    let el = document.elementFromPoint(x, y);
    if (!el || el === host) return null;
    let hops = 0;
    while (el && el.shadowRoot && hops < 8) {
      const inner = el.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === el) break;
      el = inner;
      hops++;
    }
    return el === host ? null : el;
  }

  function cancelActiveDrags(): void {
    if (draggingPill) {
      draggingPill = false;
    }
    if (draggingRegion) {
      draggingRegion = false;
      regionBox?.classList.add('fd-hidden');
    }
    if (altHeld) {
      altHeld = false;
      updatePillUi();
    }
    hideHalo();
  }

  // ---- Window / Document event handlers ----

  function onDocumentToggle(e: Event): void {
    if (!host || !host.isConnected || captureHidden || !isHudActive()) return;
    if (e.target === host) return;
    if (shadowHasActiveElement()) return;
    withInternalMutation(() => {
      try {
        if (typeof host!.hidePopover === 'function') host!.hidePopover();
        if (typeof host!.showPopover === 'function') host!.showPopover();
      } catch {
        // Ignore if popover state cannot be toggled.
      }
    });
  }

  function onFocusShield(e: Event): void {
    if (!activePinId && !drawerOpen && !menuOpen) return;
    if (!host || !isOwnEvent(e)) return;
    if (e.type === 'pointerdown' && e instanceof PointerEvent && shadow) {
      const hit = shadow.elementFromPoint(e.clientX, e.clientY);
      if (hit && hit.closest('.fd-drag-handle')) {
        startPillDrag(e);
      }
    }
    e.stopImmediatePropagation();
  }

  function startPillDrag(e: PointerEvent): void {
    if (!pillWrap) return;
    const r = pillWrap.getBoundingClientRect();
    draggingPill = true;
    pillDragOffsetX = e.clientX - r.left;
    pillDragOffsetY = e.clientY - r.top;
    pillPos = { left: r.left, top: r.top };
    closeMenu();
    positionPill();
  }

  function onPointerMove(e: PointerEvent): void {
    if (!e.isTrusted || !isHudActive()) return;

    if (draggingPill) {
      pillPos = {
        left: e.clientX - pillDragOffsetX,
        top: e.clientY - pillDragOffsetY,
      };
      positionPill();
      return;
    }

    if (draggingRegion && regionBox && regionDims) {
      dragCurX = e.clientX;
      dragCurY = e.clientY;
      const x = Math.min(dragStartX, dragCurX);
      const y = Math.min(dragStartY, dragCurY);
      const w = Math.abs(dragCurX - dragStartX);
      const h = Math.abs(dragCurY - dragStartY);
      regionBox.style.left = `${x}px`;
      regionBox.style.top = `${y}px`;
      regionBox.style.width = `${w}px`;
      regionBox.style.height = `${h}px`;
      regionDims.textContent = `${Math.round(w)}×${Math.round(h)}`;
      return;
    }

    if (activePinId !== null || isEffectiveInteract() || tool !== 'element') {
      hideHover();
      return;
    }

    if (isOwnEvent(e)) {
      hideHover();
      return;
    }

    const target = deepElementFromPoint(e.clientX, e.clientY);
    if (!target) {
      hideHover();
      return;
    }
    if (target !== hoveredEl) {
      hoveredEl = target;
      hoverNudgeStack = [];
    }
    renderHover(target);
  }

  function onPointerDown(e: PointerEvent): void {
    if (!e.isTrusted || !isHudActive()) return;
    if (e.button !== 0) return;

    if (isOwnEvent(e)) {
      // Close overflow menu if clicking inside HUD outside the menu/trigger button
      if (menuOpen && shadow) {
        const hit = shadow.elementFromPoint(e.clientX, e.clientY);
        if (!hit || (!hit.closest('.fd-menu') && !hit.closest('.fd-menu-trigger'))) {
          closeMenu();
        }
      }
      return;
    }

    if (menuOpen) closeMenu();

    if (activePinId !== null) {
      // Clicking outside the popover smart-closes (deletes untouched ghost pin or saves draft) without leaking click.
      e.preventDefault();
      e.stopImmediatePropagation();
      dismissPopoverSmart();
      return;
    }

    if (drawerOpen) {
      drawerOpen = false;
      renderDrawer();
    }

    if (isEffectiveInteract()) {
      return;
    }

    // Shift+Drag in Element mode OR normal drag in Region mode starts a Region capture directly!
    if ((tool === 'region' || (tool === 'element' && e.shiftKey)) && regionBox && regionDims) {
      e.preventDefault();
      e.stopImmediatePropagation();
      hideHover();
      draggingRegion = true;
      dragStartX = e.clientX;
      dragStartY = e.clientY;
      dragCurX = e.clientX;
      dragCurY = e.clientY;
      regionBox.style.left = `${dragStartX}px`;
      regionBox.style.top = `${dragStartY}px`;
      regionBox.style.width = '0px';
      regionBox.style.height = '0px';
      regionDims.textContent = '0×0';
      regionBox.classList.remove('fd-hidden');
      return;
    }

    if (tool === 'element') {
      e.preventDefault();
      e.stopImmediatePropagation();
    }
  }

  function onPointerUp(e: PointerEvent): void {
    if (!e.isTrusted) return;

    if (draggingPill) {
      draggingPill = false;
      return;
    }

    if (draggingRegion && regionBox) {
      draggingRegion = false;
      regionBox.classList.add('fd-hidden');
      e.preventDefault();
      e.stopImmediatePropagation();
      const x = Math.min(dragStartX, e.clientX);
      const y = Math.min(dragStartY, e.clientY);
      const width = Math.abs(e.clientX - dragStartX);
      const height = Math.abs(e.clientY - dragStartY);
      if (width >= 6 && height >= 6) {
        const rect: ViewportRect = {
          x: Math.round(x * 100) / 100,
          y: Math.round(y * 100) / 100,
          width: Math.round(width * 100) / 100,
          height: Math.round(height * 100) / 100,
        };
        const centerEl = deepElementFromPoint(x + width / 2, y + height / 2);
        const children = host ? collectRegionChildren(rect, host) : [];
        dropPin({
          kind: 'region',
          el: centerEl,
          clientX: x + width / 2,
          clientY: y + height / 2,
          rect,
          regionChildren: children,
        });
      }
      return;
    }

    if (isHudActive() && isEffectiveInteract() && !isOwnEvent(e)) {
      setTimeout(updateSelectionChip, 0);
    }
  }

  function onPointerCancel(): void {
    cancelActiveDrags();
  }

  function onClickCapture(e: MouseEvent): void {
    if (!e.isTrusted || !isHudActive()) return;
    if (isOwnEvent(e)) return;

    if (isEffectiveInteract()) {
      // Non-blocking setupSteps recording during Alt passthrough / Interact mode!
      const target = e.target instanceof Element ? e.target : deepElementFromPoint(e.clientX, e.clientY);
      if (target && target !== host) {
        const step: SetupStep = {
          action: 'click',
          selector: exactSelector(target),
          label: truncateText(
            (target as HTMLElement).innerText || target.getAttribute('aria-label') || target.tagName.toLowerCase(),
            48,
          ),
        };
        pendingSetupSteps.push(step);
        if (pendingSetupSteps.length > MAX_SETUP_STEPS) {
          pendingSetupSteps.shift();
        }
      }
      return;
    }

    if (activePinId !== null) {
      e.preventDefault();
      e.stopImmediatePropagation();
      return;
    }

    if (tool === 'element' && !e.shiftKey) {
      e.preventDefault();
      e.stopImmediatePropagation();
      const target = hoveredEl && hoveredEl.isConnected ? hoveredEl : deepElementFromPoint(e.clientX, e.clientY);
      if (!target) return;
      const rect = rectFromDom(target.getBoundingClientRect());
      dropPin({
        kind: 'element',
        el: target,
        clientX: e.clientX,
        clientY: e.clientY,
        rect,
      });
    } else if (tool === 'region' || e.shiftKey) {
      e.preventDefault();
      e.stopImmediatePropagation();
    }
  }

  function onMouseDownCapture(e: MouseEvent): void {
    if (!e.isTrusted || !isHudActive()) return;
    if (isOwnEvent(e)) return;
    if (isEffectiveInteract()) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  }

  function isTypingInAnyInput(e: KeyboardEvent): boolean {
    if (shadow?.activeElement === popTextarea) return true;
    const active = document.activeElement;
    if (!active || active === host) return false;
    const tag = active.tagName.toLowerCase();
    if (tag === 'input' || tag === 'textarea' || tag === 'select') return true;
    if ((active as HTMLElement).isContentEditable) return true;
    const t = e.target;
    if (t instanceof Element) {
      const tTag = t.tagName.toLowerCase();
      if (tTag === 'input' || tTag === 'textarea' || tTag === 'select') return true;
    }
    return false;
  }

  function onKeyDown(e: KeyboardEvent): void {
    if (!e.isTrusted) return;

    // Alt+Shift+A toggles HUD in Mode B (enable <-> idle).
    if (e.altKey && e.shiftKey && e.code === 'KeyA' && (mode === 'enable' || mode === 'idle')) {
      e.preventDefault();
      e.stopImmediatePropagation();
      const next: HudMode = mode === 'enable' ? 'idle' : 'enable';
      setMode(next, config.prompt);
      emit('hud_toggle', { active: next === 'enable' });
      return;
    }

    if (!isHudActive()) return;

    if (e.key === 'Alt') {
      if (!altHeld) {
        altHeld = true;
        hideHover();
        updatePillUi();
      }
      return;
    }

    // Cmd/Ctrl+Enter submits batch even when focused in textarea.
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
      e.preventDefault();
      e.stopImmediatePropagation();
      submitBatch();
      return;
    }

    const inTextarea = shadow?.activeElement === popTextarea;

    // Cmd/Ctrl+Z undoes last pin when not actively editing non-empty note text.
    if ((e.metaKey || e.ctrlKey) && !e.shiftKey && e.key.toLowerCase() === 'z') {
      if (!inTextarea || (popTextarea && popTextarea.value.length === 0)) {
        e.preventDefault();
        e.stopImmediatePropagation();
        undoLastPin();
        return;
      }
    }

    if (e.key === 'Escape') {
      if (menuOpen) {
        e.preventDefault();
        e.stopImmediatePropagation();
        closeMenu();
        return;
      }
      if (activePinId !== null) {
        e.preventDefault();
        e.stopImmediatePropagation();
        dismissPopoverSmart();
        return;
      }
      if (drawerOpen) {
        e.preventDefault();
        e.stopImmediatePropagation();
        drawerOpen = false;
        renderDrawer();
        return;
      }
      if (draggingRegion && regionBox) {
        draggingRegion = false;
        regionBox.classList.add('fd-hidden');
        e.preventDefault();
        e.stopImmediatePropagation();
        return;
      }
    }

    // Single-key tool/utility shortcuts when not typing in any input
    if (!e.metaKey && !e.ctrlKey && !e.altKey && !isTypingInAnyInput(e) && activePinId === null) {
      const k = e.key.toLowerCase();
      if (k === 'e') {
        e.preventDefault();
        e.stopImmediatePropagation();
        tool = 'element';
        updatePillUi();
        return;
      }
      if (k === 'r') {
        e.preventDefault();
        e.stopImmediatePropagation();
        tool = 'region';
        hideHover();
        updatePillUi();
        return;
      }
      if (k === 'i') {
        e.preventDefault();
        e.stopImmediatePropagation();
        tool = tool === 'interact' ? 'element' : 'interact';
        hideHover();
        updatePillUi();
        return;
      }
      if (k === 'h') {
        e.preventDefault();
        e.stopImmediatePropagation();
        togglePinsVisibility();
        return;
      }
      if (k === 'f') {
        e.preventDefault();
        e.stopImmediatePropagation();
        toggleFreezeAnimations();
        return;
      }
    }

    // Parent / child DOM nudging with ArrowUp / ArrowDown.
    if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      const dir = e.key === 'ArrowUp' ? 'up' : 'down';
      if (activePinId !== null && (!inTextarea || e.altKey)) {
        e.preventDefault();
        e.stopImmediatePropagation();
        nudgeActivePin(dir);
        return;
      }
      if (activePinId === null && hoveredEl && hoveredEl.isConnected && tool === 'element' && !isEffectiveInteract()) {
        e.preventDefault();
        e.stopImmediatePropagation();
        if (dir === 'up') {
          const parent = hoveredEl.parentElement;
          if (parent && parent !== document.documentElement && parent !== host) {
            hoverNudgeStack.push(hoveredEl);
            hoveredEl = parent;
            renderHover(hoveredEl);
          }
        } else {
          const child = hoverNudgeStack.pop() || hoveredEl.firstElementChild;
          if (child && child !== host) {
            hoveredEl = child;
            renderHover(hoveredEl);
          }
        }
        return;
      }
    }
  }

  function onKeyUp(e: KeyboardEvent): void {
    if (!e.isTrusted) return;
    if (e.key === 'Alt' && altHeld) {
      altHeld = false;
      updatePillUi();
    }
  }

  function onWindowBlur(): void {
    cancelActiveDrags();
  }

  function onSelectionChange(): void {
    if (!isHudActive()) return;
    updateSelectionChip();
  }

  // ---- Build Closed-Shadow DOM ----

  function buildShadowUi(container: ShadowRoot | HTMLElement): void {
    if (container instanceof ShadowRoot) {
      try {
        const sheet = new CSSStyleSheet();
        sheet.replaceSync(hudCss);
        container.adoptedStyleSheets = [sheet];
      } catch {
        const styleEl = document.createElement('style');
        styleEl.textContent = hudCss;
        container.appendChild(styleEl);
      }
    } else {
      const styleEl = document.createElement('style');
      styleEl.textContent = hudCss;
      container.appendChild(styleEl);
    }

    root = document.createElement('div');
    root.className = 'fd-root';
    applyTheme();

    hoverBox = document.createElement('div');
    hoverBox.className = 'fd-hover-box fd-hidden';

    haloBox = document.createElement('div');
    haloBox.className = 'fd-halo-box fd-hidden';

    hoverTip = document.createElement('div');
    hoverTip.className = 'fd-hover-tip fd-hidden';

    pinTooltip = document.createElement('div');
    pinTooltip.className = 'fd-pin-tooltip fd-hidden';

    regionBox = document.createElement('div');
    regionBox.className = 'fd-region-box fd-hidden';
    regionDims = document.createElement('div');
    regionDims.className = 'fd-region-dims';
    regionBox.appendChild(regionDims);

    selectionChip = document.createElement('button');
    selectionChip.type = 'button';
    selectionChip.className = 'fd-selection-chip fd-hidden';
    selectionChip.append(makeIcon('quote', 13), document.createTextNode('Pin selection'));
    selectionChip.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.preventDefault();
      e.stopPropagation();
      const sel = window.getSelection();
      if (!sel || sel.isCollapsed || sel.rangeCount === 0) {
        hideSelectionChip();
        return;
      }
      const selectedText = truncateText(sel.toString(), MAX_SELECTED_TEXT_LEN);
      const range = sel.getRangeAt(0);
      const rect = rectFromDom(range.getBoundingClientRect());
      const anchor = range.commonAncestorContainer;
      const el = anchor.nodeType === Node.ELEMENT_NODE ? (anchor as Element) : anchor.parentElement;
      hideSelectionChip();
      sel.removeAllRanges();
      dropPin({
        kind: 'text_selection',
        el,
        clientX: rect.x + rect.width / 2,
        clientY: rect.y + rect.height / 2,
        rect,
        selectedText,
      });
    });

    // ---- Smart Note Composer Popover ----
    popoverEl = document.createElement('div');
    popoverEl.className = 'fd-popover fd-hidden';

    const popHead = document.createElement('div');
    popHead.className = 'fd-pop-head';

    const popHeadLeft = document.createElement('div');
    popHeadLeft.className = 'fd-pop-head-left';

    popNumEl = document.createElement('span');
    popNumEl.className = 'fd-pop-num';

    popBreadcrumbsEl = document.createElement('div');
    popBreadcrumbsEl.className = 'fd-breadcrumbs';

    popHeadLeft.append(popNumEl, popBreadcrumbsEl);

    const popActions = document.createElement('div');
    popActions.className = 'fd-pop-actions';

    const btnNudgeUp = document.createElement('button');
    btnNudgeUp.type = 'button';
    btnNudgeUp.className = 'fd-btn fd-btn-icon';
    btnNudgeUp.title = 'Select parent element (Alt+↑)';
    btnNudgeUp.appendChild(makeIcon('chevronUp', 14));
    btnNudgeUp.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      nudgeActivePin('up');
    });

    const btnNudgeDown = document.createElement('button');
    btnNudgeDown.type = 'button';
    btnNudgeDown.className = 'fd-btn fd-btn-icon';
    btnNudgeDown.title = 'Select child element (Alt+↓)';
    btnNudgeDown.appendChild(makeIcon('chevronDown', 14));
    btnNudgeDown.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      nudgeActivePin('down');
    });

    const btnPopClose = document.createElement('button');
    btnPopClose.type = 'button';
    btnPopClose.className = 'fd-btn fd-btn-icon';
    btnPopClose.title = 'Close (Esc)';
    btnPopClose.appendChild(makeIcon('x', 14));
    btnPopClose.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      dismissPopoverSmart();
    });

    popActions.append(btnNudgeUp, btnNudgeDown, btnPopClose);
    popHead.append(popHeadLeft, popActions);

    // Non-clobbering Live Provenance Sub-line
    const popMeta = document.createElement('div');
    popMeta.className = 'fd-pop-meta';
    popDimsEl = document.createElement('span');
    popDimsEl.className = 'fd-pop-dims';
    popProvEl = document.createElement('span');
    popProvEl.className = 'fd-pop-prov fd-hidden';
    popMeta.append(popDimsEl, popProvEl);

    // 1-Line Computed Style Peek
    popStylePeekEl = document.createElement('div');
    popStylePeekEl.className = 'fd-style-peek fd-hidden';

    // Color-coded Intent Chips
    const intentsRow = document.createElement('div');
    intentsRow.className = 'fd-intents';
    popIntentBtns = INTENTS.map(intent => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'fd-intent';
      b.dataset.intent = intent;
      const dot = document.createElement('span');
      dot.className = 'fd-intent-dot';
      b.append(dot, document.createTextNode(INTENT_LABELS[intent]));
      b.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        if (!activePinId) return;
        const rec = pins.get(activePinId);
        if (!rec) return;
        activePinTouched = true;
        rec.payload.intent = intent;
        syncPopoverIntent(intent);
        renderPinBadgeContent(rec);
        renderDrawer();
        emitPinUpdated(rec);
      });
      intentsRow.appendChild(b);
      return b;
    });

    popTextarea = document.createElement('textarea');
    popTextarea.className = 'fd-textarea';
    popTextarea.placeholder = 'Describe the change… (↵ save, ⇧↵ newline)';
    popTextarea.addEventListener('input', () => {
      activePinTouched = true;
    });
    popTextarea.addEventListener('keydown', e => {
      if (!e.isTrusted) return;
      if (e.key === 'Enter' && !e.shiftKey && !e.metaKey && !e.ctrlKey) {
        e.preventDefault();
        e.stopPropagation();
        saveActivePopoverNote(true);
      } else if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        dismissPopoverSmart();
      }
    });

    const popFoot = document.createElement('div');
    popFoot.className = 'fd-pop-foot';

    const btnPopDelete = document.createElement('button');
    btnPopDelete.type = 'button';
    btnPopDelete.className = 'fd-btn fd-btn-icon fd-btn-danger';
    btnPopDelete.title = 'Delete pin';
    btnPopDelete.appendChild(makeIcon('trash', 14));
    btnPopDelete.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      if (activePinId) deletePin(activePinId);
    });

    const popBtns = document.createElement('div');
    popBtns.className = 'fd-pop-btns';

    btnPopSave = document.createElement('button');
    btnPopSave.type = 'button';
    btnPopSave.className = 'fd-btn fd-btn-secondary';
    btnPopSave.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      saveActivePopoverNote(true);
    });

    btnPopSendNow = document.createElement('button');
    btnPopSendNow.type = 'button';
    btnPopSendNow.className = 'fd-btn fd-btn-primary';
    btnPopSendNow.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      submitBatch();
    });

    popBtns.append(btnPopSave, btnPopSendNow);
    popFoot.append(btnPopDelete, popBtns);
    popoverEl.append(popHead, popMeta, popStylePeekEl, intentsRow, popTextarea, popFoot);

    root.append(hoverBox, haloBox, hoverTip, pinTooltip, regionBox, selectionChip, popoverEl);

    if (isTopFrame) {
      // ---- Floating Dock Pill ----
      pillWrap = document.createElement('div');
      pillWrap.className = 'fd-pill-wrap';

      promptBanner = document.createElement('div');
      promptBanner.className = 'fd-prompt-banner fd-hidden';

      const pill = document.createElement('div');
      pill.className = 'fd-pill';

      const handle = document.createElement('div');
      handle.className = 'fd-drag-handle';
      handle.title = 'Drag toolbar';
      handle.appendChild(makeIcon('grip', 14));
      handle.addEventListener('pointerdown', e => {
        if (!e.isTrusted || e.button !== 0) return;
        e.preventDefault();
        e.stopPropagation();
        startPillDrag(e);
      });

      statusBtn = document.createElement('button');
      statusBtn.type = 'button';
      statusBtn.className = 'fd-status-btn';
      statusBtn.title = 'Toggle pins review drawer';
      statusDotEl = document.createElement('span');
      statusDotEl.className = 'fd-status-dot';
      statusDotEl.dataset.state = 'ready';
      statusTextEl = document.createElement('span');
      statusTextEl.textContent = 'Ready';
      statusChevEl = makeIcon('chevronUp', 12, 'fd-chev');
      statusBtn.append(statusDotEl, statusTextEl, statusChevEl);
      statusBtn.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        closeMenu();
        if (!drawerOpen) {
          drawerTab = pinOrder.length > 0 || sentBatches.length === 0 ? 'drafts' : 'sent';
        }
        drawerOpen = !drawerOpen;
        renderDrawer();
      });

      const sep1 = document.createElement('span');
      sep1.className = 'fd-sep';

      const seg = document.createElement('div');
      seg.className = 'fd-seg';

      const makeToolBtn = (
        icon: IconName,
        label: string,
        keyHint: string,
        title: string,
        onClick: () => void,
      ): HTMLButtonElement => {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = 'fd-btn';
        b.title = title;
        const lbl = document.createElement('span');
        lbl.className = 'fd-tool-label';
        lbl.textContent = label;
        const kbd = document.createElement('span');
        kbd.className = 'fd-kbd fd-kbd-hide-sm';
        kbd.textContent = keyHint;
        b.append(makeIcon(icon, 14), lbl, kbd);
        b.addEventListener('click', e => {
          if (!e.isTrusted) return;
          e.stopPropagation();
          onClick();
        });
        return b;
      };

      btnElem = makeToolBtn(
        'crosshair',
        'Element',
        'E',
        'Select element (E) · Shift+Drag for region',
        () => {
          tool = 'element';
          updatePillUi();
        },
      );

      btnRegion = makeToolBtn('region', 'Region', 'R', 'Capture region (R)', () => {
        tool = 'region';
        hideHover();
        updatePillUi();
      });

      btnInteract = makeToolBtn(
        'hand',
        'Interact',
        'I',
        'Interact with page (I or hold Alt)',
        () => {
          tool = tool === 'interact' ? 'element' : 'interact';
          hideHover();
          updatePillUi();
        },
      );

      seg.append(btnElem, btnRegion, btnInteract);

      const sep2 = document.createElement('span');
      sep2.className = 'fd-sep';

      btnEye = document.createElement('button');
      btnEye.type = 'button';
      btnEye.className = 'fd-btn fd-btn-icon';
      btnEye.title = 'Hide pins (H)';
      btnEye.appendChild(makeIcon('eye', 14));
      btnEye.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        togglePinsVisibility();
      });

      btnFreeze = document.createElement('button');
      btnFreeze.type = 'button';
      btnFreeze.className = 'fd-btn fd-btn-icon';
      btnFreeze.title = 'Freeze CSS & Web Animations (F)';
      btnFreeze.appendChild(makeIcon('snowflake', 14));
      btnFreeze.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        toggleFreezeAnimations();
      });

      btnMenu = document.createElement('button');
      btnMenu.type = 'button';
      btnMenu.className = 'fd-btn fd-btn-icon fd-menu-trigger';
      btnMenu.title = 'More options';
      btnMenu.appendChild(makeIcon('ellipsis', 14));
      btnMenu.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        menuOpen = !menuOpen;
        if (menuEl) {
          menuEl.classList.toggle('fd-hidden', !menuOpen);
          if (menuOpen) {
            updateMenuUi();
            positionMenu();
          }
        }
      });

      const sep3 = document.createElement('span');
      sep3.className = 'fd-sep';

      btnSubmit = document.createElement('button');
      btnSubmit.type = 'button';
      btnSubmit.className = 'fd-btn fd-btn-primary';
      btnSubmit.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        submitBatch();
      });

      pill.append(handle, statusBtn, sep1, seg, sep2, btnEye, btnFreeze, btnMenu, sep3, btnSubmit);
      pillWrap.append(promptBanner, pill);

      // ---- Overflow Menu ----
      menuEl = document.createElement('div');
      menuEl.className = 'fd-menu fd-hidden';

      const makeMenuItem = (
        icon: IconName,
        labelText: string,
        onClick: () => void,
        opts?: { danger?: boolean; withMeta?: boolean },
      ): { btn: HTMLButtonElement; labelSpan: HTMLSpanElement; metaSpan?: HTMLSpanElement } => {
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = opts?.danger ? 'fd-menu-item fd-menu-danger' : 'fd-menu-item';
        const left = document.createElement('span');
        left.className = 'fd-menu-item-left';
        const labelSpan = document.createElement('span');
        labelSpan.textContent = labelText;
        left.append(makeIcon(icon, 14), labelSpan);
        btn.appendChild(left);
        let metaSpan: HTMLSpanElement | undefined;
        if (opts?.withMeta) {
          metaSpan = document.createElement('span');
          metaSpan.className = 'fd-menu-item-meta';
          btn.appendChild(metaSpan);
        }
        btn.addEventListener('click', e => {
          if (!e.isTrusted) return;
          e.stopPropagation();
          onClick();
        });
        return { btn, labelSpan, metaSpan };
      };

      const mCopy = makeMenuItem('copy', 'Copy Markdown', () => {
        closeMenu();
        void copyMarkdown();
      });
      menuCopyBtn = mCopy.btn;

      const mClear = makeMenuItem(
        'trash',
        'Clear drafts',
        () => {
          closeMenu();
          clearDraftPins();
          showToast('Cleared draft pins');
        },
        { danger: true },
      );
      menuClearBtn = mClear.btn;

      const mSent = makeMenuItem(
        'eye',
        'Sent pins',
        () => {
          showSentPins = !showSentPins;
          for (const batch of sentBatches) {
            for (const sp of batch.pins) positionSentPinElements(sp);
          }
          updateMenuUi();
          renderDrawer();
        },
        { withMeta: true },
      );
      menuSentBtn = mSent.btn;
      menuSentMeta = mSent.metaSpan ?? null;

      const mTheme = makeMenuItem(
        'theme',
        'Theme',
        () => {
          themePref = themePref === 'auto' ? 'dark' : themePref === 'dark' ? 'light' : 'auto';
          applyTheme();
          updateMenuUi();
        },
        { withMeta: true },
      );
      menuThemeBtn = mTheme.btn;
      menuThemeMeta = mTheme.metaSpan ?? null;

      const menuSep = document.createElement('div');
      menuSep.className = 'fd-menu-sep';

      const mClose = makeMenuItem('x', 'Minimize HUD', () => {
        closeMenu();
        if (mode === 'collect') {
          closePopover();
          emit('batch_cancel', { mode });
        } else {
          setMode('idle', config.prompt);
          emit('hud_toggle', { active: false });
        }
      });
      menuCloseBtn = mClose.btn;
      menuCloseLabel = mClose.labelSpan;

      menuEl.append(menuCopyBtn, menuClearBtn, menuSentBtn, menuThemeBtn, menuSep, menuCloseBtn);

      // ---- Expandable Pins Review Drawer ----
      drawerEl = document.createElement('div');
      drawerEl.className = 'fd-drawer fd-hidden';

      const drawerHead = document.createElement('div');
      drawerHead.className = 'fd-drawer-head';

      const tabs = document.createElement('div');
      tabs.className = 'fd-tabs';

      tabDraftsBtn = document.createElement('button');
      tabDraftsBtn.type = 'button';
      tabDraftsBtn.className = 'fd-tab fd-tab-active';
      tabDraftsBtn.textContent = 'Drafts (0)';
      tabDraftsBtn.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        drawerTab = 'drafts';
        renderDrawer();
      });

      tabSentBtn = document.createElement('button');
      tabSentBtn.type = 'button';
      tabSentBtn.className = 'fd-tab';
      tabSentBtn.textContent = 'Sent (0)';
      tabSentBtn.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        drawerTab = 'sent';
        renderDrawer();
      });

      tabs.append(tabDraftsBtn, tabSentBtn);

      const headRight = document.createElement('div');
      headRight.className = 'fd-drawer-head-right';

      offscreenPillEl = document.createElement('span');
      offscreenPillEl.className = 'fd-offscreen-pill fd-hidden';

      const btnDrawerClose = document.createElement('button');
      btnDrawerClose.type = 'button';
      btnDrawerClose.className = 'fd-btn fd-btn-icon';
      btnDrawerClose.title = 'Close drawer (Esc)';
      btnDrawerClose.appendChild(makeIcon('x', 14));
      btnDrawerClose.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        drawerOpen = false;
        renderDrawer();
      });

      headRight.append(offscreenPillEl, btnDrawerClose);
      drawerHead.append(tabs, headRight);

      drawerBodyEl = document.createElement('div');
      drawerBodyEl.className = 'fd-drawer-body';

      drawerFootEl = document.createElement('div');
      drawerFootEl.className = 'fd-drawer-foot';

      const footLeft = document.createElement('div');
      footLeft.className = 'fd-drawer-foot-left';

      drawerClearBtn = document.createElement('button');
      drawerClearBtn.type = 'button';
      drawerClearBtn.className = 'fd-btn fd-btn-danger';
      drawerClearBtn.textContent = 'Clear all';
      drawerClearBtn.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        clearDraftPins();
        showToast('Cleared draft pins');
      });

      drawerCopyBtn = document.createElement('button');
      drawerCopyBtn.type = 'button';
      drawerCopyBtn.className = 'fd-btn';
      drawerCopyBtn.append(makeIcon('copy', 12), document.createTextNode('Copy MD'));
      drawerCopyBtn.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        void copyMarkdown();
      });

      footLeft.append(drawerClearBtn, drawerCopyBtn);

      drawerSendBtn = document.createElement('button');
      drawerSendBtn.type = 'button';
      drawerSendBtn.className = 'fd-btn fd-btn-primary';
      drawerSendBtn.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        submitBatch();
      });

      drawerFootEl.append(footLeft, drawerSendBtn);
      drawerEl.append(drawerHead, drawerBodyEl, drawerFootEl);

      toastEl = document.createElement('div');
      toastEl.className = 'fd-toast';

      root.append(pillWrap, menuEl, drawerEl, toastEl);
    }

    container.appendChild(root);
  }

  function attachHostBubbleBlockers(el: HTMLElement): void {
    const bubbleEvents = [
      'pointerdown',
      'mousedown',
      'mouseup',
      'click',
      'dblclick',
      'focusin',
      'focusout',
      'keydown',
      'keyup',
      'keypress',
    ];
    for (const evt of bubbleEvents) {
      el.addEventListener(evt, e => {
        e.stopPropagation();
      });
    }
  }

  function startTamperObservers(): void {
    docObserver?.disconnect();
    hostObserver?.disconnect();
    if (!document.documentElement || !host) return;

    docObserver = new MutationObserver(() => {
      if (internalMutating || destroyed || !host) return;
      if (!host.isConnected && document.documentElement) {
        tampered = true;
        const now = Date.now();
        if (now - lastTamperEmitAt >= 2000) {
          lastTamperEmitAt = now;
          emit('tamper_detected', { reason: 'host_removed' });
        }
        if (!canAttemptRepair()) return;
        withInternalMutation(() => {
          document.documentElement.appendChild(host!);
        });
        applyHostStyles(host);
        promotePopover();
        emit('hud_mounted', { tagName: config.tagName, isTopFrame });
      }
    });
    docObserver.observe(document.documentElement, { childList: true });

    hostObserver = new MutationObserver(() => {
      if (internalMutating || destroyed || !host) return;
      const attrsTampered =
        host.getAttribute('popover') !== 'manual' ||
        host.getAttribute('aria-hidden') !== 'true' ||
        host.getAttribute('data-fd-internal') !== '1' ||
        host.hasAttribute('hidden');
      const expectedHidden = captureHidden || !isHudActive();
      const styleTampered = expectedHidden
        ? host.style.getPropertyValue('display') !== 'none'
        : host.style.getPropertyValue('display') === 'none' ||
          host.style.getPropertyValue('visibility') === 'hidden';
      if (!attrsTampered && !styleTampered) return;

      const now = Date.now();
      tampered = true;
      if (now - lastTamperEmitAt >= 2000) {
        lastTamperEmitAt = now;
        emit('tamper_detected', { reason: 'host_attr_mutated' });
      }
      if (!canAttemptRepair()) return;
      applyHostStyles(host);
      promotePopover();
    });
    hostObserver.observe(host, {
      attributes: true,
      attributeFilter: ['style', 'hidden', 'popover', 'aria-hidden', 'data-fd-internal'],
    });
  }

  function mountHost(): void {
    if (destroyed || !document.documentElement) return;
    if (host && host.isConnected) return;

    const el = document.createElement(config.tagName);
    host = el;
    applyHostStyles(el);
    attachHostBubbleBlockers(el);

    let container: ShadowRoot | HTMLElement;
    try {
      shadow = el.attachShadow({ mode: 'closed' });
      container = shadow;
    } catch {
      shadow = null;
      const fallback = document.createElement('div');
      el.appendChild(fallback);
      container = fallback;
    }

    buildShadowUi(container);

    withInternalMutation(() => {
      document.documentElement.appendChild(el);
    });

    promotePopover();
    startTamperObservers();
    updatePillUi();

    if (typeof ResizeObserver !== 'undefined') {
      resizeObserver?.disconnect();
      resizeObserver = new ResizeObserver(() => scheduleReposition());
      resizeObserver.observe(document.documentElement);
    }

    emit('hud_mounted', { tagName: config.tagName, isTopFrame });
  }

  function attachGlobalListeners(): void {
    document.addEventListener('toggle', onDocumentToggle, true);
    document.addEventListener('selectionchange', onSelectionChange, true);

    const shieldEvents = [
      'focusin',
      'focusout',
      'blur',
      'pointerdown',
      'mousedown',
      'mouseleave',
      'mouseout',
      'pointerout',
    ];
    for (const evt of shieldEvents) {
      window.addEventListener(evt, onFocusShield, true);
    }

    window.addEventListener('pointermove', onPointerMove, true);
    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('pointerup', onPointerUp, true);
    window.addEventListener('pointercancel', onPointerCancel, true);
    window.addEventListener('mousedown', onMouseDownCapture, true);
    window.addEventListener('click', onClickCapture, true);
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('keyup', onKeyUp, true);
    window.addEventListener('blur', onWindowBlur, true);
    window.addEventListener('scroll', scheduleReposition, { capture: true, passive: true });
    window.addEventListener('resize', scheduleReposition, { passive: true });
  }

  function detachGlobalListeners(): void {
    document.removeEventListener('toggle', onDocumentToggle, true);
    document.removeEventListener('selectionchange', onSelectionChange, true);

    const shieldEvents = [
      'focusin',
      'focusout',
      'blur',
      'pointerdown',
      'mousedown',
      'mouseleave',
      'mouseout',
      'pointerout',
    ];
    for (const evt of shieldEvents) {
      window.removeEventListener(evt, onFocusShield, true);
    }

    window.removeEventListener('pointermove', onPointerMove, true);
    window.removeEventListener('pointerdown', onPointerDown, true);
    window.removeEventListener('pointerup', onPointerUp, true);
    window.removeEventListener('pointercancel', onPointerCancel, true);
    window.removeEventListener('mousedown', onMouseDownCapture, true);
    window.removeEventListener('click', onClickCapture, true);
    window.removeEventListener('keydown', onKeyDown, true);
    window.removeEventListener('keyup', onKeyUp, true);
    window.removeEventListener('blur', onWindowBlur, true);
    window.removeEventListener('scroll', scheduleReposition, true);
    window.removeEventListener('resize', scheduleReposition);
  }

  function setMode(nextMode: HudMode, prompt?: string): void {
    mode = nextMode;
    config.mode = nextMode;
    if (prompt !== undefined) config.prompt = prompt;
    if (!isHudActive()) {
      hideHover();
      hideHalo();
      hidePinTooltip();
      hideSelectionChip();
      closeMenu();
      drawerOpen = false;
      closePopover();
    }
    if (host) {
      applyHostStyles(host);
      if (isHudActive() && !captureHidden) {
        promotePopover();
      }
    }
    updatePillUi();
  }

  function setCaptureHidden(hidden: boolean): void {
    captureHidden = hidden;
    if (host) {
      applyHostStyles(host);
      if (!hidden && isHudActive()) {
        promotePopover();
      }
      // Flush style synchronously so Chromium paints the clean frame before Page.captureScreenshot.
      void host.offsetWidth;
    }
  }

  function updatePinPreview(pinId: string, label: string): void {
    const rec = pins.get(pinId);
    if (rec) {
      rec.previewLabel = label;
      // Non-clobbering: keep dimensions intact and show provenance chip alongside!
      if (activePinId === pinId) {
        renderPopoverMetaAndStyle(rec);
        positionPopover(rec.payload.rect);
      }
      if (drawerOpen) renderDrawer();
      return;
    }
    for (const batch of sentBatches) {
      const sp = batch.pins.find(p => p.payload.pinId === pinId);
      if (sp) {
        sp.previewLabel = label;
        if (drawerOpen) renderDrawer();
        return;
      }
    }
  }

  function destroy(): void {
    if (destroyed) return;
    destroyed = true;
    if (rafId !== null) {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
    if (toastTimer !== null) {
      clearTimeout(toastTimer);
      toastTimer = null;
    }
    if (animationsFrozen) {
      toggleFreezeAnimations();
    }
    detachGlobalListeners();
    docObserver?.disconnect();
    hostObserver?.disconnect();
    resizeObserver?.disconnect();
    mountWaitObserver?.disconnect();
    pinTargets.clear();
    pins.clear();
    pinOrder.length = 0;
    sentBatches.length = 0;
    if (host) {
      withInternalMutation(() => {
        host!.remove();
      });
      host = null;
    }
    shadow = null;
    root = null;
  }

  attachGlobalListeners();

  if (document.documentElement) {
    mountHost();
  } else {
    mountWaitObserver = new MutationObserver(() => {
      if (document.documentElement) {
        mountWaitObserver?.disconnect();
        mountWaitObserver = null;
        mountHost();
      }
    });
    mountWaitObserver.observe(document, { childList: true });
    document.addEventListener(
      'DOMContentLoaded',
      () => {
        if (!host && document.documentElement) mountHost();
      },
      { once: true },
    );
  }

  return {
    reconfigure(next: Partial<AnnotateConfig>) {
      if (next.nonce) config.nonce = next.nonce;
      if (next.prompt !== undefined) config.prompt = next.prompt;
      if (next.mode) setMode(next.mode, next.prompt);
      else updatePillUi();
    },
    setMode,
    setCaptureHidden,
    showToast,
    setAgentStatus,
    takePinTarget(pinId: string): Element | null {
      return pinTargets.get(pinId) ?? null;
    },
    updatePinPreview,
    getHostElement(): Element | null {
      return host;
    },
    destroy,
  };
}
