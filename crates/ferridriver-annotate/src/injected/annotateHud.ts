import hudCss from './annotateHud.css?inline';
import { createEditPanel, LiveEdits, type EditPanel, type PinEdit } from './annotateEdits';
import { createFlowCard, keptSteps, stepCount, type FlowCard, type FlowView } from './annotateFlow';
import { createThread, type PinMessage, type PinStatus, type ThreadView } from './annotateThread';

export type HudMode = 'collect' | 'enable' | 'idle';
export type AnnotationKind = 'element' | 'region' | 'text_selection' | 'flow';
export type AnnotationIntent = 'fix' | 'layout' | 'copy' | 'bug' | 'question';

export interface AnnotateConfig {
  tagName: string;
  nonce: string;
  mode: HudMode;
  prompt?: string;
  /** Explain the basics once. */
  showHint?: boolean;
  /** When this HUD was started, the same for every document it mounts in. */
  since?: number;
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
  /** Scroll position when `rect` was measured. */
  scrollX: number;
  scrollY: number;
  pageUrl?: string;
  /** Elements the note is about besides the first. */
  relatedCount: number;
  /** Freehand strokes in viewport pixels. */
  strokes: [number, number][][];
}

export type PinVerifyState =
  | 'verified'
  | 'unchanged'
  | 'incomplete'
  | 'regressed'
  | 'removed'
  | 'ambiguous'
  | 'other_page';

export interface AgentStatusPayload {
  state: 'sent' | 'verified' | 'regressed' | 'error';
  summary?: string;
}

/** A sent pin as ferridriver describes it. */
export interface SentPinView {
  pinId: string;
  number: number;
  kind: AnnotationKind;
  intent: AnnotationIntent;
  note: string;
  flow?: FlowView;
  tag: string;
  rect: ViewportRect;
  exactSelector?: string;
  framePath?: string[];
  previewLabel?: string;
  author?: { name: string };
  pageUrl?: string;
  status: PinStatus;
  verified?: PinVerifyState;
  verifiedDetail?: string;
  thread?: PinMessage[];
}

export interface SentBatchView {
  id: string;
  state: 'pending' | 'acknowledged' | 'verified' | 'dismissed';
  url: string;
  createdAtMs: number;
  pins: SentPinView[];
}

/** Everything ferridriver knows about the page's pins. */
export interface HudState {
  staged: StagedPin[];
  sent: SentBatchView[];
  frozen: boolean;
  /** Steps of the flow being recorded, if one is. */
  recording?: number | null;
}

/** A pin staged on the page, from any frame, earlier document, or remote surface. */
export interface StagedPin {
  pinId: string;
  number: number;
  intent: AnnotationIntent;
  note: string;
  tag: string;
  exactSelector?: string;
  previewLabel?: string;
  pageUrl?: string;
  author?: { name: string };
  kind: AnnotationKind;
  rect: ViewportRect;
  framePath?: string[];
  relatedSelectors?: string[];
  flow?: FlowView;
  strokes?: [number, number][][];
  edits?: PinEdit[];
}

export interface AnnotateControllerApi {
  reconfigure(config: Partial<AnnotateConfig>): void;
  setMode(mode: HudMode, prompt?: string): void;
  setCaptureHidden(hidden: boolean): void;
  yieldInput(ms: number): void;
  isYielding(): boolean;
  showToast(message: string): void;
  setAgentStatus(status: AgentStatusPayload): void;
  setTool(tool: ToolMode): void;
  sync(state: HudState): void;
  takePinTarget(pinId: string, index?: number): Element | null;
  getHostElement(): Element | null;
  destroy(): void;
}

declare global {
  // Isolated-world CDP binding injected via Runtime.addBinding.
  // Never exposed to Main World.
  var __fdTell: ((payload: string) => void) | undefined;
  var __fdAnnotateConfig: AnnotateConfig | undefined;
  var __fdAnnotateCtrl: AnnotateControllerApi | undefined;
}

type ToolMode = 'element' | 'region' | 'draw' | 'interact';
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

/** Where a pin is drawn. `payload.rect` stays what it was when the pin was dropped. */
interface PinPlacement {
  payload: PinPayload;
  elRef?: WeakRefLike<Element>;
  rect: ViewportRect;
  /** Offset of a region or text pin from its anchor element. */
  anchorOffset?: { x: number; y: number };
  lookedUpAt: number;
}

interface PinRecord extends PinPlacement {
  /** The note last saved here, until ferridriver is seen to have it. */
  awaitedNote?: string;
  badgeEl: HTMLButtonElement;
  highlightEl: HTMLDivElement;
  previewLabel?: string;
  nudgeStack: Element[];
  offscreen: boolean;
  /** Seen in the page-wide staged list, so its absence there means it was removed. */
  staged: boolean;
  /** Further elements the note is about, each with its outline. */
  related: { el: WeakRefLike<Element>; box: HTMLDivElement }[];
  edits?: LiveEdits;
}

interface SentPinRecord extends PinPlacement {
  badgeEl?: HTMLButtonElement;
  highlightEl?: HTMLDivElement;
  previewLabel?: string;
  /** What ferridriver says about it. Missing until the batch arrived there. */
  view?: SentPinView;
  edits?: LiveEdits;
  offscreen: boolean;
}

const INTENTS: readonly AnnotationIntent[] = ['fix', 'layout', 'copy', 'bug', 'question'];
const INTENT_LABELS: Record<AnnotationIntent, string> = {
  fix: 'Fix',
  layout: 'Layout',
  copy: 'Copy',
  bug: 'Bug',
  question: 'Question',
};

const VERDICTS: Record<PinVerifyState, string> = {
  verified: 'Checked',
  unchanged: 'Nothing changed',
  incomplete: 'Only partly done',
  regressed: 'Regressed',
  removed: 'No longer on the page',
  ambiguous: 'Cannot tell which element it is',
  other_page: 'On another page, not checked',
};

/** Matches MAX_STAGED_PINS in hub/mod.rs. */
const MAX_PINS = 64;
const RELOOKUP_INTERVAL_MS = 500;
const OWN_TAG = /^x-fd-[0-9a-f]{12}$/i;
const MAX_SETUP_STEPS = 3;
const MAX_TEXT_LEN = 300;
const MAX_OUTER_HTML_LEN = 800;
const MAX_SELECTED_TEXT_LEN = 500;
const MAX_REGION_CHILDREN = 12;
const MAX_RELATED = 11;
const MAX_STROKES = 40;
const MAX_STROKE_POINTS = 400;
/** A drawing is finished when no stroke follows for this long. */
const DRAW_PAUSE_MS = 900;
const MAX_REPAIRS_PER_SEC = 5;

/** What the page must not hear about while it is frozen. */
const FROZEN_EVENTS = [
  'pointerover', 'pointerout', 'pointerenter', 'pointerleave', 'pointermove',
  'mouseover', 'mouseout', 'mouseenter', 'mouseleave', 'mousemove',
  'focusin', 'focusout', 'focus', 'blur',
] as const;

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
const RECORD_SHORTCUT = IS_MAC ? '⌥⇧S' : 'Alt+Shift+S';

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
  | 'pencil'
  | 'help'
  | 'theme'
  | 'quote'
  | 'record';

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
  pencil: [
    ['path', { d: 'M17 3a2.8 2.8 0 1 1 4 4L7.5 20.500 2 22l1.500-5.500Z' }],
    ['path', { d: 'm15 5 4 4' }],
  ],
  help: [
    ['circle', { cx: '12', cy: '12', r: '9' }],
    ['path', { d: 'M9.500 9a2.500 2.500 0 0 1 4.900.800c0 1.700-2.400 2.200-2.400 3.700' }],
    ['circle', { cx: '12', cy: '17', r: '0.800', fill: 'currentColor', stroke: 'none' }],
  ],
  theme: [
    ['circle', { cx: '12', cy: '12', r: '9' }],
    ['path', { d: 'M12 3v18' }],
    ['path', { d: 'M12 8a4 4 0 0 1 0 8', fill: 'currentColor', stroke: 'none' }],
  ],
  record: [['circle', { cx: '12', cy: '12', r: '6', fill: 'currentColor' }]],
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

/** Write text only when it differs, so that an update without news touches nothing. */
function setText(el: Element | null, text: string): void {
  if (el && el.textContent !== text) el.textContent = text;
}

const paintedKeys = new WeakMap<Element, string>();

/** Rebuild the children of `el` only when `key` says they would come out different. */
function repaint(el: Element | null, key: string, build: () => (Node | string)[]): void {
  if (!el || paintedKeys.get(el) === key) return;
  paintedKeys.set(el, key);
  el.replaceChildren(...build());
}

function kbd(text: string): HTMLSpanElement {
  const el = document.createElement('span');
  el.className = 'fd-kbd';
  el.textContent = text;
  return el;
}

function escapeCssIdent(value: string): string {
  if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
    return CSS.escape(value);
  }
  return value.replace(/([^\w-])/g, '\\$1');
}

function escapeCssAttr(value: string): string {
  return value.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
}

