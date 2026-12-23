/** Changes a person tries on the live page, and the panel they try them with. */

export interface PinEdit {
  property: string;
  before: string;
  after: string;
}

interface Original {
  inline: string;
  priority: string;
  before: string;
}

/** The element's own text, when it is a single run: the only text safe to replace. */
function ownText(el: Element): Text | null {
  const own = [...el.childNodes].filter((n): n is Text => n.nodeType === Node.TEXT_NODE && !!n.nodeValue?.trim());
  return own.length === 1 ? own[0] : null;
}

type Styled = Element & ElementCSSInlineStyle;

/** The changes tried on one element. They can be hidden, shown again, and undone. */
export class LiveEdits {
  private readonly wanted = new Map<string, string>();
  private readonly originals = new Map<string, Original>();
  private readonly results = new Map<string, string>();
  private visible = true;

  constructor(private readonly el: Styled) {}

  get size(): number {
    return this.wanted.size;
  }

  get shown(): boolean {
    return this.visible;
  }

  canEdit(property: string): boolean {
    return property === 'text' ? ownText(this.el) !== null : true;
  }

  /** The element's value now, or before it was changed. */
  original(property: string): string {
    return this.originals.get(property)?.before ?? this.read(property);
  }

  value(property: string): string {
    return this.wanted.get(property) ?? this.original(property);
  }

  has(property: string): boolean {
    return this.wanted.has(property);
  }

  /** Try a value. Returns false, changing nothing, for one the browser does not understand. */
  set(property: string, value: string): boolean {
    const trimmed = property === 'text' ? value : value.trim();
    if (property !== 'text' && !CSS.supports(property, trimmed)) return false;
    if (property === 'text' && !ownText(this.el)) return false;
    this.show(true);
    if (!this.originals.has(property)) {
      this.originals.set(property, {
        inline: property === 'text' ? (ownText(this.el)?.nodeValue ?? '') : this.el.style.getPropertyValue(property),
        priority: property === 'text' ? '' : this.el.style.getPropertyPriority(property),
        before: this.read(property),
      });
    }
    this.wanted.set(property, trimmed);
    this.write(property, trimmed, 'important');
    const after = this.read(property);
    if (after === this.originals.get(property)?.before) {
      this.unset(property);
    } else {
      this.results.set(property, after);
    }
    return true;
  }

  unset(property: string): void {
    const original = this.originals.get(property);
    if (!original) return;
    if (this.visible) this.write(property, original.inline, original.priority);
    this.originals.delete(property);
    this.wanted.delete(property);
    this.results.delete(property);
  }

  /** Flip between the original and the changed look. */
  show(visible: boolean): void {
    if (visible === this.visible) return;
    this.visible = visible;
    for (const [property, value] of this.wanted) {
      const original = this.originals.get(property);
      if (visible) this.write(property, value, 'important');
      else if (original) this.write(property, original.inline, original.priority);
    }
  }

  revert(): void {
    for (const property of [...this.wanted.keys()]) this.unset(property);
  }

  toJSON(): PinEdit[] {
    return [...this.results].map(([property, after]) => ({
      property,
      before: this.originals.get(property)?.before ?? '',
      after,
    }));
  }

  private write(property: string, value: string, priority: string): void {
    if (property === 'text') {
      const text = ownText(this.el);
      if (text) text.nodeValue = value;
    } else if (value) {
      this.el.style.setProperty(property, value, priority);
    } else {
      this.el.style.removeProperty(property);
    }
  }

  private read(property: string): string {
    if (property === 'text') return (ownText(this.el)?.nodeValue ?? '').trim();
    // A transition would have the old value read back.
    const { style } = this.el;
    const [inline, priority] = [style.getPropertyValue('transition'), style.getPropertyPriority('transition')];
    style.setProperty('transition', 'none', 'important');
    const value = getComputedStyle(this.el).getPropertyValue(property).trim();
    if (inline) style.setProperty('transition', inline, priority);
    else style.removeProperty('transition');
    return value;
  }
}

