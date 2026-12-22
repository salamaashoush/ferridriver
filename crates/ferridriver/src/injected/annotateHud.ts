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

export interface AnnotateControllerApi {
  reconfigure(config: Partial<AnnotateConfig>): void;
  setMode(mode: HudMode, prompt?: string): void;
  setCaptureHidden(hidden: boolean): void;
  showToast(message: string): void;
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
}

const INTENTS: readonly AnnotationIntent[] = ['fix', 'layout', 'copy', 'bug', 'question'];
const MAX_PIN_TARGETS = 64;
const MAX_SETUP_STEPS = 3;
const MAX_TEXT_LEN = 300;
const MAX_OUTER_HTML_LEN = 800;
const MAX_SELECTED_TEXT_LEN = 500;
const MAX_REGION_CHILDREN = 12;

const HOST_STYLE_TEXT = [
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

function intersectRect(a: ViewportRect, b: ViewportRect): ViewportRect | null {
  const x1 = Math.max(a.x, b.x);
  const y1 = Math.max(a.y, b.y);
  const x2 = Math.min(a.x + a.width, b.x + b.width);
  const y2 = Math.min(a.y + a.height, b.y + b.height);
  if (x2 <= x1 || y2 <= y1) return null;
  return { x: x1, y: y1, width: x2 - x1, height: y2 - y1 };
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
  const all = document.querySelectorAll('button,a,input,select,textarea,h1,h2,h3,h4,h5,h6,img,svg,label,p,li,td,th,[role],[data-testid]');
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
  let altHeld = false;
  let animationsFrozen = false;
  let captureHidden = false;
  let tampered = false;
  let destroyed = false;
  let internalMutating = false;
  let nextPinSeq = 1;

  let host: HTMLElement | null = null;
  let shadow: ShadowRoot | null = null;
  let root: HTMLDivElement | null = null;
  let hoverBox: HTMLDivElement | null = null;
  let hoverTip: HTMLDivElement | null = null;
  let regionBox: HTMLDivElement | null = null;
  let regionDims: HTMLDivElement | null = null;
  let selectionChip: HTMLButtonElement | null = null;
  let pillWrap: HTMLDivElement | null = null;
  let promptBanner: HTMLDivElement | null = null;
  let dotEl: HTMLSpanElement | null = null;
  let modeLabelEl: HTMLSpanElement | null = null;
  let countEl: HTMLSpanElement | null = null;
  let btnElem: HTMLButtonElement | null = null;
  let btnRegion: HTMLButtonElement | null = null;
  let btnInteract: HTMLButtonElement | null = null;
  let btnFreeze: HTMLButtonElement | null = null;
  let btnCopy: HTMLButtonElement | null = null;
  let btnSubmit: HTMLButtonElement | null = null;
  let btnCancel: HTMLButtonElement | null = null;
  let popoverEl: HTMLDivElement | null = null;
  let popNumEl: HTMLSpanElement | null = null;
  let popTargetEl: HTMLSpanElement | null = null;
  let popTextarea: HTMLTextAreaElement | null = null;
  let popIntentBtns: HTMLButtonElement[] = [];
  let toastEl: HTMLDivElement | null = null;
  let toastTimer: ReturnType<typeof setTimeout> | null = null;

  let hoveredEl: Element | null = null;
  let hoverNudgeStack: Element[] = [];
  let activePinId: string | null = null;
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
  // Bounded FIFO map (max 64 entries) for Rust fallback DOM resolution.
  const pinTargets = new Map<string, Element>();
  const pendingSetupSteps: SetupStep[] = [];

  let docObserver: MutationObserver | null = null;
  let hostObserver: MutationObserver | null = null;
  let resizeObserver: ResizeObserver | null = null;
  let mountWaitObserver: MutationObserver | null = null;
  let rafId: number | null = null;
  let lastTamperEmitAt = 0;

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
    }, 2200);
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

  function updatePillUi(): void {
    if (!pillWrap || !isTopFrame) return;
    const active = isHudActive();
    pillWrap.classList.toggle('fd-hidden', !active);
    if (!active) return;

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
    if (dotEl) dotEl.classList.toggle('fd-dot-interact', interact);
    if (modeLabelEl) {
      modeLabelEl.textContent = interact ? 'INTERACT' : mode === 'collect' ? 'COLLECT' : 'ANNOTATE';
    }
    if (countEl) countEl.textContent = String(pinOrder.length);

    btnElem?.classList.toggle('fd-btn-active', !interact && tool === 'element');
    btnRegion?.classList.toggle('fd-btn-active', !interact && tool === 'region');
    btnInteract?.classList.toggle('fd-btn-active', interact);
    btnFreeze?.classList.toggle('fd-btn-active', animationsFrozen);

    if (btnSubmit) {
      btnSubmit.textContent = mode === 'collect' ? 'Send to Agent ⌘↵' : 'Queue ⌘↵';
      btnSubmit.disabled = pinOrder.length === 0;
    }
    if (btnCopy) {
      btnCopy.disabled = pinOrder.length === 0;
    }
    if (btnCancel) {
      btnCancel.title = mode === 'collect' ? 'Cancel annotation session' : 'Minimize HUD (Alt+Shift+A)';
    }

    positionPill();
  }

  function positionPill(): void {
    if (!pillWrap || !isTopFrame) return;
    if (!pillPos) {
      pillWrap.style.left = '50%';
      pillWrap.style.bottom = '18px';
      pillWrap.style.top = 'auto';
      pillWrap.style.transform = 'translateX(-50%)';
    } else {
      const rect = pillWrap.getBoundingClientRect();
      const maxX = Math.max(8, window.innerWidth - (rect.width || 360) - 8);
      const maxY = Math.max(8, window.innerHeight - (rect.height || 44) - 8);
      const clampedX = Math.min(Math.max(8, pillPos.left), maxX);
      const clampedY = Math.min(Math.max(8, pillPos.top), maxY);
      pillWrap.style.left = `${clampedX}px`;
      pillWrap.style.top = `${clampedY}px`;
      pillWrap.style.bottom = 'auto';
      pillWrap.style.transform = 'none';
    }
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
    hintSpan.textContent = '↑/↓ nudge · Alt interact';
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
    const left = Math.min(Math.max(8, rect.left + rect.width / 2 - 54), Math.max(8, window.innerWidth - 130));
    const top = rect.top > 38 ? rect.top - 34 : Math.min(window.innerHeight - 36, rect.bottom + 8);
    selectionChip.style.left = `${left}px`;
    selectionChip.style.top = `${top}px`;
    selectionChip.classList.remove('fd-hidden');
  }

  function positionPinElements(rec: PinRecord): void {
    let rect = rec.payload.rect;
    let dimmed = false;
    if (rec.elRef) {
      const el = rec.elRef.deref();
      if (el && el.isConnected) {
        const domRect = el.getBoundingClientRect();
        rect = rectFromDom(domRect);
        rec.payload.rect = rect;
        dimmed = isClippedByScrollAncestor(el, rect);
      } else {
        dimmed = true;
      }
    }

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

  function scheduleReposition(): void {
    if (rafId !== null || destroyed) return;
    rafId = requestAnimationFrame(() => {
      rafId = null;
      for (const rec of pins.values()) {
        positionPinElements(rec);
      }
      if (hoveredEl && hoveredEl.isConnected && !activePinId && tool === 'element' && !isEffectiveInteract()) {
        renderHover(hoveredEl);
      }
      if (activePinId) {
        const rec = pins.get(activePinId);
        if (rec) positionPopover(rec.payload.rect);
      }
      positionPill();
    });
  }

  function renderPinBadgeContent(rec: PinRecord): void {
    rec.badgeEl.textContent = '';
    const numSpan = document.createElement('span');
    numSpan.textContent = `#${rec.payload.number}`;
    rec.badgeEl.appendChild(numSpan);
    if (rec.previewLabel) {
      const prev = document.createElement('span');
      prev.className = 'fd-pin-preview';
      prev.textContent = rec.previewLabel;
      rec.badgeEl.appendChild(prev);
    }
  }

  function renumberPins(): void {
    pinOrder.forEach((id, idx) => {
      const rec = pins.get(id);
      if (!rec) return;
      rec.payload.number = idx + 1;
      renderPinBadgeContent(rec);
    });
    updatePillUi();
  }

  function positionPopover(targetRect: ViewportRect): void {
    if (!popoverEl) return;
    const popW = 316;
    const popH = popoverEl.getBoundingClientRect().height || 200;
    let left = targetRect.x + targetRect.width + 12;
    if (left + popW > window.innerWidth - 10) {
      left = targetRect.x - popW - 12;
    }
    if (left < 10) {
      left = Math.min(Math.max(10, targetRect.x), Math.max(10, window.innerWidth - popW - 10));
    }
    let top = targetRect.y;
    if (top + popH > window.innerHeight - 10) {
      top = Math.max(10, window.innerHeight - popH - 10);
    }
    popoverEl.style.left = `${left}px`;
    popoverEl.style.top = `${top}px`;
  }

  function syncPopoverIntent(intent: AnnotationIntent): void {
    for (const btn of popIntentBtns) {
      btn.classList.toggle('fd-intent-active', btn.dataset.intent === intent);
    }
  }

  function openPopoverForPin(pinId: string): void {
    const rec = pins.get(pinId);
    if (!rec || !popoverEl || !popNumEl || !popTargetEl || !popTextarea) return;
    activePinId = pinId;
    hideHover();
    hideSelectionChip();

    popNumEl.textContent = `#${rec.payload.number}`;
    const targetName =
      rec.previewLabel ||
      (rec.payload.kind === 'region'
        ? `region ${Math.round(rec.payload.rect.width)}×${Math.round(rec.payload.rect.height)}`
        : `<${rec.payload.tag}> ${Math.round(rec.payload.rect.width)}×${Math.round(rec.payload.rect.height)}`);
    popTargetEl.textContent = targetName;
    popTextarea.value = rec.payload.note;
    syncPopoverIntent(rec.payload.intent);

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
    }
  }

  function closePopover(): void {
    activePinId = null;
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
    renumberPins();
    emit('pin_deleted', { pinId });
  }

  function undoLastPin(): void {
    const lastId = pinOrder[pinOrder.length - 1];
    if (!lastId) return;
    deletePin(lastId);
    showToast('Removed last pin');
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

    rec.elRef = makeWeakRef(next);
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

    if (popTargetEl) {
      popTargetEl.textContent = `<${rec.payload.tag}> ${Math.round(r.width)}×${Math.round(r.height)}`;
    }
    positionPinElements(rec);
    positionPopover(r);
    emitPinUpdated(rec);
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
    badgeEl.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.preventDefault();
      e.stopPropagation();
      openPopoverForPin(pinId);
    });

    root.append(highlightEl, badgeEl);

    const rec: PinRecord = {
      payload,
      elRef: el ? makeWeakRef(el) : undefined,
      badgeEl,
      highlightEl,
      nudgeStack: [],
    };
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
    openPopoverForPin(pinId);
  }

  function submitBatch(): void {
    saveActivePopoverNote(true);
    if (pinOrder.length === 0) return;
    const orderedPins = pinOrder
      .map(id => pins.get(id)?.payload)
      .filter((p): p is PinPayload => p !== undefined);
    emit('batch_submit', {
      mode,
      pins: orderedPins,
    });
    showToast(mode === 'collect' ? `Sent ${orderedPins.length} pin(s) to agent` : `Queued ${orderedPins.length} pin(s)`);
    if (mode === 'enable') {
      // Clear visual pins after queuing in Mode B so user can start fresh batch.
      clearAllPins();
    }
  }

  function clearAllPins(): void {
    closePopover();
    for (const rec of pins.values()) {
      rec.badgeEl.remove();
      rec.highlightEl.remove();
    }
    pins.clear();
    pinOrder.length = 0;
    pinTargets.clear();
    updatePillUi();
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
    if (!activePinId || !host) return;
    if (!isOwnEvent(e)) return;
    // Allow pill dragging if user pressed on the drag handle inside our shadow root.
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
    if (isOwnEvent(e)) return;

    if (activePinId !== null) {
      // Clicking outside the popover saves and closes it without leaking click to page.
      e.preventDefault();
      e.stopImmediatePropagation();
      saveActivePopoverNote(true);
      return;
    }

    if (isEffectiveInteract()) {
      return;
    }

    if (tool === 'region' && regionBox && regionDims) {
      e.preventDefault();
      e.stopImmediatePropagation();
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
          label: truncateText((target as HTMLElement).innerText || target.getAttribute('aria-label') || target.tagName.toLowerCase(), 48),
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

    if (tool === 'element') {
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
    } else if (tool === 'region') {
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
      if (activePinId !== null) {
        e.preventDefault();
        e.stopImmediatePropagation();
        closePopover();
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
    if (altHeld) {
      altHeld = false;
      updatePillUi();
    }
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

    hoverBox = document.createElement('div');
    hoverBox.className = 'fd-hover-box fd-hidden';

    hoverTip = document.createElement('div');
    hoverTip.className = 'fd-hover-tip fd-hidden';

    regionBox = document.createElement('div');
    regionBox.className = 'fd-region-box fd-hidden';
    regionDims = document.createElement('div');
    regionDims.className = 'fd-region-dims';
    regionBox.appendChild(regionDims);

    selectionChip = document.createElement('button');
    selectionChip.type = 'button';
    selectionChip.className = 'fd-selection-chip fd-hidden';
    selectionChip.textContent = '📌 Pin selection';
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

    // Inline note popover
    popoverEl = document.createElement('div');
    popoverEl.className = 'fd-popover fd-hidden';

    const popHead = document.createElement('div');
    popHead.className = 'fd-pop-head';

    const popTitle = document.createElement('div');
    popTitle.className = 'fd-pop-title';
    popNumEl = document.createElement('span');
    popNumEl.className = 'fd-pop-num';
    popTargetEl = document.createElement('span');
    popTargetEl.className = 'fd-pop-target';
    popTitle.append(popNumEl, popTargetEl);

    const popActions = document.createElement('div');
    popActions.className = 'fd-pop-actions';

    const btnNudgeUp = document.createElement('button');
    btnNudgeUp.type = 'button';
    btnNudgeUp.className = 'fd-btn fd-btn-icon';
    btnNudgeUp.title = 'Select parent element (Alt+↑)';
    btnNudgeUp.textContent = '↑';
    btnNudgeUp.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      nudgeActivePin('up');
    });

    const btnNudgeDown = document.createElement('button');
    btnNudgeDown.type = 'button';
    btnNudgeDown.className = 'fd-btn fd-btn-icon';
    btnNudgeDown.title = 'Select child element (Alt+↓)';
    btnNudgeDown.textContent = '↓';
    btnNudgeDown.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      nudgeActivePin('down');
    });

    const btnPopClose = document.createElement('button');
    btnPopClose.type = 'button';
    btnPopClose.className = 'fd-btn fd-btn-icon';
    btnPopClose.title = 'Close (Esc)';
    btnPopClose.textContent = '×';
    btnPopClose.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      saveActivePopoverNote(true);
    });

    popActions.append(btnNudgeUp, btnNudgeDown, btnPopClose);
    popHead.append(popTitle, popActions);

    const intentsRow = document.createElement('div');
    intentsRow.className = 'fd-intents';
    popIntentBtns = INTENTS.map(intent => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'fd-intent';
      b.dataset.intent = intent;
      b.textContent = intent;
      b.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        if (!activePinId) return;
        const rec = pins.get(activePinId);
        if (!rec) return;
        rec.payload.intent = intent;
        syncPopoverIntent(intent);
        emitPinUpdated(rec);
      });
      intentsRow.appendChild(b);
      return b;
    });

    popTextarea = document.createElement('textarea');
    popTextarea.className = 'fd-textarea';
    popTextarea.placeholder = 'Describe the change… (Enter to save, Shift+Enter newline)';
    popTextarea.addEventListener('keydown', e => {
      if (!e.isTrusted) return;
      if (e.key === 'Enter' && !e.shiftKey && !e.metaKey && !e.ctrlKey) {
        e.preventDefault();
        e.stopPropagation();
        saveActivePopoverNote(true);
      } else if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        closePopover();
      }
    });

    const popFoot = document.createElement('div');
    popFoot.className = 'fd-pop-foot';
    const popHint = document.createElement('span');
    popHint.className = 'fd-pop-hint';
    popHint.textContent = '↵ save · ⇧↵ newline · Esc close';

    const popBtns = document.createElement('div');
    popBtns.className = 'fd-pop-btns';

    const btnPopDelete = document.createElement('button');
    btnPopDelete.type = 'button';
    btnPopDelete.className = 'fd-btn fd-btn-danger';
    btnPopDelete.textContent = 'Delete';
    btnPopDelete.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      if (activePinId) deletePin(activePinId);
    });

    const btnPopSave = document.createElement('button');
    btnPopSave.type = 'button';
    btnPopSave.className = 'fd-btn fd-btn-primary';
    btnPopSave.textContent = 'Save';
    btnPopSave.addEventListener('click', e => {
      if (!e.isTrusted) return;
      e.stopPropagation();
      saveActivePopoverNote(true);
    });

    popBtns.append(btnPopDelete, btnPopSave);
    popFoot.append(popHint, popBtns);
    popoverEl.append(popHead, intentsRow, popTextarea, popFoot);

    root.append(hoverBox, hoverTip, regionBox, selectionChip, popoverEl);

    if (isTopFrame) {
      pillWrap = document.createElement('div');
      pillWrap.className = 'fd-pill-wrap';

      promptBanner = document.createElement('div');
      promptBanner.className = 'fd-prompt-banner fd-hidden';

      const pill = document.createElement('div');
      pill.className = 'fd-pill';

      const handle = document.createElement('div');
      handle.className = 'fd-drag-handle';
      handle.title = 'Drag toolbar';
      handle.addEventListener('pointerdown', e => {
        if (!e.isTrusted || e.button !== 0) return;
        e.preventDefault();
        e.stopPropagation();
        startPillDrag(e);
      });

      dotEl = document.createElement('span');
      dotEl.className = 'fd-dot';
      modeLabelEl = document.createElement('span');
      modeLabelEl.className = 'fd-mode-label';
      handle.append(dotEl, modeLabelEl);

      countEl = document.createElement('span');
      countEl.className = 'fd-count';
      countEl.textContent = '0';

      const sep1 = document.createElement('span');
      sep1.className = 'fd-sep';

      const seg = document.createElement('div');
      seg.className = 'fd-seg';

      btnElem = document.createElement('button');
      btnElem.type = 'button';
      btnElem.className = 'fd-btn';
      btnElem.textContent = 'Element';
      btnElem.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        tool = 'element';
        updatePillUi();
      });

      btnRegion = document.createElement('button');
      btnRegion.type = 'button';
      btnRegion.className = 'fd-btn';
      btnRegion.textContent = 'Region';
      btnRegion.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        tool = 'region';
        hideHover();
        updatePillUi();
      });

      btnInteract = document.createElement('button');
      btnInteract.type = 'button';
      btnInteract.className = 'fd-btn';
      btnInteract.title = 'Interact with page (or hold Alt)';
      btnInteract.textContent = 'Interact';
      btnInteract.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        tool = tool === 'interact' ? 'element' : 'interact';
        hideHover();
        updatePillUi();
      });

      seg.append(btnElem, btnRegion, btnInteract);

      const sep2 = document.createElement('span');
      sep2.className = 'fd-sep';

      btnFreeze = document.createElement('button');
      btnFreeze.type = 'button';
      btnFreeze.className = 'fd-btn';
      btnFreeze.title = 'Freeze CSS & Web Animations';
      btnFreeze.textContent = '❄ Freeze';
      btnFreeze.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        toggleFreezeAnimations();
      });

      btnCopy = document.createElement('button');
      btnCopy.type = 'button';
      btnCopy.className = 'fd-btn';
      btnCopy.title = 'Copy annotations as Markdown';
      btnCopy.textContent = 'Copy MD';
      btnCopy.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        void copyMarkdown();
      });

      btnSubmit = document.createElement('button');
      btnSubmit.type = 'button';
      btnSubmit.className = 'fd-btn fd-btn-primary';
      btnSubmit.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        submitBatch();
      });

      btnCancel = document.createElement('button');
      btnCancel.type = 'button';
      btnCancel.className = 'fd-btn fd-btn-icon';
      btnCancel.textContent = '×';
      btnCancel.addEventListener('click', e => {
        if (!e.isTrusted) return;
        e.stopPropagation();
        if (mode === 'collect') {
          closePopover();
          emit('batch_cancel', { mode });
        } else {
          setMode('idle', config.prompt);
          emit('hud_toggle', { active: false });
        }
      });

      pill.append(handle, countEl, sep1, seg, sep2, btnFreeze, btnCopy, btnSubmit, btnCancel);
      pillWrap.append(promptBanner, pill);

      toastEl = document.createElement('div');
      toastEl.className = 'fd-toast';

      root.append(pillWrap, toastEl);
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
        emit('tamper_detected', { reason: 'host_removed' });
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
      // Fallback if attachShadow was somehow blocked/hijacked.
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
      hideSelectionChip();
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
    if (!rec) return;
    rec.previewLabel = label;
    renderPinBadgeContent(rec);
    if (activePinId === pinId && popTargetEl) {
      popTargetEl.textContent = label;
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