/** Replace lone surrogates: the receiving JSON parser rejects the whole message for one. */
function wellFormed(text: string): string {
  return text.replace(/[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/g, '\uFFFD');
}

function truncateText(text: string | null | undefined, max: number): string | undefined {
  if (!text) return undefined;
  const cleaned = text.replace(/\s+/g, ' ').trim();
  if (!cleaned) return undefined;
  if (cleaned.length <= max) return cleaned;
  return wellFormed(cleaned.slice(0, max - 1)) + '…';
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

/** Find the element `exactSelector` described, if it still names exactly one. */
function findBySelector(selector: string, tag?: string): Element | null {
  let root: Document | ShadowRoot = document;
  let found: Element | null = null;
  for (const part of selector.split(' >> ')) {
    if (found) {
      if (!found.shadowRoot) return null;
      root = found.shadowRoot;
    }
    let matches: NodeListOf<Element>;
    try {
      matches = root.querySelectorAll(part);
    } catch {
      return null;
    }
    if (matches.length !== 1) return null;
    found = matches[0];
  }
  return found && (!tag || found.tagName.toLowerCase() === tag) ? found : null;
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
    if (disp === 'flex' || disp === 'inline-flex' || disp === 'grid' || disp === 'inline-grid') {
      parts.push(disp);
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
  let frozen = false;
  let pinsVisible = true;
  let showSentPins = true;
  let captureHidden = false;
  /** Another HUD on this page is being kept out of a picture, and so must this one be. */
  let rivalCapturing = false;
  /** The pin whose picture is about to be taken. What shows it waits, so as not to be in it. */
  let awaitingPicture: { rect: ViewportRect; timer: ReturnType<typeof setTimeout> } | null = null;
  let tampered = false;
  let destroyed = false;
  let internalMutating = false;
  // Frames and successive documents number their pins independently, and all of them
  // meet in one staging buffer.
  const pinIdPrefix = `pin_${crypto.getRandomValues(new Uint32Array(1))[0].toString(36)}`;
  let nextPinSeq = 1;
  let suspended = false;
  /** Which of two HUDs on one page is the newer. */
  const mountedAt = config.since ?? Date.now();
  let swallowClick = false;
  let yieldTimer: ReturnType<typeof setTimeout> | null = null;
  let stagedPins: StagedPin[] = [];

  let drawerOpen = false;
  let drawerTab: DrawerTab = 'drafts';
  let menuOpen = false;
  let sendFailed = false;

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
  /** The agent's request the person has answered with a pin, and need not read again. */
  let followedPrompt: string | undefined;
  let statusBtn: HTMLButtonElement | null = null;
  let statusDotEl: HTMLSpanElement | null = null;
  let statusTextEl: HTMLSpanElement | null = null;
  let statusChevEl: SVGSVGElement | null = null;
  let btnElem: HTMLButtonElement | null = null;
  let btnRegion: HTMLButtonElement | null = null;
  let btnInteract: HTMLButtonElement | null = null;
  let btnEye: HTMLButtonElement | null = null;
  let btnFreeze: HTMLButtonElement | null = null;
  let btnRecord: HTMLButtonElement | null = null;
  let flowCard: FlowCard | null = null;
  /** Steps recorded so far, while a flow is. */
  let recording: number | null = null;
  /** The flow this HUD asked for is to be opened when it comes. */
  let awaitsFlow = false;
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
  let popoverSizes: ResizeObserver | null = null;
  /** Where the composer belongs. It may be shown closer in, to stay on the screen. */
  let popPlace: { left: number; top: number } | null = null;
  let popTargetRect: ViewportRect | null = null;
  let popDragOffset: { x: number; y: number } | null = null;
  let popDragged = false;
  let pageScrolled = false;
  let popNumEl: HTMLSpanElement | null = null;
  let popBreadcrumbsEl: HTMLDivElement | null = null;
  let popDimsEl: HTMLSpanElement | null = null;
  let popProvEl: HTMLSpanElement | null = null;
  let popWarnEl: HTMLSpanElement | null = null;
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

  const pins = new Map<string, PinRecord>();
  const pinOrder: string[] = [];
  /** Sent pins drawn or listed here, by id. */
  const sentPins = new Map<string, SentPinRecord>();
  let sentBatches: SentBatchView[] = [];
  /** Pins of a batch on its way. */
  let sending: SentPinRecord[] = [];
  /** Pins that left the drafts here, before ferridriver caught up. */
  const gone = new Set<string>();
  let editPanel: EditPanel | null = null;
  let relatedChip: HTMLButtonElement | null = null;
  let drawLayer: SVGSVGElement | null = null;
  let drawing: [number, number][][] = [];
  let drawingStroke = false;
  let drawTimer: ReturnType<typeof setTimeout> | null = null;
  let hintEl: HTMLDivElement | null = null;
  let liveRegion: HTMLDivElement | null = null;
  let helpEl: HTMLDivElement | null = null;
  let btnDraw: HTMLButtonElement | null = null;
  // Bounded FIFO map (max 64 entries) for Rust fallback DOM resolution.
  const pinTargets = new Map<string, Element[]>();
  const pendingSetupSteps: SetupStep[] = [];

  let docObserver: MutationObserver | null = null;
  let hostObserver: MutationObserver | null = null;
  let rivalObserver: MutationObserver | null = null;
  let repositionTimer: ReturnType<typeof setInterval> | null = null;
  let resizeObserver: ResizeObserver | null = null;
  let mountWaitObserver: MutationObserver | null = null;
  let rafId: number | null = null;
  let lastTamperEmitAt = 0;
  const repairTimestamps: number[] = [];

  function emit(type: string, data: Record<string, unknown> = {}): boolean {
    const fn = globalThis.__fdTell;
    if (typeof fn !== 'function') return false;
    try {
      fn(
        `annotate:${JSON.stringify({ nonce: config.nonce, type, tampered, ...data }, (_key, value) =>
          typeof value === 'string' ? wellFormed(value) : value,
        )}`,
      );
      return true;
    } catch {
      // Binding channel unavailable during teardown/navigation.
      return false;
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
    return !suspended && (mode === 'collect' || mode === 'enable');
  }

  /** Pins of the page this frame does not show itself. */
  function otherStagedPins(): StagedPin[] {
    return stagedPins.filter(p => !pins.has(p.pinId));
  }

  function draftCount(): number {
    return pinOrder.length + otherStagedPins().length;
  }

  function applyTheme(): void {
    if (!root) return;
    if (themePref === 'auto') {
      root.removeAttribute('data-fd-theme');
    } else {
      root.setAttribute('data-fd-theme', themePref);
    }
  }

  /**
   * What shows is decided on the root, inside the shadow tree: there `:host` resets everything
   * with `!important`, which no style of the host's own can override.
   */
  function applyVisibility(): void {
    if (!root) return;
    const picture = captureHidden || rivalCapturing;
    const inTheWay = !awaitingPicture || !dockIsClearOf(awaitingPicture.rect);
    root.classList.toggle('fd-off', !isHudActive());
    root.classList.toggle('fd-out-of-picture', picture && inTheWay);
    root.classList.toggle('fd-awaiting-picture', awaitingPicture !== null);
  }

  function dockIsClearOf(rect: ViewportRect): boolean {
    const dock = visibleDock();
    return !dock || overlapArea(dock, rect) === 0;
  }

  function awaitPicture(rect: ViewportRect): void {
    if (awaitingPicture) clearTimeout(awaitingPicture.timer);
    // Nobody may be listening, or the page may be too busy to be pictured.
    awaitingPicture = { rect, timer: setTimeout(pictureTaken, 400) };
    applyVisibility();
  }

  function pictureTaken(): void {
    if (!awaitingPicture) return;
    clearTimeout(awaitingPicture.timer);
    awaitingPicture = null;
    applyVisibility();
  }

  function applyHostStyles(el: HTMLElement): void {
    applyVisibility();
    withInternalMutation(() => {
      el.toggleAttribute('data-fd-capture', captureHidden);
      el.setAttribute('popover', 'manual');
      el.setAttribute('aria-hidden', 'true');
      el.setAttribute('data-fd-internal', '1');
      el.setAttribute('data-fd-since', String(mountedAt));
      el.setAttribute('data-fd-state', isHudActive() || suspended ? 'active' : 'idle');
      el.style.cssText = HOST_STYLE_TEXT;
      if (!isHudActive()) {
        el.style.setProperty('display', 'none', 'important');
        el.style.setProperty('visibility', 'hidden', 'important');
      } else if (captureHidden) {
        el.style.setProperty('opacity', '0', 'important');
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

  /** Let input through for a while: a script is driving the page, not the person. */
  function yieldInput(ms: number): void {
    if (yieldTimer !== null) clearTimeout(yieldTimer);
    root?.classList.add('fd-yield');
    hideHover();
    yieldTimer = setTimeout(() => {
      yieldTimer = null;
      root?.classList.remove('fd-yield');
    }, ms);
  }

  function takesInput(e: Event): boolean {
    return e.isTrusted && isHudActive() && yieldTimer === null;
  }

  /** Above the dock and whatever is open over it. */
  function placeToast(): void {
    if (!toastEl) return;
    const dock = (menuOpen ? menuEl : drawerOpen ? drawerEl : pillWrap)?.getBoundingClientRect();
    if (!dock || dock.height === 0) return;
    const above = dock.top - toastEl.offsetHeight - 8;
    toastEl.style.bottom = 'auto';
    toastEl.style.top = `${above >= 8 ? above : dock.bottom + 8}px`;
  }

  function showToast(message: string): void {
    if (!toastEl || !isTopFrame) return;
    toastEl.textContent = message;
    announce(message);
    placeToast();
    toastEl.classList.add('fd-toast-show');
    if (toastTimer !== null) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      toastEl?.classList.remove('fd-toast-show');
      toastTimer = null;
    }, 2400);
  }

  function storePinTarget(pinId: string, el: Element | null, related: Element[] = []): void {
    if (!el) return;
    pinTargets.delete(pinId);
    if (pinTargets.size >= MAX_PINS) {
      const oldest = pinTargets.keys().next().value;
      if (oldest !== undefined) pinTargets.delete(oldest);
    }
    pinTargets.set(pinId, [el, ...related]);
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
    sent?: SentPinView,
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

    const verdict = sent && pinVerdict(sent);
    if (verdict) {
      const statusLine = document.createElement('div');
      statusLine.className = verdict.bad ? 'fd-drawer-delta fd-delta-err' : 'fd-drawer-delta';
      statusLine.textContent = verdict.text;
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

  /** One line on where a sent pin stands. */
  function pinVerdict(view: SentPinView): { text: string; bad: boolean } | null {
    if (view.status === 'question') return { text: 'The agent has a question', bad: false };
    if (view.status === 'dismissed') return { text: 'Declined by the agent', bad: true };
    if (view.verified) {
      const detail = view.verifiedDetail ? ` · ${view.verifiedDetail}` : '';
      return { text: VERDICTS[view.verified] + detail, bad: view.verified !== 'verified' };
    }
    return view.status === 'resolved' ? { text: 'Done, says the agent', bad: false } : null;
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
    if (menuClearBtn) menuClearBtn.disabled = draftCount() === 0;
    if (menuSentMeta) menuSentMeta.textContent = showSentPins ? 'Shown' : 'Hidden';
    if (menuThemeMeta) {
      menuThemeMeta.textContent = themePref === 'auto' ? 'Auto' : themePref === 'dark' ? 'Dark' : 'Light';
    }
    if (menuCloseLabel) {
      menuCloseLabel.textContent = mode === 'collect' ? 'Cancel session' : 'Minimize HUD';
    }
  }

  function positionDrawer(): void {
    if (drawerEl && drawerOpen) placeAtDock(drawerEl);
  }

  /** Put a panel above the dock, or below it where there is more room. */
  function placeAtDock(panel: HTMLElement): void {
    if (!pillWrap) return;
    const pr = pillWrap.getBoundingClientRect();
    const dr = panel.getBoundingClientRect();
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
    panel.style.left = `${left}px`;
    panel.style.top = `${Math.max(8, top)}px`;
    if (toastTimer !== null) placeToast();
  }

  function countOffscreenPins(): number {
    let count = 0;
    for (const rec of pins.values()) {
      if (rec.offscreen) count++;
    }
    if (showSentPins) {
      for (const sp of sentPins.values()) {
        if (sp.badgeEl && sp.offscreen) count++;
      }
    }
    return count;
  }

  function totalSentPinCount(): number {
    return sentBatches.reduce((total, batch) => total + batch.pins.length, sending.length);
  }

  function questionCount(): number {
    return sentBatches.reduce((n, batch) => n + batch.pins.filter(p => p.status === 'question').length, 0);
  }

  /** Row for a pin dropped in another frame, on an earlier document, or remotely. */
  function renderOtherPinRow(pin: StagedPin): HTMLDivElement {
    const row = document.createElement('div');
    row.className = 'fd-drawer-item fd-drawer-item-other';

    const badge = document.createElement('span');
    badge.className = 'fd-drawer-badge';
    badge.dataset.intent = pin.intent;
    badge.textContent = `#${pin.number}`;

    const main = document.createElement('div');
    main.className = 'fd-drawer-main';
    const target = document.createElement('span');
    target.className = 'fd-drawer-target';
    target.textContent = pin.flow
      ? `Recorded flow · ${stepCount(keptSteps(pin.flow))}`
      : pin.previewLabel || pin.exactSelector || `<${pin.tag}>`;
    if (pin.flow) {
      row.addEventListener('click', e => {
        if (e.isTrusted) openFlow(pin);
      });
    }
    main.appendChild(target);
    if (pin.note.trim()) {
      const note = document.createElement('span');
      note.className = 'fd-drawer-note';
      note.textContent = pin.note.trim();
      main.appendChild(note);
    }
    const origin = document.createElement('span');
    origin.className = 'fd-drawer-origin';
    const here = location.href.split('#')[0];
    if (pin.author?.name) origin.textContent = `by ${pin.author.name}`;
    else if (pin.pageUrl && pin.pageUrl.split('#')[0] !== here) origin.textContent = `on ${pin.pageUrl}`;
    else if (!pin.flow) origin.textContent = 'in an iframe or before a reload';
    main.appendChild(origin);

    const trashBtn = document.createElement('button');
    trashBtn.type = 'button';
    trashBtn.className = 'fd-btn fd-btn-icon fd-btn-danger';
    trashBtn.title = 'Delete pin';
    trashBtn.setAttribute('aria-label', `Delete pin ${pin.number}`);
    trashBtn.appendChild(makeIcon('trash', 13));
    trashBtn.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      emit('pin_deleted', { pinId: pin.pinId });
    });

    row.append(badge, main, trashBtn);
    return row;
  }

  let shownDrawer = '';

  function renderDrawer(): void {
    if (!drawerEl || !drawerBodyEl || !isTopFrame) return;
    drawerEl.classList.toggle('fd-hidden', !drawerOpen || !isHudActive());
    statusBtn?.classList.toggle('fd-drawer-open', drawerOpen);
    if (!drawerOpen || !isHudActive()) return;

    if (tabDraftsBtn) {
      tabDraftsBtn.textContent = `Drafts (${draftCount()})`;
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

    // Rebuilding an unchanged list would take the pointer's row, a selection, and focus with it.
    const shown = JSON.stringify([
      drawerTab,
      pinOrder.map(id => {
        const rec = pins.get(id);
        return rec && [id, rec.payload.number, rec.payload.intent, rec.payload.note, rec.previewLabel];
      }),
      otherStagedPins(),
      sending.length,
      sentBatches,
    ]);
    if (shown === shownDrawer) {
      positionDrawer();
      return;
    }
    shownDrawer = shown;

    const writing = [...threads.values()].find(thread => thread.isActive());
    const scrolledTo = drawerBodyEl.scrollTop;
    drawerBodyEl.textContent = '';

    if (drawerTab === 'drafts') {
      if (draftCount() === 0) {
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
          trashBtn.setAttribute('aria-label', `Delete pin ${rec.payload.number}`);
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
          row.addEventListener('keydown', e => {
            if (!e.isTrusted || e.target !== row || (e.key !== 'Enter' && e.key !== ' ')) return;
            e.preventDefault();
            e.stopPropagation();
            focusPinFromDrawer(id);
          });

          row.append(badge, main, trashBtn);
          drawerBodyEl.appendChild(row);
        }
        for (const pin of otherStagedPins()) {
          drawerBodyEl.appendChild(renderOtherPinRow(pin));
        }
      }

      if (drawerFootEl) drawerFootEl.classList.remove('fd-hidden');
      const total = draftCount();
      if (drawerClearBtn) drawerClearBtn.disabled = total === 0;
      if (drawerCopyBtn) drawerCopyBtn.disabled = pinOrder.length === 0;
      if (drawerSendBtn) {
        drawerSendBtn.disabled = total === 0;
        repaint(drawerSendBtn, String(total), () =>
          total > 0 ? [makeIcon('send', 13), `Send ${total} to Agent`, kbd(SEND_SHORTCUT)] : ['Send to Agent'],
        );
      }
    } else {
      if (drawerFootEl) drawerFootEl.classList.add('fd-hidden');
      renderSentTab(drawerBodyEl);
    }
    drawerBodyEl.scrollTop = scrolledTo;
    writing?.focus();

    positionDrawer();
  }

  function renderSentTab(body: HTMLElement): void {
    if (sentBatches.length === 0 && sending.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'fd-drawer-empty';
      empty.textContent = 'What you send appears here, with the agent\u2019s answers and checks.';
      body.appendChild(empty);
      return;
    }
    if (sending.length > 0) {
      const row = document.createElement('div');
      row.className = 'fd-drawer-empty';
      row.textContent = `Sending ${sending.length} pin${sending.length === 1 ? '' : 's'}…`;
      body.appendChild(row);
    }
    for (const batch of sentBatches) {
      const group = document.createElement('section');
      group.className = 'fd-batch-group';
      const head = document.createElement('div');
      head.className = 'fd-batch-head';
      const id = document.createElement('span');
      id.className = 'fd-batch-id';
      id.textContent = batch.id;
      const pill = document.createElement('span');
      pill.className = 'fd-batch-pill';
      const open = batch.pins.filter(p => p.status === 'open' || p.status === 'question').length;
      pill.dataset.state = batch.state === 'pending' ? 'sent' : open === 0 ? 'verified' : 'working';
      pill.textContent =
        batch.state === 'pending' ? 'Waiting for agent' : open === 0 ? 'All settled' : `${open} of ${batch.pins.length} open`;
      head.append(id, pill);
      const list = document.createElement('div');
      list.className = 'fd-batch-pins';
      for (const view of batch.pins) list.appendChild(renderSentRow(batch, view));
      group.append(head, list);
      body.appendChild(group);
    }
  }

  function renderSentRow(batch: SentBatchView, view: SentPinView): HTMLElement {
    const rec = sentPins.get(view.pinId);
    const wrap = document.createElement('div');
    wrap.className = 'fd-sent-pin';
    wrap.dataset.status = view.status;

    const row = document.createElement('button');
    row.type = 'button';
    row.className = 'fd-drawer-item';
    const badge = document.createElement('span');
    badge.className = 'fd-drawer-badge';
    badge.dataset.intent = view.intent;
    paintSentBadge(badge, view);

    const main = document.createElement('span');
    main.className = 'fd-drawer-main';
    const target = document.createElement('span');
    target.className = 'fd-drawer-target';
    target.textContent = view.previewLabel || view.exactSelector || (view.tag === 'region' ? 'region' : `<${view.tag}>`);
    main.appendChild(target);
    if (view.note.trim()) {
      const note = document.createElement('span');
      note.className = 'fd-drawer-note';
      note.textContent = view.note.trim();
      main.appendChild(note);
    }
    const verdict = pinVerdict(view);
    if (verdict) {
      const line = document.createElement('span');
      line.className = verdict.bad ? 'fd-drawer-delta fd-delta-err' : 'fd-drawer-delta';
      line.textContent = verdict.text;
      main.appendChild(line);
    }
    row.append(badge, main);
    row.addEventListener('pointerenter', () => showHalo(rec?.elRef?.deref() ?? null));
    row.addEventListener('pointerleave', () => hideHalo());
    row.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      revealElement(rec?.elRef?.deref() ?? null);
    });
    wrap.appendChild(row);

    const thread = threadOf(batch.id, view);
    thread.update(view.thread ?? [], view.status);
    wrap.appendChild(thread.root);
    return wrap;
  }

  const threads = new Map<string, ThreadView>();

  function threadOf(batchId: string, view: SentPinView): ThreadView {
    const key = `${batchId}/${view.pinId}`;
    let thread = threads.get(key);
    if (!thread) {
      thread = createThread(`pin ${view.number}`, text => {
        const sent = emit('reply', { batchId, pinId: view.pinId, text });
        if (!sent) showToast('Lost connection to ferridriver. Message kept.');
        return sent;
      });
      threads.set(key, thread);
    }
    return thread;
  }

  function revealElement(el: Element | null): void {
    if (!el || !el.isConnected) {
      showToast('This element is not on the page now');
      return;
    }
    el.scrollIntoView({ behavior: 'smooth', block: 'center', inline: 'center' });
    setTimeout(() => {
      scheduleReposition();
      showHalo(el);
      setTimeout(hideHalo, 900);
    }, 260);
  }

  function openSentPin(pinId: string): void {
    drawerTab = 'sent';
    drawerOpen = true;
    renderDrawer();
    for (const batch of sentBatches) {
      const view = batch.pins.find(p => p.pinId === pinId);
      if (!view) continue;
      const thread = threadOf(batch.id, view);
      thread.root.scrollIntoView({ block: 'nearest' });
      thread.focus();
    }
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

  /** What the dock says while nothing is unsent. */
  function overallStatus(): [state: string, text: string] {
    const latest = sentBatches[0];
    if (!latest) return ['ready', mode === 'collect' ? 'Agent waiting' : 'Ready'];
    if (latest.state === 'pending') return ['working', 'Waiting for agent'];
    if (latest.state === 'verified') return ['verified', 'All checked'];
    if (latest.pins.every(p => p.status === 'resolved' || p.status === 'dismissed')) return ['verified', 'All settled'];
    if (latest.pins.some(p => p.verified && p.verified !== 'verified')) return ['regressed', 'Check failed'];
    return mode === 'collect' ? ['ready', 'Agent waiting'] : ['working', 'Agent working…'];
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
      if (p && p !== followedPrompt) {
        setText(promptBanner, p);
        promptBanner.classList.remove('fd-hidden');
      } else {
        promptBanner.classList.add('fd-hidden');
      }
    }

    const interact = isEffectiveInteract();
    const drafts = draftCount();

    if (statusDotEl && statusTextEl) {
      let showChevron = drafts > 0 || sentBatches.length > 0;
      if (recording !== null) {
        statusDotEl.dataset.state = 'recording';
        setText(statusTextEl, `Recording · ${stepCount(recording)}`);
      } else if (interact) {
        statusDotEl.dataset.state = 'interact';
        setText(statusTextEl, drafts > 0 ? `Interact · ${drafts}` : 'Interact');
      } else if (questionCount() > 0) {
        const questions = questionCount();
        statusDotEl.dataset.state = 'question';
        setText(statusTextEl, questions === 1 ? 'Agent asks' : `Agent asks · ${questions}`);
      } else if (drafts > 0) {
        statusDotEl.dataset.state = 'drafts';
        setText(statusTextEl, `${drafts} unsent`);
      } else if (sending.length > 0) {
        statusDotEl.dataset.state = 'sending';
        setText(statusTextEl, 'Sending…');
        showChevron = false;
      } else if (sendFailed) {
        statusDotEl.dataset.state = 'error';
        setText(statusTextEl, 'Send failed');
      } else {
        const [state, text] = overallStatus();
        statusDotEl.dataset.state = state;
        setText(statusTextEl, text);
      }
      if (statusChevEl) {
        statusChevEl.classList.toggle('fd-hidden', !showChevron);
      }
    }

    btnElem?.classList.toggle('fd-btn-active', !interact && tool === 'element');
    btnRegion?.classList.toggle('fd-btn-active', !interact && tool === 'region');
    btnInteract?.classList.toggle('fd-btn-active', interact);
    btnDraw?.classList.toggle('fd-btn-active', !interact && tool === 'draw');
    for (const [btn, on] of [
      [btnElem, !interact && tool === 'element'],
      [btnRegion, !interact && tool === 'region'],
      [btnDraw, !interact && tool === 'draw'],
      [btnInteract, interact],
      [btnFreeze, frozen],
    ] as const) {
      btn?.setAttribute('aria-pressed', String(on));
    }
    btnFreeze?.classList.toggle('fd-btn-toggled', frozen);
    if (btnRecord) {
      const on = recording !== null;
      btnRecord.classList.toggle('fd-btn-recording', on);
      btnRecord.setAttribute('aria-pressed', String(on));
      btnRecord.title = on ? `Stop recording (${RECORD_SHORTCUT})` : `Record what you do (${RECORD_SHORTCUT})`;
    }
    if (btnFreeze) btnFreeze.title = frozen ? 'Let the page go on (F)' : 'Freeze timers, animations and open menus (F)';

    if (btnEye) {
      repaint(btnEye, String(pinsVisible), () => [makeIcon(pinsVisible ? 'eye' : 'eyeOff', 14)]);
      btnEye.classList.toggle('fd-btn-toggled', !pinsVisible);
      btnEye.title = pinsVisible ? 'Hide pins (H)' : 'Show pins (H)';
    }

    if (btnSubmit) {
      const stops = recording !== null;
      btnSubmit.disabled = drafts === 0 && !stops;
      repaint(btnSubmit, stops ? 'stop' : String(drafts), () => {
        if (stops) {
          const label = document.createElement('span');
          label.textContent = 'Stop and review';
          return [label, kbd(RECORD_SHORTCUT)];
        }
        const full = document.createElement('span');
        full.className = 'fd-cta-full';
        full.textContent = drafts === 0 ? 'Click page to pin' : `Send ${drafts} to Agent`;
        const short = document.createElement('span');
        short.className = 'fd-cta-short';
        short.textContent = drafts === 0 ? 'Pin' : `Send ${drafts}`;
        return drafts === 0 ? [full, short] : [makeIcon('send', 13), full, short, kbd(SEND_SHORTCUT)];
      });
    }

    updateMenuUi();
    positionPill();
    placeFlowCard();
    renderDrawer();
    updatePopoverFooterButtons();
  }

  function positionPill(): void {
    if (!pillWrap || !isTopFrame) return;
    if (toastTimer !== null) placeToast();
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

    const dims = `${Math.round(r.width)}×${Math.round(r.height)}`;
    repaint(hoverTip, `${shortTagLabel(el)} ${dims}`, () => {
    const tagSpan = document.createElement('span');
    tagSpan.className = 'fd-hover-tag';
    tagSpan.textContent = shortTagLabel(el);
    const dimsSpan = document.createElement('span');
    dimsSpan.className = 'fd-hover-dims';
    dimsSpan.textContent = dims;
    const hintSpan = document.createElement('span');
    hintSpan.className = 'fd-hover-hint';
    hintSpan.textContent = 'Shift+Drag region · Alt interact';
    return [tagSpan, dimsSpan, hintSpan];
    });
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

  /** Current rect of a pin, following its element across re-renders. */
  function measurePin(pin: PinPlacement): { rect: ViewportRect; offscreen: boolean; dimmed: boolean } {
    if (!pin.elRef) {
      return { rect: pin.rect, offscreen: isCompletelyOffscreen(pin.rect), dimmed: false };
    }
    let el = pin.elRef.deref();
    if (!el || !el.isConnected) {
      const now = Date.now();
      el = undefined;
      if (now - pin.lookedUpAt >= RELOOKUP_INTERVAL_MS && pin.payload.kind !== 'region' && pin.payload.exactSelector) {
        pin.lookedUpAt = now;
        el = findBySelector(pin.payload.exactSelector, pin.payload.tag) ?? undefined;
        if (el) pin.elRef = makeWeakRef(el);
      }
      if (!el) return { rect: pin.rect, offscreen: true, dimmed: false };
    }
    let rect = rectFromDom(el.getBoundingClientRect());
    if (pin.anchorOffset) {
      rect = {
        x: rect.x + pin.anchorOffset.x,
        y: rect.y + pin.anchorOffset.y,
        width: pin.payload.rect.width,
        height: pin.payload.rect.height,
      };
    }
    pin.rect = rect;
    const offscreen = isCompletelyOffscreen(rect);
    return { rect, offscreen, dimmed: !offscreen && isClippedByScrollAncestor(el, rect) };
  }

  function anchorOffset(kind: AnnotationKind, el: Element | null, rect: ViewportRect): PinPlacement['anchorOffset'] {
    if (kind === 'element' || !el) return undefined;
    const anchor = el.getBoundingClientRect();
    return { x: rect.x - anchor.left, y: rect.y - anchor.top };
  }

  function positionRelated(rec: PinRecord): void {
    for (const related of rec.related) {
      const el = related.el.deref();
      const rect = el?.isConnected ? rectFromDom(el.getBoundingClientRect()) : null;
      related.box.classList.toggle('fd-pin-offscreen', !rect || !pinsVisible || isCompletelyOffscreen(rect));
      if (!rect) continue;
      related.box.style.left = `${rect.x}px`;
      related.box.style.top = `${rect.y}px`;
      related.box.style.width = `${rect.width}px`;
      related.box.style.height = `${rect.height}px`;
      related.box.dataset.intent = rec.payload.intent;
    }
  }

  function positionStrokes(pin: PinRecord | SentPinRecord, rect: ViewportRect): void {
    const svg = pin.highlightEl?.querySelector('svg');
    if (!svg) return;
    svg.setAttribute('viewBox', `0 0 ${Math.max(1, rect.width)} ${Math.max(1, rect.height)}`);
  }

  function strokesSvg(strokes: [number, number][][], origin: ViewportRect): SVGSVGElement {
    const svg = document.createElementNS(SVG_NS, 'svg');
    svg.setAttribute('class', 'fd-strokes');
    svg.setAttribute('aria-hidden', 'true');
    for (const stroke of strokes) {
      const line = document.createElementNS(SVG_NS, 'polyline');
      line.setAttribute('points', stroke.map(([x, y]) => `${x - origin.x},${y - origin.y}`).join(' '));
      svg.appendChild(line);
    }
    return svg;
  }

  function positionPinElements(rec: PinRecord): void {
    const { rect, offscreen, dimmed } = measurePin(rec);
    positionRelated(rec);
    positionStrokes(rec, rect);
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
    const { rect, offscreen, dimmed } = measurePin(sp);
    positionStrokes(sp, rect);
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
      for (const sp of sentPins.values()) positionSentPinElements(sp);
      if (hoveredEl && hoveredEl.isConnected && !activePinId && tool === 'element' && !isEffectiveInteract()) {
        renderHover(hoveredEl);
      }
      if (activePinId) {
        const rec = pins.get(activePinId);
        if (rec) followPopover(rec.rect);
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
    setText(rec.badgeEl, `#${rec.payload.number}`);
  }

  function paintSentBadge(badge: HTMLElement, view: SentPinView): void {
    const done = view.verified === 'verified' || (view.status === 'resolved' && !view.verified);
    const failed = view.verified !== undefined && view.verified !== 'verified';
    badge.classList.toggle('fd-badge-verified', done);
    badge.classList.toggle('fd-badge-regressed', failed);
    badge.classList.toggle('fd-badge-question', view.status === 'question');
    badge.classList.toggle('fd-badge-muted', view.status === 'dismissed');
    const icon = view.status === 'question' ? 'help' : failed ? 'alertCircle' : done ? 'check' : null;
    repaint(badge, `${icon} ${view.number}`, () => (icon ? [makeIcon(icon, 11), `${view.number}`] : [`#${view.number}`]));
    badge.setAttribute('aria-label', `Pin ${view.number}: ${pinVerdict(view)?.text ?? 'sent'}`);
  }

  function renderSentPinBadgeContent(sp: SentPinRecord): void {
    if (!sp.badgeEl || !sp.highlightEl) return;
    for (const el of [sp.badgeEl, sp.highlightEl]) {
      el.dataset.intent = sp.payload.intent;
      el.classList.add('fd-pin-sent');
      el.classList.toggle('fd-pin-verified', sp.view?.verified === 'verified');
      el.classList.toggle('fd-pin-regressed', !!sp.view?.verified && sp.view.verified !== 'verified');
      el.classList.toggle('fd-pin-question', sp.view?.status === 'question');
    }
    if (sp.view) paintSentBadge(sp.badgeEl, sp.view);
    else sp.badgeEl.textContent = `#${sp.payload.number}`;
  }

  function renumberPins(): void {
    const known = new Map(stagedPins.map(p => [p.pinId, p.number]));
    let next = stagedPins.length;
    for (const id of pinOrder) {
      const rec = pins.get(id);
      if (!rec) continue;
      rec.payload.number = known.get(id) ?? ++next;
      renderPinBadgeContent(rec);
    }
    if (activePinId && popNumEl) {
      const rec = pins.get(activePinId);
      if (rec) popNumEl.textContent = `#${rec.payload.number}`;
    }
    updatePillUi();
  }

  /** Pick where the composer opens: beside the element, off the dock, near the pointer. */
  function placePopover(rec: PinRecord, glide = false): void {
    if (!popoverEl) return;
    const target = rec.rect;
    const { offsetWidth: popW, offsetHeight: popH } = popoverEl;
    const gap = 12;
    // Beside a tall element the top may be far from what the person looks at.
    const dropped = activePinIsNew ? rec.payload.clientY - 48 : target.y;
    const beside = target.height > popH ? Math.min(Math.max(target.y, dropped), target.y + target.height - popH) : target.y;
    const centred = target.width > popW * 2 && activePinIsNew ? rec.payload.clientX : target.x + target.width / 2;

    let best = { left: 8, top: 8 };
    let bestScore = Number.POSITIVE_INFINITY;
    for (const raw of [
      { x: target.x + target.width + gap, y: beside },
      { x: target.x - popW - gap, y: beside },
      { x: centred - popW / 2, y: target.y + target.height + gap },
      { x: centred - popW / 2, y: target.y - popH - gap },
      { x: rec.payload.clientX + gap * 2, y: dropped },
      { x: rec.payload.clientX - popW - gap * 2, y: dropped },
    ]) {
      const { left, top } = onScreen({ left: raw.x, top: raw.y });
      // Sliding along the element is fine; covering it is what to avoid.
      const covered = overlapArea({ x: left, y: top, width: popW, height: popH }, target);
      const score = covered + Math.abs(left - raw.x) * 40 + Math.abs(top - raw.y);
      if (score < bestScore) {
        bestScore = score;
        best = { left, top };
      }
    }
    popPlace = best;
    popTargetRect = target;
    popDragged = false;
    pageScrolled = false;
    settlePopover(glide);
  }

  /**
   * Keep an open composer where it is while the page changes around it. Only scrolling carries
   * it along: a re-render, an edit being tried, or news from the agent must not move what a
   * person is typing in or about to click.
   */
  function followPopover(rect: ViewportRect): void {
    if (pageScrolled && popPlace && popTargetRect && !popDragged) {
      popPlace.left += rect.x - popTargetRect.x;
      popPlace.top += rect.y - popTargetRect.y;
    }
    popTargetRect = rect;
    const glide = !pageScrolled;
    pageScrolled = false;
    settlePopover(glide);
  }

  /** `place`, or as near to it as the screen and the dock allow. */
  function onScreen(place: { left: number; top: number }): { left: number; top: number } {
    const width = popoverEl?.offsetWidth ?? 0;
    const height = popoverEl?.offsetHeight ?? 0;
    const margin = 8;
    const left = Math.min(Math.max(margin, place.left), Math.max(margin, window.innerWidth - width - margin));
    let lowest = window.innerHeight - height - margin;
    const dock = visibleDock();
    const besideDock = !dock || left + width <= dock.x || left >= dock.x + dock.width;
    if (dock && !besideDock && dock.y > window.innerHeight / 2) lowest = Math.min(lowest, dock.y - height - margin);
    return { left, top: Math.min(Math.max(margin, place.top), Math.max(margin, lowest)) };
  }

  function settlePopover(glide = false): void {
    if (!popoverEl || !popPlace) return;
    const { left, top } = onScreen(popPlace);
    const [x, y] = [`${Math.round(left)}px`, `${Math.round(top)}px`];
    if (popoverEl.style.left === x && popoverEl.style.top === y) return;
    popoverEl.classList.toggle('fd-pop-glide', glide && popDragOffset === null);
    popoverEl.style.left = x;
    popoverEl.style.top = y;
  }

  /** Step off the element once its look is being adjusted, if it is in the way of seeing that. */
  function uncoverTarget(): void {
    const rec = activePinId ? pins.get(activePinId) : undefined;
    if (!rec || !popoverEl || popDragged) return;
    const { offsetLeft: x, offsetTop: y, offsetWidth: width, offsetHeight: height } = popoverEl;
    const covered = overlapArea({ x, y, width, height }, rec.rect);
    if (covered > (rec.rect.width * rec.rect.height) / 5) placePopover(rec, true);
  }

  function visibleDock(): ViewportRect | null {
    return pillWrap && !pillWrap.classList.contains('fd-hidden') ? rectFromDom(pillWrap.getBoundingClientRect()) : null;
  }

  function onPageScroll(): void {
    pageScrolled = true;
    scheduleReposition();
  }

  /** Show the picked element's own crumb. Only works while the composer is displayed. */
  function scrollBreadcrumbsToEnd(): void {
    if (popBreadcrumbsEl) popBreadcrumbsEl.scrollLeft = popBreadcrumbsEl.scrollWidth;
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
    scrollBreadcrumbsToEnd();
  }

  /** The line about the element. It has one height, whatever is known so far. */
  function renderPopoverMetaAndStyle(rec: PinRecord): void {
    const el = rec.payload.kind === 'element' ? rec.elRef?.deref() : undefined;
    const peek = el?.isConnected ? computeStylePeek(el, rec.payload.rect) : null;
    const { width, height } = rec.payload.rect;
    const facts = [`${Math.round(width)} × ${Math.round(height)}`, peek?.summary].filter(Boolean).join(' · ');
    setText(popDimsEl, facts);
    if (popDimsEl) popDimsEl.title = facts;
    popWarnEl?.classList.toggle('fd-hidden', !peek?.smallTarget);
    const source = rec.previewLabel ?? '';
    // The folders are in the title: here they would push the file out of sight.
    const file = source.replace(/(?:[^\s·/]*\/)+/g, '');
    setText(popProvEl, file.replace(/^(\S+) · (?=\1\.)/, ''));
    if (popProvEl) popProvEl.title = source;
    popProvEl?.classList.toggle('fd-shown', source !== '');
  }

  function syncPopoverIntent(intent: AnnotationIntent): void {
    if (popoverEl) popoverEl.dataset.intent = intent;
    if (popNumEl) popNumEl.dataset.intent = intent;
    for (const btn of popIntentBtns) {
      btn.classList.toggle('fd-intent-active', btn.dataset.intent === intent);
    }
  }

  function updatePopoverFooterButtons(): void {
    const save = activePinIsNew ? 'Add pin' : 'Done';
    repaint(btnPopSave, save, () => [save, kbd('↵')]);
    const count = Math.max(1, draftCount());
    const send = count === 1 ? 'Send' : `Send all ${count}`;
    repaint(btnPopSendNow, send, () => [makeIcon('send', 12), send, kbd(SEND_SHORTCUT)]);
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
    bindEditPanel(rec);
    renderRelatedChip(rec);
    popTextarea.value = rec.payload.note;
    updatePopoverFooterButtons();

    popoverEl.classList.remove('fd-hidden', 'fd-pop-glide');
    scrollBreadcrumbsToEnd();
    placePopover(rec);
    scheduleReposition();

    // Defer focus by a microtask so capture-on-drop completes cleanly first.
    queueMicrotask(() => {
      if (activePinId === pinId && popTextarea) {
        popTextarea.focus({ preventScroll: true });
        popTextarea.setSelectionRange(popTextarea.value.length, popTextarea.value.length);
      }
    });
  }

  function bindEditPanel(rec: PinRecord): void {
    const el = rec.elRef?.deref();
    if (rec.payload.kind !== 'element' || !el || !('style' in el)) {
      editPanel?.bind(null);
      return;
    }
    rec.edits ??= new LiveEdits(el as Element & ElementCSSInlineStyle);
    editPanel?.bind(rec.edits);
  }

  function renderRelatedChip(rec: PinRecord): void {
    if (!relatedChip) return;
    const count = rec.related.length;
    relatedChip.classList.toggle('fd-hidden', count === 0);
    relatedChip.textContent = `${count + 1} elements ✕`;
    relatedChip.setAttribute('aria-label', `This note is about ${count + 1} elements. Keep only the first.`);
  }

  /** Add an element to the open pin's note, or take it out again. */
  function toggleRelated(el: Element): void {
    const rec = activePinId ? pins.get(activePinId) : undefined;
    const first = rec?.elRef?.deref();
    if (!rec || !root || rec.payload.kind !== 'element' || !first || el === first) return;
    const known = rec.related.findIndex(related => related.el.deref() === el);
    if (known !== -1) {
      rec.related.splice(known, 1)[0].box.remove();
    } else if (rec.related.length >= MAX_RELATED) {
      showToast(`One note covers up to ${MAX_RELATED + 1} elements`);
      return;
    } else {
      addRelated(rec, el);
    }
    relatedChanged(rec);
  }

  function addRelated(rec: PinRecord, el: Element): void {
    const box = document.createElement('div');
    box.className = 'fd-pin-highlight fd-pin-related';
    root?.insertBefore(box, rec.badgeEl);
    rec.related.push({ el: makeWeakRef(el), box });
  }

  function relatedChanged(rec: PinRecord): void {
    activePinTouched = true;
    const related = rec.related.map(r => r.el.deref()).filter((el): el is Element => !!el);
    rec.payload.relatedCount = related.length;
    storePinTarget(rec.payload.pinId, rec.elRef?.deref() ?? null, related);
    positionRelated(rec);
    renderRelatedChip(rec);
    rec.payload.note = popTextarea?.value.trim() ?? rec.payload.note;
    emit('pin_dropped', rec.payload as unknown as Record<string, unknown>);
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
    if (activePinIsNew && !activePinTouched && trimmed.length === 0 && !pins.get(id)?.edits?.size) {
      deletePin(id);
      return;
    }
    saveActivePopoverNote(true);
  }

  function closePopover(): void {
    // A pin dropped while recording is one stop on the way.
    if (recording !== null && activePinId !== null) setTool('interact');
    editPanel?.release();
    activePinId = null;
    activePinIsNew = false;
    activePinTouched = false;
    hideHalo();
    popTextarea?.blur();
    popoverEl?.classList.add('fd-hidden');
    popPlace = null;
    popTargetRect = null;
    popDragOffset = null;
    scheduleReposition();
  }

  function emitPinUpdated(rec: PinRecord): void {
    rec.awaitedNote = rec.payload.note;
    emit('pin_updated', {
      pinId: rec.payload.pinId,
      intent: rec.payload.intent,
      note: rec.payload.note,
      edits: rec.edits?.toJSON() ?? [],
    });
  }

  function removePin(pinId: string): void {
    const rec = pins.get(pinId);
    if (!rec) return;
    rec.badgeEl.remove();
    rec.highlightEl.remove();
    for (const related of rec.related) related.box.remove();
    if (activePinId === pinId) editPanel?.bind(null);
    rec.edits?.revert();
    pins.delete(pinId);
    pinTargets.delete(pinId);
    const idx = pinOrder.indexOf(pinId);
    if (idx !== -1) pinOrder.splice(idx, 1);
    if (activePinId === pinId) closePopover();
    hidePinTooltip();
  }

  function deletePin(pinId: string): void {
    if (!pins.has(pinId)) return;
    removePin(pinId);
    gone.add(pinId);
    stagedPins = stagedPins.filter(p => p.pinId !== pinId);
    renumberPins();
    emit('pin_deleted', { pinId });
  }

  function clearDraftPins(): void {
    const ids = new Set([...pinOrder, ...stagedPins.map(p => p.pinId)]);
    stagedPins = [];
    for (const id of ids) {
      removePin(id);
      gone.add(id);
      emit('pin_deleted', { pinId: id });
    }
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
    rec.edits?.revert();
    rec.edits = undefined;
    rec.related = rec.related.filter(related => {
      const keep = related.el.deref() !== next;
      if (!keep) related.box.remove();
      return keep;
    });
    rec.payload.relatedCount = rec.related.length;
    storePinTarget(
      rec.payload.pinId,
      next,
      rec.related.map(related => related.el.deref()).filter((el): el is Element => !!el),
    );
    if (resizeObserver) {
      try {
        resizeObserver.observe(next);
      } catch {
        // Ignore observe failures on exotic SVG/MathML nodes.
      }
    }

    const r = rectFromDom(next.getBoundingClientRect());
    rec.payload.rect = r;
    rec.rect = r;
    rec.payload.scrollX = window.scrollX;
    rec.payload.scrollY = window.scrollY;
    rec.payload.clientX = r.x + r.width / 2;
    rec.payload.clientY = r.y + r.height / 2;
    rec.payload.note = popTextarea?.value.trim() ?? rec.payload.note;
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
    bindEditPanel(rec);
    renderRelatedChip(rec);
    positionPinElements(rec);
    popTargetRect = r;
    settlePopover(true);
    renderDrawer();
    // Source, styles, and accessibility data belong to the element: resolve them again.
    emit('pin_dropped', rec.payload as unknown as Record<string, unknown>);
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
    strokes?: [number, number][][];
  }): void {
    if (!root) return;
    if (draftCount() >= MAX_PINS) {
      showToast(`Send or delete some pins first (limit ${MAX_PINS})`);
      return;
    }
    const pinId = `${pinIdPrefix}_${nextPinSeq++}`;
    const number = draftCount() + 1;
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
      scrollX: window.scrollX,
      scrollY: window.scrollY,
      pageUrl: isTopFrame ? location.href : undefined,
      relatedCount: 0,
      strokes: opts.strokes ?? [],
    };

    dismissHint();
    followedPrompt = config.prompt?.trim();
    // Store Element reference in bounded map for fallback DOM.describeNode resolution.
    storePinTarget(pinId, el);

    // Capture-on-drop: emit BEFORE opening/focusing the note popover!
    emit('pin_dropped', payload as unknown as Record<string, unknown>);

    awaitPicture(opts.rect);
    addPinRecord(payload, el);
    updatePillUi();
    openPopoverForPin(pinId, true);
  }

  function addPinRecord(payload: PinPayload, el: Element | null, placement?: PinPlacement): void {
    if (!root) return;
    const pinId = payload.pinId;
    const highlightEl = document.createElement('div');
    highlightEl.className = 'fd-pin-highlight';
    if (payload.strokes.length > 0) {
      highlightEl.classList.add('fd-pin-drawn');
      highlightEl.appendChild(strokesSvg(payload.strokes, payload.rect));
    }

    const badgeEl = document.createElement('button');
    badgeEl.type = 'button';
    badgeEl.className = 'fd-pin-badge';

    const rec: PinRecord = {
      payload,
      elRef: el ? makeWeakRef(el) : undefined,
      rect: placement?.rect ?? payload.rect,
      anchorOffset: placement ? placement.anchorOffset : anchorOffset(payload.kind, el, payload.rect),
      lookedUpAt: 0,
      badgeEl,
      highlightEl,
      nudgeStack: [],
      offscreen: false,
      staged: false,
      related: [],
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
  }

  /** Turn drafts into sent pins, which stay on the page to show how they fared. */
  function markSent(recs: PinRecord[]): void {
    for (const rec of recs) {
      const pinId = rec.payload.pinId;
      const badgeEl = sentBadge(pinId);
      rec.badgeEl.replaceWith(badgeEl);
      for (const related of rec.related) related.box.remove();
      const sp: SentPinRecord = {
        payload: { ...rec.payload },
        elRef: rec.elRef,
        rect: rec.rect,
        anchorOffset: rec.anchorOffset,
        lookedUpAt: rec.lookedUpAt,
        badgeEl,
        highlightEl: rec.highlightEl,
        previewLabel: rec.previewLabel,
        edits: rec.edits,
        offscreen: rec.offscreen,
      };
      sentPins.set(pinId, sp);
      sending.push(sp);
      gone.add(pinId);
      renderSentPinBadgeContent(sp);
      positionSentPinElements(sp);
      const idx = pinOrder.indexOf(pinId);
      if (idx !== -1) pinOrder.splice(idx, 1);
      pins.delete(pinId);
    }
  }

  function sentBadge(pinId: string): HTMLButtonElement {
    const badge = document.createElement('button');
    badge.type = 'button';
    badge.className = 'fd-pin-badge fd-pin-sent';
    badge.addEventListener('pointerenter', () => {
      const sp = sentPins.get(pinId);
      if (sp) showPinTooltip(badge, sp.payload, sp.previewLabel, sp.view);
    });
    badge.addEventListener('pointerleave', () => hidePinTooltip());
    badge.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.preventDefault();
      e.stopPropagation();
      hidePinTooltip();
      if (isTopFrame) openSentPin(pinId);
    });
    return badge;
  }

  function dropSentRecord(pinId: string): void {
    const sp = sentPins.get(pinId);
    if (!sp) return;
    sp.badgeEl?.remove();
    sp.highlightEl?.remove();
    sp.edits?.revert();
    sentPins.delete(pinId);
    pinTargets.delete(pinId);
  }

  function submitBatch(): void {
    if (activePinId !== null) saveActivePopoverNote(true);
    flowCard?.close();
    const count = draftCount();
    if (count === 0) return;
    const recs = pinOrder.map(id => pins.get(id)).filter((r): r is PinRecord => r !== undefined);
    for (const rec of recs) {
      // What is sent is the adjusted look, even while the original is being compared.
      rec.edits?.show(true);
      emitPinUpdated(rec);
    }
    if (!emit('batch_submit', { pins: recs.map(r => r.payload) })) {
      showToast('Lost connection to ferridriver. Pins kept.');
      return;
    }
    sendFailed = false;
    markSent(recs);
    for (const pin of stagedPins) gone.add(pin.pinId);
    stagedPins = [];
    drawerTab = 'sent';
    updatePillUi();
  }

  /** Put the pins of a batch that could not be sent back among the drafts. */
  function restoreDrafts(): void {
    const failed = sending;
    sending = [];
    for (const sp of failed) {
      const pinId = sp.payload.pinId;
      sp.badgeEl?.remove();
      sp.highlightEl?.remove();
      sentPins.delete(pinId);
      gone.delete(pinId);
      addPinRecord(sp.payload, sp.elRef?.deref() ?? null, sp);
      const rec = pins.get(pinId);
      if (rec) rec.edits = sp.edits;
      emit('pin_dropped', sp.payload as unknown as Record<string, unknown>);
      if (rec) emitPinUpdated(rec);
    }
    drawerTab = 'drafts';
    renumberPins();
  }

  function sync(state: HudState): void {
    if (!state || !Array.isArray(state.staged) || !Array.isArray(state.sent)) return;
    frozen = state.frozen;
    setRecording(state.recording ?? null);
    syncSent(state.sent);
    syncStaged(state.staged);
  }

  function syncStaged(staged: StagedPin[]): void {
    const present = new Map(staged.map(p => [p.pinId, p]));
    for (const id of [...gone]) {
      if (!present.has(id) && !sending.some(sp => sp.payload.pinId === id)) gone.delete(id);
    }
    const knownFlows = new Set(stagedPins.filter(p => p.flow).map(p => p.pinId));
    stagedPins = staged.filter(p => !gone.has(p.pinId));
    const fresh = stagedPins.findLast(p => p.flow && !knownFlows.has(p.pinId));
    if (awaitsFlow && fresh) {
      awaitsFlow = false;
      openFlow(fresh);
    }
    const shownFlow = flowCard?.pinId ? present.get(flowCard.pinId) : undefined;
    if (shownFlow?.flow) flowCard?.prove(shownFlow.flow);
    else if (flowCard?.pinId) flowCard.close();
    for (const id of [...pinOrder]) {
      const rec = pins.get(id);
      if (!rec) continue;
      const pin = present.get(id);
      if (!pin) {
        if (rec.staged) removePin(id);
        continue;
      }
      rec.staged = true;
      const label = pin.previewLabel;
      if (label !== rec.previewLabel) {
        rec.previewLabel = label;
        if (activePinId === id) {
          renderPopoverMetaAndStyle(rec);
        }
      }
      // Until the note saved here comes back, what arrives is from before it.
      if (rec.awaitedNote === pin.note) rec.awaitedNote = undefined;
      if (activePinId !== id && rec.awaitedNote === undefined) rec.payload.note = pin.note;
    }
    adoptStaged();
    renumberPins();
  }

  function onThisDocument(pageUrl: string | undefined): boolean {
    return !!pageUrl && pageUrl.split('#')[0] === location.href.split('#')[0];
  }

  /** Take unsent pins of this document back onto the page after a reload or a restart. */
  function adoptStaged(): void {
    if (!isTopFrame) return;
    for (const pin of stagedPins) {
      if (pins.has(pin.pinId) || pin.kind === 'flow' || pin.kind === 'region' || pin.framePath?.length) continue;
      if (!pin.exactSelector || !onThisDocument(pin.pageUrl)) continue;
      const el = findBySelector(pin.exactSelector, pin.tag);
      if (!el) continue;
      addPinRecord(payloadOf(pin, el), el);
      const rec = pins.get(pin.pinId);
      if (!rec) continue;
      rec.staged = true;
      rec.previewLabel = pin.previewLabel;
      const related = (pin.relatedSelectors ?? [])
        .map(selector => findBySelector(selector))
        .filter((found): found is Element => found !== null);
      for (const other of related) addRelated(rec, other);
      rec.payload.relatedCount = related.length;
      storePinTarget(pin.pinId, el, related);
      if (pin.edits?.length && 'style' in el) {
        rec.edits = new LiveEdits(el as Element & ElementCSSInlineStyle);
        for (const edit of pin.edits) rec.edits.set(edit.property, edit.after);
      }
      positionPinElements(rec);
    }
  }

  function payloadOf(pin: StagedPin | SentPinView, el: Element): PinPayload {
    return {
      pinId: pin.pinId,
      number: pin.number,
      kind: pin.kind,
      intent: pin.intent,
      note: pin.note,
      clientX: 0,
      clientY: 0,
      rect: pin.kind === 'element' ? rectFromDom(el.getBoundingClientRect()) : pin.rect,
      tag: pin.tag,
      id: el.getAttribute('id') || undefined,
      testId: getTestId(el),
      classes: getClassList(el),
      innerText: truncateText((el as HTMLElement).innerText || el.textContent, MAX_TEXT_LEN),
      outerHTML: truncateText(el.outerHTML, MAX_OUTER_HTML_LEN),
      isFixed: isFixedOrSticky(el),
      exactSelector: pin.exactSelector,
      regionChildren: [],
      setupSteps: [],
      isTopFrame,
      tampered,
      createdAtMs: Date.now(),
      scrollX: window.scrollX,
      scrollY: window.scrollY,
      pageUrl: location.href,
      relatedCount: 0,
      strokes: [],
    };
  }

  function syncSent(batches: SentBatchView[]): void {
    const questionsBefore = new Map(sentBatches.flatMap(b => b.pins).map(p => [p.pinId, p.status === 'question']));
    sentBatches = batches;
    const views = new Map(batches.flatMap(b => b.pins).map(p => [p.pinId, p]));
    // Another frame may have sent this frame's drafts.
    markSent(pinOrder.map(id => pins.get(id)).filter((rec): rec is PinRecord => !!rec && views.has(rec.payload.pinId)));
    sending = sending.filter(sp => !views.has(sp.payload.pinId));
    // Settled pins of older batches are only listed: the page would fill up with them.
    const latest = new Set(batches[0]?.pins.map(p => p.pinId));
    for (const [id, view] of views) {
      const onPage = latest.has(id) || view.status === 'question' || view.status === 'open';
      let sp = sentPins.get(id);
      if (!onPage) {
        dropSentRecord(id);
        continue;
      }
      if (!sp && isTopFrame && view.kind !== 'region' && view.kind !== 'flow' && !view.framePath?.length && onThisDocument(view.pageUrl)) {
        sp = adoptSent(view);
      }
      if (!sp) continue;
      // The agent has the values now; the page shows its own work from here on.
      sp.edits?.revert();
      sp.edits = undefined;
      sp.view = view;
      sp.payload.number = view.number;
      sp.previewLabel = view.previewLabel ?? sp.previewLabel;
      renderSentPinBadgeContent(sp);
      positionSentPinElements(sp);
    }
    for (const id of [...sentPins.keys()]) {
      if (!views.has(id) && !sending.some(sp => sp.payload.pinId === id)) dropSentRecord(id);
    }
    for (const key of [...threads.keys()]) {
      if (!views.has(key.slice(key.indexOf('/') + 1))) threads.delete(key);
    }
    const asked = [...views.values()].find(p => p.status === 'question' && questionsBefore.get(p.pinId) !== true);
    if (asked) showToast(`Agent asks about #${asked.number}`);
  }

  function adoptSent(view: SentPinView): SentPinRecord | undefined {
    const el = view.exactSelector ? findBySelector(view.exactSelector, view.tag) : null;
    if (!el || !root) return undefined;
    const payload = payloadOf(view, el);
    const badgeEl = sentBadge(view.pinId);
    const highlightEl = document.createElement('div');
    highlightEl.className = 'fd-pin-highlight';
    root.append(highlightEl, badgeEl);
    const sp: SentPinRecord = {
      payload,
      elRef: makeWeakRef(el),
      rect: payload.rect,
      lookedUpAt: 0,
      badgeEl,
      highlightEl,
      offscreen: false,
    };
    sentPins.set(view.pinId, sp);
    return sp;
  }

  function setAgentStatus(status: AgentStatusPayload): void {
    if (!status || typeof status !== 'object') return;
    sendFailed = status.state === 'error';
    if (sendFailed) restoreDrafts();
    if (status.summary) showToast(status.summary);
    updatePillUi();
  }

  function setTool(next: ToolMode): void {
    if (next !== 'element' && next !== 'region' && next !== 'draw' && next !== 'interact') return;
    if (tool === 'draw' && next !== 'draw') finishDrawing();
    tool = next;
    hideHover();
    updatePillUi();
  }

  /** Select a tool here and in every other frame of the page. */
  function pickTool(next: ToolMode): void {
    setTool(next);
    emit('tool_changed', { tool: next });
  }

  function togglePinsVisibility(): void {
    pinsVisible = !pinsVisible;
    hidePinTooltip();
    for (const rec of pins.values()) {
      positionPinElements(rec);
    }
    for (const sp of sentPins.values()) positionSentPinElements(sp);
    updatePillUi();
    showToast(pinsVisible ? 'Pins visible' : 'Pins hidden');
  }

  /** ferridriver holds the page: its timers live in the page's own world. */
  function askForFlow(action: 'stop' | 'recent'): void {
    awaitsFlow = true;
    emit('flow', { action });
  }

  /** Start recording, which leaves the page to the person, or end it and look at the steps. */
  function toggleRecording(): void {
    if (recording !== null) {
      askForFlow('stop');
      return;
    }
    if (activePinId !== null) dismissPopoverSmart();
    flowCard?.close();
    emit('flow', { action: 'start' });
  }

  function setRecording(steps: number | null): void {
    const was = recording;
    recording = steps;
    if ((was === null) === (steps === null)) return;
    if (steps === null) awaitsFlow = true;
    setTool(steps === null ? 'element' : 'interact');
    announce(steps === null ? 'Recording ended' : 'Recording what you do');
  }

  function openFlow(pin: StagedPin): void {
    if (!isTopFrame || !flowCard || !pin.flow) return;
    if (activePinId !== null) dismissPopoverSmart();
    drawerOpen = false;
    flowCard.open(pin.pinId, pin.number, pin.note, pin.flow);
    placeFlowCard();
    updatePillUi();
  }

  function placeFlowCard(): void {
    if (flowCard?.pinId) placeAtDock(flowCard.root);
  }

  function toggleFreeze(): void {
    frozen = !frozen;
    if (!emit('freeze_toggle', { frozen })) frozen = false;
    showToast(frozen ? 'Page frozen: timers, animations and menus hold still' : 'Page goes on');
    updatePillUi();
  }

  // ---- Freehand drawing ----

  function drawStroke(stroke: [number, number][]): void {
    const line = drawLayer?.lastElementChild;
    line?.setAttribute('points', stroke.map(([x, y]) => `${x},${y}`).join(' '));
  }

  function beginStroke(x: number, y: number): void {
    if (drawTimer !== null) clearTimeout(drawTimer);
    drawTimer = null;
    if (drawing.length >= MAX_STROKES) {
      finishDrawing();
      return;
    }
    drawingStroke = true;
    drawing.push([[x, y]]);
    drawLayer?.classList.remove('fd-hidden');
    drawLayer?.appendChild(document.createElementNS(SVG_NS, 'polyline'));
  }

  function extendStroke(x: number, y: number): void {
    const stroke = drawing[drawing.length - 1];
    if (!drawingStroke || !stroke || stroke.length >= MAX_STROKE_POINTS) return;
    const [lastX, lastY] = stroke[stroke.length - 1];
    if (Math.hypot(x - lastX, y - lastY) < 3) return;
    stroke.push([Math.round(x * 10) / 10, Math.round(y * 10) / 10]);
    drawStroke(stroke);
  }

  function endStroke(): void {
    if (!drawingStroke) return;
    drawingStroke = false;
    drawTimer = setTimeout(finishDrawing, DRAW_PAUSE_MS);
  }

  function clearDrawing(): void {
    if (drawTimer !== null) clearTimeout(drawTimer);
    drawTimer = null;
    drawingStroke = false;
    drawing = [];
    if (drawLayer) {
      drawLayer.textContent = '';
      drawLayer.classList.add('fd-hidden');
    }
  }

  /** Turn what was drawn into a pin on the area it covers. */
  function finishDrawing(): void {
    const strokes = drawing.filter(stroke => stroke.length > 1);
    clearDrawing();
    if (strokes.length === 0 || !host) return;
    const xs = strokes.flat().map(([x]) => x);
    const ys = strokes.flat().map(([, y]) => y);
    const rect = {
      x: Math.min(...xs),
      y: Math.min(...ys),
      width: Math.max(1, Math.max(...xs) - Math.min(...xs)),
      height: Math.max(1, Math.max(...ys) - Math.min(...ys)),
    };
    const center = { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
    dropPin({
      kind: 'region',
      el: deepElementFromPoint(center.x, center.y),
      clientX: center.x,
      clientY: center.y,
      rect,
      regionChildren: collectRegionChildren(rect, host),
      strokes,
    });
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
    endPopoverDrag();
    if (draggingPill) {
      draggingPill = false;
    }
    if (draggingRegion) {
      draggingRegion = false;
      regionBox?.classList.add('fd-hidden');
    }
    endStroke();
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
    followModalDialog();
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
    if (!activePinId && !drawerOpen && !menuOpen && !flowCard?.pinId) return;
    if (!host || !isOwnEvent(e)) return;
    if (e.type === 'pointerdown' && e instanceof PointerEvent && shadow) {
      const hit = shadow.elementFromPoint(e.clientX, e.clientY);
      if (menuOpen && !hit?.closest('.fd-menu, .fd-menu-trigger')) closeMenu();
      if (hit?.closest('.fd-drag-handle')) {
        startPillDrag(e);
      } else if (hit?.closest('.fd-pop-head') && !hit.closest('button')) {
        e.preventDefault();
        startPopoverDrag(e);
      }
    }
    e.stopImmediatePropagation();
  }

  function startPopoverDrag(e: PointerEvent): void {
    if (!popoverEl) return;
    const r = popoverEl.getBoundingClientRect();
    popDragOffset = { x: e.clientX - r.left, y: e.clientY - r.top };
    popDragged = true;
    popoverEl.classList.add('fd-pop-dragging');
  }

  function endPopoverDrag(): void {
    if (!popDragOffset || !popoverEl) return;
    popDragOffset = null;
    popoverEl.classList.remove('fd-pop-dragging');
    // It stays where it was let go, not where the pointer pulled it past the edge.
    popPlace = { left: popoverEl.offsetLeft, top: popoverEl.offsetTop };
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
    if (!takesInput(e)) return;

    if (popDragOffset) {
      popPlace = { left: e.clientX - popDragOffset.x, top: e.clientY - popDragOffset.y };
      settlePopover();
      return;
    }

    if (draggingPill) {
      pillPos = {
        left: e.clientX - pillDragOffsetX,
        top: e.clientY - pillDragOffsetY,
      };
      positionPill();
      return;
    }

    if (drawingStroke) {
      for (const point of e.getCoalescedEvents?.() ?? [e]) extendStroke(point.clientX, point.clientY);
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

  /** Cmd+click on a Mac, where Ctrl+click is the context menu, and Ctrl+click elsewhere. */
  function addsElement(e: MouseEvent): boolean {
    return IS_MAC ? e.metaKey : e.ctrlKey;
  }

  function onPointerDown(e: PointerEvent): void {
    if (!takesInput(e)) return;
    if (e.button !== 0) return;
    swallowClick = false;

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

    if (activePinId !== null && addsElement(e) && tool === 'element') {
      e.preventDefault();
      e.stopImmediatePropagation();
      swallowClick = true;
      const el = deepElementFromPoint(e.clientX, e.clientY);
      if (el) toggleRelated(el);
      return;
    }

    if (activePinId !== null) {
      // Clicking outside the popover smart-closes (deletes untouched ghost pin or saves draft) without leaking click.
      e.preventDefault();
      e.stopImmediatePropagation();
      swallowClick = true;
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

    if (tool === 'draw') {
      e.preventDefault();
      e.stopImmediatePropagation();
      swallowClick = true;
      beginStroke(e.clientX, e.clientY);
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
    if (!e.isTrusted || yieldTimer !== null) return;

    endPopoverDrag();
    if (draggingPill) {
      draggingPill = false;
      return;
    }

    if (drawingStroke) {
      e.preventDefault();
      e.stopImmediatePropagation();
      endStroke();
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
    if (!takesInput(e)) return;
    if (isOwnEvent(e)) return;

    if (swallowClick) {
      swallowClick = false;
      e.preventDefault();
      e.stopImmediatePropagation();
      return;
    }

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

    if (tool === 'draw') {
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
    if (!takesInput(e)) return;
    if (isOwnEvent(e)) return;
    if (isEffectiveInteract()) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  }

  function typingInHud(): boolean {
    const active = shadow?.activeElement;
    return !!active && active.matches('textarea, input');
  }

  function isTypingInAnyInput(e: KeyboardEvent): boolean {
    if (typingInHud()) return true;
    // The path reaches into the page's own open shadow roots; `target` stops at the host.
    const target = e.composedPath()[0];
    if (!(target instanceof Element) || target === host) return false;
    return target.matches('input, textarea, select') || (target as HTMLElement).isContentEditable === true;
  }

  function walkFrom(from: Element | null, key: string): Element | null {
    const seen = (el: Element | null): el is Element => {
      if (!el || el === host) return false;
      const { width, height } = el.getBoundingClientRect();
      return width > 0 && height > 0;
    };
    if (!from?.isConnected) return [...document.body.children].find(seen) ?? null;
    const step = key === 'ArrowLeft' ? 'previousElementSibling' : 'nextElementSibling';
    let el = from[step];
    while (el && !seen(el)) el = el[step];
    return el;
  }

  /** Tell people who listen instead of look. */
  function announce(text: string): void {
    if (liveRegion) liveRegion.textContent = text;
  }

  function toggleHelp(open?: boolean): void {
    if (!helpEl) return;
    const show = open ?? helpEl.classList.contains('fd-hidden');
    helpEl.classList.toggle('fd-hidden', !show);
    if (!show) return;
    toastEl?.classList.remove('fd-toast-show');
    helpEl.querySelector('button')?.focus();
  }

  function onKeyDown(e: KeyboardEvent): void {
    if (!e.isTrusted || yieldTimer !== null) return;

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

    // While recording the page has all other keys.
    if (e.altKey && e.shiftKey && e.code === 'KeyS') {
      e.preventDefault();
      e.stopImmediatePropagation();
      toggleRecording();
      return;
    }

    if (e.key === 'Alt') {
      if (!altHeld) {
        altHeld = true;
        hideHover();
        updatePillUi();
      }
      return;
    }

    const inTextarea = shadow?.activeElement === popTextarea;
    const typingInPage = !typingInHud() && isTypingInAnyInput(e);

    // Cmd/Ctrl+Enter submits the batch from the composer too, but a form keeps its own.
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter' && !typingInPage) {
      e.preventDefault();
      e.stopImmediatePropagation();
      submitBatch();
      return;
    }

    // Cmd/Ctrl+Z undoes last pin when not actively editing non-empty note text.
    if ((e.metaKey || e.ctrlKey) && !e.shiftKey && e.key.toLowerCase() === 'z' && !typingInPage) {
      if (!typingInHud() || (inTextarea && popTextarea && popTextarea.value.length === 0)) {
        e.preventDefault();
        e.stopImmediatePropagation();
        undoLastPin();
        return;
      }
    }

    if (e.key === 'Escape') {
      if (helpEl && !helpEl.classList.contains('fd-hidden')) {
        e.preventDefault();
        e.stopImmediatePropagation();
        toggleHelp(false);
        return;
      }
      if (drawing.length > 0) {
        e.preventDefault();
        e.stopImmediatePropagation();
        clearDrawing();
        return;
      }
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
      if (flowCard?.pinId) {
        e.preventDefault();
        e.stopImmediatePropagation();
        flowCard.close();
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
      // While interacting, the page gets its own shortcuts; only the way back is ours.
      if (tool === 'interact' && k !== 'i') return;
      if (k === 'e') {
        e.preventDefault();
        e.stopImmediatePropagation();
        pickTool('element');
        return;
      }
      if (k === 's') {
        e.preventDefault();
        e.stopImmediatePropagation();
        toggleRecording();
        return;
      }
      if (k === 'r') {
        e.preventDefault();
        e.stopImmediatePropagation();
        pickTool('region');
        return;
      }
      if (k === 'i') {
        e.preventDefault();
        e.stopImmediatePropagation();
        pickTool(tool === 'interact' ? 'element' : 'interact');
        return;
      }
      if (k === 'd') {
        e.preventDefault();
        e.stopImmediatePropagation();
        pickTool('draw');
        return;
      }
      if (e.key === '?') {
        e.preventDefault();
        e.stopImmediatePropagation();
        toggleHelp();
        return;
      }
      if (e.key === 'Enter' && drawing.length > 0) {
        e.preventDefault();
        e.stopImmediatePropagation();
        finishDrawing();
        return;
      }
      if (e.key === 'Enter' && tool === 'element' && hoveredEl?.isConnected && !shadowHasActiveElement()) {
        e.preventDefault();
        e.stopImmediatePropagation();
        const rect = rectFromDom(hoveredEl.getBoundingClientRect());
        dropPin({
          kind: 'element',
          el: hoveredEl,
          clientX: rect.x + rect.width / 2,
          clientY: rect.y + rect.height / 2,
          rect,
        });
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
        toggleFreeze();
        return;
      }
    }

    // Pick with the keyboard: the arrows walk the document, Enter pins.
    if (
      activePinId === null &&
      tool === 'element' &&
      !isEffectiveInteract() &&
      e.key.startsWith('Arrow') &&
      !e.metaKey &&
      !e.ctrlKey &&
      !isTypingInAnyInput(e) &&
      !shadowHasActiveElement() &&
      (!hoveredEl || e.key === 'ArrowLeft' || e.key === 'ArrowRight')
    ) {
      const next = walkFrom(hoveredEl, e.key);
      if (next) {
        e.preventDefault();
        e.stopImmediatePropagation();
        hoveredEl = next;
        hoverNudgeStack = [];
        next.scrollIntoView({ block: 'nearest', inline: 'nearest' });
        renderHover(next);
        announce(`${crumbLabel(next)} ${truncateText(next.textContent, 60) ?? ''}`);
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
    if (!e.isTrusted || yieldTimer !== null) return;
    if (e.key === 'Alt' && altHeld) {
      altHeld = false;
      updatePillUi();
    }
  }

  /** Open menus close when the pointer leaves them, which it does on its way to the dock. */
  function guardFrozen(e: Event): void {
    if (!frozen || !e.isTrusted || !isHudActive() || yieldTimer !== null || isOwnEvent(e)) return;
    if (isEffectiveInteract()) return;
    e.stopImmediatePropagation();
  }

  function onWindowBlur(): void {
    cancelActiveDrags();
  }

  function onSelectionChange(): void {
    if (!isHudActive()) return;
    updateSelectionChip();
  }

  function buildHelp(): HTMLDivElement {
    const mod = IS_MAC ? '⌘' : 'Ctrl';
    const alt = IS_MAC ? '⌥' : 'Alt';
    const shortcuts: [keys: string, what: string][] = [
      ['Click', 'Pin an element'],
      [`${mod}+Click`, 'Add an element to the open note'],
      ['← → ↑ ↓, then ↵', 'Pick and pin with the keyboard'],
      [`${alt}+↑ / ${alt}+↓`, 'Move the pin to the parent or child'],
      ['R, or Shift+Drag', 'Pin an area'],
      ['D', 'Draw'],
      [`I, or hold ${alt}`, 'Use the page itself'],
      [`S, or ${RECORD_SHORTCUT}`, 'Record what you do, step by step'],
      ['F', 'Freeze the page'],
      ['H', 'Hide or show pins'],
      [SEND_SHORTCUT, 'Send everything'],
      [`${mod}+Z`, 'Remove the last pin'],
      [`${alt}+Shift+A`, 'Hide or show all of this'],
      ['Esc', 'Close or cancel'],
    ];
    const help = document.createElement('div');
    help.className = 'fd-help fd-hidden';
    help.setAttribute('role', 'dialog');
    help.setAttribute('aria-label', 'Keyboard shortcuts');
    const head = document.createElement('div');
    head.className = 'fd-help-head';
    head.textContent = 'Keyboard shortcuts';
    const close = document.createElement('button');
    close.type = 'button';
    close.className = 'fd-btn fd-btn-icon';
    close.title = 'Close (Esc)';
    close.appendChild(makeIcon('x', 14));
    close.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      toggleHelp(false);
    });
    head.appendChild(close);
    const list = document.createElement('dl');
    for (const [keys, what] of shortcuts) {
      const term = document.createElement('dt');
      term.textContent = keys;
      const text = document.createElement('dd');
      text.textContent = what;
      list.append(term, text);
    }
    help.append(head, list);
    return help;
  }

  function buildHint(): HTMLDivElement {
    const hint = document.createElement('div');
    hint.className = 'fd-hint';
    const text = document.createElement('span');
    text.textContent = 'Click anything on the page to leave your agent a note about it. Press ? for more.';
    const ok = document.createElement('button');
    ok.type = 'button';
    ok.className = 'fd-btn fd-btn-secondary';
    ok.textContent = 'Got it';
    ok.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      dismissHint();
    });
    hint.append(text, ok);
    return hint;
  }

  function dismissHint(): void {
    if (!hintEl) return;
    hintEl.remove();
    hintEl = null;
    config.showHint = false;
    emit('hint_seen');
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
    popHead.title = 'Drag to move';

    const popMeta = document.createElement('div');
    popMeta.className = 'fd-pop-meta';
    popDimsEl = document.createElement('span');
    popDimsEl.className = 'fd-pop-dims';
    popWarnEl = document.createElement('span');
    popWarnEl.className = 'fd-target-warn fd-hidden';
    popWarnEl.title = 'Smaller than 44px: hard to hit with a finger';
    popWarnEl.append(makeIcon('alert', 10), 'small target');
    popProvEl = document.createElement('span');
    popProvEl.className = 'fd-pop-prov';
    popMeta.append(popDimsEl, popWarnEl, popProvEl);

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
    popTextarea.placeholder = 'What should change?';
    popTextarea.rows = 3;
    popTextarea.setAttribute('aria-label', 'Note');
    popTextarea.addEventListener('input', () => {
      activePinTouched = true;
    });
    popTextarea.addEventListener('keydown', e => {
      if (!e.isTrusted) return;
      // An input method confirms its suggestion with Enter.
      if (e.isComposing) return;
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
    relatedChip = document.createElement('button');
    relatedChip.type = 'button';
    relatedChip.className = 'fd-related-chip fd-hidden';
    relatedChip.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      const rec = activePinId ? pins.get(activePinId) : undefined;
      if (!rec) return;
      for (const related of rec.related.splice(0)) related.box.remove();
      relatedChanged(rec);
      popTextarea?.focus();
    });
    popProvEl.before(relatedChip);
    editPanel = createEditPanel(() => {
      const rec = activePinId ? pins.get(activePinId) : undefined;
      if (!rec) return;
      activePinTouched = true;
      emitPinUpdated(rec);
      scheduleReposition();
    });

    popoverEl.setAttribute('role', 'dialog');
    popoverEl.setAttribute('aria-label', 'Note for the agent');
    editPanel.root.addEventListener('toggle', () => {
      if (editPanel?.root instanceof HTMLDetailsElement && editPanel.root.open) uncoverTarget();
    });
    popoverEl.append(popHead, popMeta, intentsRow, popTextarea, editPanel.root, popFoot);
    popoverSizes = new ResizeObserver(() => settlePopover(true));
    popoverSizes.observe(popoverEl);

    drawLayer = document.createElementNS(SVG_NS, 'svg');
    drawLayer.setAttribute('class', 'fd-draw-layer fd-hidden');
    liveRegion = document.createElement('div');
    liveRegion.className = 'fd-sr-only';
    liveRegion.setAttribute('aria-live', 'polite');
    root.append(drawLayer, liveRegion, hoverBox, haloBox, hoverTip, pinTooltip, regionBox, selectionChip, popoverEl);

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
        () => pickTool('element'),
      );

      btnRegion = makeToolBtn('region', 'Region', 'R', 'Capture region (R)', () => pickTool('region'));

      btnInteract = makeToolBtn(
        'hand',
        'Interact',
        'I',
        'Interact with page (I or hold Alt)',
        () => pickTool(tool === 'interact' ? 'element' : 'interact'),
      );

      btnDraw = makeToolBtn('pencil', 'Draw', 'D', 'Draw on the page (D)', () => pickTool('draw'));

      btnRecord = makeToolBtn('record', 'Record', 'S', `Record what you do (${RECORD_SHORTCUT})`, toggleRecording);
      btnRecord.classList.add('fd-btn-record');

      seg.append(btnElem, btnRegion, btnDraw, btnInteract, btnRecord);

      const sep2 = document.createElement('span');
      sep2.className = 'fd-sep';

      btnEye = document.createElement('button');
      btnEye.type = 'button';
      btnEye.className = 'fd-btn fd-btn-icon fd-btn-eye';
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
        toggleFreeze();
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
        if (menuOpen && drawerOpen) {
          drawerOpen = false;
          renderDrawer();
        }
        if (menuEl) {
          menuEl.classList.toggle('fd-hidden', !menuOpen);
          if (menuOpen) {
            updateMenuUi();
            positionMenu();
            if (toastTimer !== null) placeToast();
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
        if (recording !== null) toggleRecording();
        else submitBatch();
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

      const mRecent = makeMenuItem('record', 'Report what just happened', () => {
        closeMenu();
        askForFlow('recent');
      });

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
          for (const sp of sentPins.values()) positionSentPinElements(sp);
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

      const mHelp = makeMenuItem('help', 'Keyboard shortcuts', () => {
        closeMenu();
        toggleHelp(true);
      });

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

      menuEl.append(mRecent.btn, menuCopyBtn, menuClearBtn, menuSentBtn, menuThemeBtn, mHelp.btn, menuSep, menuCloseBtn);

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

      helpEl = buildHelp();
      flowCard = createFlowCard(
        {
          changed: (pinId, note, flow) => emit('pin_updated', { pinId, intent: 'bug', note, edits: [], flow }),
          send: submitBatch,
          discard: pinId => emit('pin_deleted', { pinId }),
          closed: updatePillUi,
        },
        SEND_SHORTCUT,
      );
      root.append(pillWrap, menuEl, drawerEl, flowCard.root, helpEl, toastEl);
      if (config.showHint) {
        hintEl = buildHint();
        pillWrap.prepend(hintEl);
      }
    }

    for (const btn of root.querySelectorAll('button[title]')) {
      btn.setAttribute('aria-label', btn.getAttribute('title') ?? '');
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

  /** Where the host has to be to work: everything outside a modal dialog is inert. */
  function hostHome(): Element | null {
    const modals = document.querySelectorAll('dialog:modal');
    return modals[modals.length - 1] ?? document.documentElement;
  }

  /** Move into a modal dialog the page opened, and back out when it closes. */
  function followModalDialog(): void {
    const home = hostHome();
    if (!host || !home || destroyed || (host.isConnected && host.parentNode === home)) return;
    const focused = shadow?.activeElement;
    withInternalMutation(() => home.appendChild(host!));
    promotePopover();
    startTamperObservers();
    if (focused instanceof HTMLElement) focused.focus({ preventScroll: true });
  }

  function startTamperObservers(): void {
    docObserver?.disconnect();
    hostObserver?.disconnect();
    if (!document.documentElement || !host) return;

    const homeElement = host.parentElement;
    docObserver = new MutationObserver(records => {
      if (internalMutating || destroyed || !host) return;
      if (records.some(record => record.attributeName === 'data-fd-yield')) {
        yieldInput(Number(document.documentElement.getAttribute('data-fd-yield')?.split(':')[1]) || 0);
      }
      if (!host.isConnected && homeElement !== document.documentElement) {
        // It left with the dialog it was in.
        followModalDialog();
        return;
      }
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
      watchRivals();
    });
    docObserver.observe(document.documentElement, {
      childList: true,
      attributes: true,
      attributeFilter: ['data-fd-capture', 'data-fd-yield'],
    });
    if (homeElement && homeElement !== document.documentElement) {
      docObserver.observe(homeElement, { childList: true });
    }

    hostObserver = new MutationObserver(() => {
      if (internalMutating || destroyed || !host) return;
      const attrsTampered =
        host.getAttribute('popover') !== 'manual' ||
        host.getAttribute('aria-hidden') !== 'true' ||
        host.getAttribute('data-fd-internal') !== '1' ||
        host.hasAttribute('hidden');
      const expectedHidden = !isHudActive();
      const styleTampered = expectedHidden
        ? host.style.getPropertyValue('display') !== 'none'
        : host.style.getPropertyValue('display') === 'none' ||
          host.style.getPropertyValue('visibility') === 'hidden' ||
          (host.style.getPropertyValue('opacity') === '0') !== captureHidden;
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
    watchRivals();
    updatePillUi();
    // Hot reloads and client-side re-renders move pinned elements without a scroll.
    repositionTimer ??= setInterval(() => {
      if (isHudActive() && (pins.size > 0 || sentPins.size > 0)) scheduleReposition();
      if (isHudActive()) {
        followModalDialog();
        if (stagedPins.some(p => !pins.has(p.pinId))) {
          const before = pinOrder.length;
          adoptStaged();
          if (pinOrder.length !== before) renumberPins();
        }
      }
    }, RELOOKUP_INTERVAL_MS);

    if (typeof ResizeObserver !== 'undefined') {
      resizeObserver?.disconnect();
    popoverSizes?.disconnect();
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
    // After the HUD's own listeners, before any of the page's.
    for (const type of FROZEN_EVENTS) window.addEventListener(type, guardFrozen, true);
    window.addEventListener('scroll', onPageScroll, { capture: true, passive: true });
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
    for (const type of FROZEN_EVENTS) window.removeEventListener(type, guardFrozen, true);
    window.removeEventListener('scroll', onPageScroll, true);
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
      if (activePinId !== null) dismissPopoverSmart();
      if (frozen && isTopFrame) toggleFreeze();
      clearDrawing();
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
      if (!hidden) pictureTaken();
      // Flush style synchronously so Chromium paints the clean frame before Page.captureScreenshot.
      void host.offsetWidth;
    }
  }

  /**
   * Give way to a HUD mounted later. `ferridriver annotate` and an MCP server attached to
   * the same browser each mount one, and both would react to every click.
   */
  function watchRivals(): void {
    rivalObserver?.disconnect();
    if (!host || !host.isConnected) return;
    rivalObserver ??= new MutationObserver(watchRivals);
    let yields = false;
    // Another process's script may be taking a picture without having a HUD of its own here.
    let capturing = document.documentElement.hasAttribute('data-fd-capture');
    for (const el of document.querySelectorAll('[data-fd-internal][data-fd-since]')) {
      if (el === host || !OWN_TAG.test(el.tagName)) continue;
      rivalObserver.observe(el, { attributes: true, attributeFilter: ['data-fd-state', 'data-fd-capture'] });
      capturing ||= el.hasAttribute('data-fd-capture');
      const since = Number(el.getAttribute('data-fd-since'));
      const newer = since > mountedAt || (since === mountedAt && el.tagName > host.tagName);
      yields ||= newer && el.getAttribute('data-fd-state') === 'active';
    }
    if (capturing !== rivalCapturing) {
      rivalCapturing = capturing;
      applyVisibility();
    }
    if (yields === suspended) return;
    suspended = yields;
    setMode(mode);
    if (suspended && isTopFrame) emit('hud_suspended');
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
    if (drawTimer !== null) clearTimeout(drawTimer);
    for (const pin of [...pins.values(), ...sentPins.values()]) pin.edits?.revert();
    detachGlobalListeners();
    docObserver?.disconnect();
    hostObserver?.disconnect();
    resizeObserver?.disconnect();
    popoverSizes?.disconnect();
    mountWaitObserver?.disconnect();
    rivalObserver?.disconnect();
    if (repositionTimer !== null) clearInterval(repositionTimer);
    if (yieldTimer !== null) clearTimeout(yieldTimer);
    pinTargets.clear();
    pins.clear();
    pinOrder.length = 0;
    sentBatches = [];
    sentPins.clear();
    if (host) {
      withInternalMutation(() => {
        host!.remove();
      });
      host = null;
    }
    shadow = null;
    root = null;
    globalThis.__fdAnnotateCtrl = undefined;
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
    yieldInput,
    isYielding: () => yieldTimer !== null,
    showToast,
    setAgentStatus,
    takePinTarget(pinId: string, index = 0): Element | null {
      return pinTargets.get(pinId)?.[index] ?? null;
    },
    setTool,
    sync,
    getHostElement(): Element | null {
      return host;
    },
    destroy,
  };
}