interface Field {
  property: string;
  label: string;
  kind: 'text' | 'color' | 'length' | 'number';
  /** How far one arrow key press goes. */
  step?: number;
}

const FIELDS: readonly Field[] = [
  { property: 'text', label: 'Text', kind: 'text' },
  { property: 'color', label: 'Colour', kind: 'color' },
  { property: 'background-color', label: 'Fill', kind: 'color' },
  { property: 'font-size', label: 'Font size', kind: 'length', step: 1 },
  { property: 'font-weight', label: 'Weight', kind: 'number', step: 100 },
  { property: 'line-height', label: 'Line', kind: 'length', step: 1 },
  { property: 'padding', label: 'Padding', kind: 'length', step: 1 },
  { property: 'margin', label: 'Margin', kind: 'length', step: 1 },
  { property: 'gap', label: 'Gap', kind: 'length', step: 1 },
  { property: 'border-radius', label: 'Radius', kind: 'length', step: 1 },
  { property: 'width', label: 'Width', kind: 'length', step: 4 },
  { property: 'height', label: 'Height', kind: 'length', step: 4 },
];

function hexOf(color: string): string | null {
  const channels = color.match(/^rgba?\(\s*(\d+)[\s,]+(\d+)[\s,]+(\d+)/);
  if (!channels) return null;
  return `#${channels
    .slice(1, 4)
    .map(c => Number(c).toString(16).padStart(2, '0'))
    .join('')}`;
}

/** A computed value as people write it: not `rgb(28, 28, 28)` or `327.328px`. */
function readable(value: string): string {
  if (/^rgba\(.*,\s*0\)$/.test(value)) return 'transparent';
  if (value.startsWith('rgb(')) return hexOf(value) ?? value;
  return value.replace(/\d+\.\d{2,}(?=px)/g, size => String(Math.round(Number(size) * 10) / 10));
}

/** Move every number in a value like `8px 16px` by `delta`, never below zero for sizes. */
function nudge(value: string, delta: number, allowNegative: boolean): string {
  return value.replace(/-?\d+(\.\d+)?/g, number => {
    const next = Math.round((Number(number) + delta) * 100) / 100;
    return String(allowNegative ? next : Math.max(0, next));
  });
}

export interface EditPanel {
  root: HTMLElement;
  /** Show the panel for `edits`, or hide it where there is nothing to adjust. */
  bind(edits: LiveEdits | null): void;
  /** Take a value still being typed, then let go of the element. */
  release(): void;
}

/** Build the "Adjust" part of the note composer. `changed` runs after every change. */
export function createEditPanel(changed: () => void): EditPanel {
  let edits: LiveEdits | null = null;

  const root = document.createElement('details');
  root.className = 'fd-adjust';
  const summary = document.createElement('summary');
  const title = document.createElement('span');
  title.textContent = 'Adjust live';
  const count = document.createElement('span');
  count.className = 'fd-adjust-count';
  const flip = document.createElement('button');
  flip.type = 'button';
  flip.className = 'fd-adjust-flip fd-hidden';
  summary.append(title, count, flip);

  const grid = document.createElement('div');
  grid.className = 'fd-adjust-grid';
  root.append(summary, grid);

  const rows = FIELDS.map(field => {
    const row = document.createElement('div');
    row.className = field.kind === 'text' ? 'fd-adjust-row fd-adjust-wide' : 'fd-adjust-row';
    const id = `fd-adjust-${field.property}`;
    const label = document.createElement('label');
    label.textContent = field.label;
    label.htmlFor = id;
    label.title = field.property;
    const input = document.createElement('input');
    input.id = id;
    input.type = 'text';
    input.spellcheck = false;
    input.autocomplete = 'off';
    let swatch: HTMLInputElement | null = null;
    if (field.kind === 'color') {
      swatch = document.createElement('input');
      swatch.type = 'color';
      swatch.className = 'fd-adjust-swatch';
      swatch.setAttribute('aria-label', `Pick ${field.label.toLowerCase()}`);
    }
    const reset = document.createElement('button');
    reset.type = 'button';
    reset.className = 'fd-adjust-reset';
    reset.textContent = '↺';
    reset.setAttribute('aria-label', `Reset ${field.label.toLowerCase()}`);
    const box = document.createElement('div');
    box.className = 'fd-adjust-field';
    box.append(...(swatch ? [swatch] : []), input, reset);
    row.append(label, box);
    grid.appendChild(row);

    const paint = (): void => {
      const editable = edits?.canEdit(field.property) ?? false;
      row.classList.toggle('fd-hidden', !editable);
      if (!edits || !editable) return;
      const has = edits.has(field.property);
      row.classList.toggle('fd-adjust-changed', has);
      input.classList.remove('fd-adjust-invalid');
      input.removeAttribute('aria-invalid');
      input.value = field.kind === 'text' ? edits.value(field.property) : readable(edits.value(field.property));
      if (swatch) swatch.value = hexOf(edits.value(field.property)) ?? hexOf(edits.original(field.property)) ?? '#000000';
      reset.disabled = !has;
      reset.title = has ? `Back to ${readable(edits.original(field.property))}` : '';
    };

    const apply = (value: string): void => {
      if (!edits) return;
      const plain = value.trim();
      const withUnit = field.kind === 'length' && /^-?\d+(\.\d+)?$/.test(plain) && plain !== '0' ? `${plain}px` : value;
      const accepted = plain === '' && field.kind !== 'text' ? (edits.unset(field.property), true) : edits.set(field.property, withUnit);
      if (accepted) {
        paintAll();
        changed();
      } else {
        input.classList.add('fd-adjust-invalid');
        input.setAttribute('aria-invalid', 'true');
      }
    };

    input.addEventListener('change', () => apply(input.value));
    input.addEventListener('keydown', e => {
      if (e.isComposing) return;
      if (e.key === 'Enter') {
        e.preventDefault();
        e.stopPropagation();
        apply(input.value);
      } else if (field.step && (e.key === 'ArrowUp' || e.key === 'ArrowDown') && !e.altKey) {
        e.preventDefault();
        e.stopPropagation();
        const by = field.step * (e.shiftKey ? 10 : 1) * (e.key === 'ArrowUp' ? 1 : -1);
        // `normal` and `auto` have no number to start from.
        const from = /\d/.test(input.value) ? input.value : '0px';
        apply(nudge(from, by, field.property === 'margin'));
      }
    });
    swatch?.addEventListener('input', () => apply(swatch.value));
    reset.addEventListener('click', e => {
      if (!e.isTrusted) return;
      edits?.unset(field.property);
      paintAll();
      changed();
      input.focus();
    });
    return paint;
  });

  flip.addEventListener('click', e => {
    e.preventDefault();
    e.stopPropagation();
    if (!e.isTrusted || !edits) return;
    edits.show(!edits.shown);
    paintAll();
  });

  function paintAll(): void {
    for (const paint of rows) paint();
    const size = edits?.size ?? 0;
    count.textContent = size > 0 ? `${size} changed` : 'Try text, colour and spacing on the page';
    count.classList.toggle('fd-adjust-some', size > 0);
    flip.classList.toggle('fd-hidden', size === 0);
    flip.textContent = edits?.shown ? 'See original' : 'See changes';
    flip.setAttribute('aria-pressed', String(!(edits?.shown ?? true)));
  }

  return {
    root,
    release() {
      const focused = (root.getRootNode() as ShadowRoot).activeElement;
      if (focused instanceof HTMLElement && root.contains(focused)) focused.blur();
      // A field may report its change only later, when the element is no longer to be touched.
      edits = null;
    },
    bind(next) {
      edits = next;
      root.classList.toggle('fd-hidden', !next);
      if (!next) root.open = false;
      else if (next.size > 0) root.open = true;
      paintAll();
    },
  };
}
