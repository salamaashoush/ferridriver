/** The card a recorded flow is looked through, trimmed and written about in before it is sent. */

export interface FlowStep {
  number: number;
  label: string;
  note?: string;
  problem?: string;
}

/** A flow as recorded, with the person's changes beside it. */
export interface FlowView {
  steps: FlowStep[];
  /** Numbers of the steps left out. */
  leftOut?: number[];
  /** What doing it again showed, once it was. */
  proof?: FlowProof;
  local: boolean;
  mayReplay?: boolean;
}

export interface FlowProof {
  happensAgain: boolean;
  /** The steps that suffice, when not all are needed. */
  enough?: number[];
  firstDifference?: { step: number; kind: string; recorded: string; now: string };
}

export interface FlowEdit {
  mayReplay: boolean;
  leftOut: number[];
  notes: Record<number, string>;
}

export interface FlowCardHooks {
  /** After every change of the note or the steps. */
  changed(pinId: string, note: string, flow: FlowEdit): void;
  send(): void;
  discard(pinId: string): void;
  closed(): void;
}

export interface FlowCard {
  root: HTMLElement;
  open(pinId: string, number: number, note: string, flow: FlowView): void;
  /** Show what doing the steps again found, leaving the person's changes alone. */
  prove(flow: FlowView): void;
  close(): void;
  readonly pinId: string | null;
}

/** "5 steps", "1 step". */
export function stepCount(count: number): string {
  return count === 1 ? '1 step' : `${count} steps`;
}

export function keptSteps(flow: FlowView): number {
  return flow.steps.length - (flow.leftOut?.length ?? 0);
}

function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  el.className = className;
  if (text !== undefined) el.textContent = text;
  return el;
}

/** A button that only a person can press. */
function button(className: string, text: string, press: () => void): HTMLButtonElement {
  const el = element('button', className, text);
  el.type = 'button';
  el.addEventListener('click', e => {
    if (!e.isTrusted) return;
    e.stopPropagation();
    press();
  });
  return el;
}

export function createFlowCard(hooks: FlowCardHooks, sendHint: string): FlowCard {
  let pinId: string | null = null;
  let flow: FlowView = { steps: [], local: true };
  let notes: Record<number, string> = {};
  let editing: number | null = null;

  const root = element('div', 'fd-flow fd-hidden');
  root.setAttribute('role', 'dialog');
  root.setAttribute('aria-label', 'Recorded steps');

  const head = element('div', 'fd-flow-head');
  const title = element('span', 'fd-flow-title');
  const count = element('span', 'fd-flow-count');
  const shut = button('fd-btn fd-btn-icon', '×', () => close());
  shut.title = 'Close, and keep it as a draft (Esc)';
  shut.setAttribute('aria-label', 'Close, and keep the steps as a draft');
  head.append(title, count, shut);

  const note = element('textarea', 'fd-textarea');
  note.placeholder = 'What went wrong, and what should have happened?';
  note.setAttribute('aria-label', 'What went wrong');
  note.addEventListener('input', () => report());
  note.addEventListener('keydown', e => {
    if (e.key === 'Enter' && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.isComposing) {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  });

  const proof = element('div', 'fd-flow-proof');
  const list = element('ol', 'fd-flow-steps');
  // Repeating steps beyond this machine can order, send or delete something for real.
  const permit = element('label', 'fd-flow-permit');
  const allowed = element('input', '');
  allowed.type = 'checkbox';
  allowed.addEventListener('change', () => report());
  permit.append(allowed, 'The agent may repeat these steps on this site to check its fix');

  const foot = element('div', 'fd-flow-foot');
  const discard = button('fd-btn fd-btn-danger', 'Discard', () => {
    const id = pinId;
    close();
    if (id) hooks.discard(id);
  });
  const send = button('fd-btn fd-btn-primary', 'Send', () => {
    report();
    hooks.send();
  });
  const hint = element('span', 'fd-kbd', sendHint);
  send.append(' ', hint);
  foot.append(discard, send);
  root.append(head, note, proof, list, permit, foot);

  function report(): void {
    if (!pinId) return;
    hooks.changed(pinId, note.value.trim(), {
      leftOut: flow.leftOut ?? [],
      mayReplay: allowed.checked,
      notes,
    });
  }

  function leaveOut(numbers: number[]): void {
    flow = { ...flow, leftOut: numbers };
    render();
    report();
  }

  /** One line of a fixed height, so that the list stays where it is when the answer comes. */
  function renderProof(): void {
    const found = flow.proof;
    proof.classList.toggle('fd-hidden', !flow.local);
    delete proof.dataset.state;
    if (!found) {
      proof.replaceChildren('Trying the steps again…');
      return;
    }
    proof.dataset.state = found.happensAgain ? 'again' : 'different';
    if (!found.happensAgain) {
      const step = found.firstDifference?.step;
      proof.replaceChildren(step ? `Went differently the second time, at step ${step}` : 'Did not happen the second time');
      return;
    }
    const out = new Set(flow.leftOut);
    const spare = flow.steps.map(step => step.number).filter(number => found.enough?.length && !found.enough.includes(number));
    if (spare.every(number => out.has(number))) {
      proof.replaceChildren('Happens again every time');
      return;
    }
    proof.replaceChildren(
      `Happens again, and ${stepCount(found.enough!.length)} ${found.enough!.length === 1 ? 'is' : 'are'} enough`,
      button('fd-flow-tool', 'Keep only those', () => leaveOut(spare)),
    );
  }

  function render(): void {
    const { steps } = flow;
    const out = new Set(flow.leftOut);
    const kept = keptSteps(flow);
    count.textContent = kept === steps.length ? stepCount(kept) : `${kept} of ${stepCount(steps.length)}`;
    send.disabled = kept === 0;
    renderProof();
    let shown = 0;
    list.replaceChildren(
      ...steps.map((step, index) => {
        const inside = !out.has(step.number);
        if (inside) shown++;
        const position = shown;
        const row = element('li', inside ? 'fd-flow-step' : 'fd-flow-step fd-flow-out');
        const number = element('span', 'fd-flow-number', inside ? String(position) : '–');
        const main = element('div', 'fd-flow-main');
        main.append(element('span', 'fd-flow-label', step.label));
        if (step.problem) main.append(element('span', 'fd-flow-problem', step.problem));
        const written = notes[step.number];
        if (editing === index) main.append(noteField(step, position));
        else if (written) main.append(element('span', 'fd-flow-note', written));

        const tools = element('div', 'fd-flow-tools');
        if (inside) {
          const write = button('fd-flow-tool', written ? 'Edit note' : 'Note', () => {
            editing = index;
            render();
            list.querySelector('input')?.focus();
          });
          write.setAttribute('aria-label', `Write about step ${position}`);
          const drop = button('fd-flow-tool', 'Leave out', () => leaveOut([...out, step.number]));
          drop.setAttribute('aria-label', `Leave out step ${position}`);
          tools.append(write);
          if (position > 1) {
            const before = steps.slice(0, index).map(earlier => earlier.number);
            tools.append(button('fd-flow-tool', 'Start here', () => leaveOut([...new Set([...out, ...before])])));
          }
          tools.append(drop);
        } else {
          tools.append(button('fd-flow-tool', 'Put back', () => leaveOut([...out].filter(n => n !== step.number))));
        }
        row.append(number, main, tools);
        return row;
      }),
    );
  }

  function noteField(step: FlowStep, position: number): HTMLInputElement {
    const field = element('input', 'fd-flow-field');
    field.value = notes[step.number] ?? '';
    field.placeholder = 'What was wrong here?';
    field.setAttribute('aria-label', `Note on step ${position}`);
    let over = false;
    const finish = (keep: boolean): void => {
      if (over) return;
      over = true;
      editing = null;
      if (keep) {
        const text = field.value.trim();
        const { [step.number]: _, ...others } = notes;
        notes = text ? { ...others, [step.number]: text } : others;
      }
      render();
      if (keep) report();
    };
    field.addEventListener('blur', () => finish(true));
    field.addEventListener('keydown', e => {
      if (e.isComposing) return;
      if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey) {
        e.preventDefault();
        e.stopPropagation();
        finish(true);
        note.focus();
      } else if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        finish(false);
        note.focus();
      }
    });
    return field;
  }

  function close(): void {
    if (!pinId) return;
    const focused = (root.getRootNode() as ShadowRoot).activeElement;
    if (focused instanceof HTMLElement && root.contains(focused)) focused.blur();
    report();
    pinId = null;
    root.classList.add('fd-hidden');
    hooks.closed();
  }

  return {
    root,
    get pinId() {
      return pinId;
    },
    open(id, number, text, view) {
      pinId = id;
      flow = view;
      notes = Object.fromEntries(view.steps.flatMap(step => (step.note ? [[step.number, step.note]] : [])));
      editing = null;
      title.textContent = `#${number} What you did`;
      note.value = text;
      allowed.checked = view.mayReplay ?? false;
      permit.classList.toggle('fd-hidden', view.local);
      render();
      root.classList.remove('fd-hidden');
      note.focus({ preventScroll: true });
      list.scrollTop = list.scrollHeight;
    },
    prove(view) {
      if (view.proof === flow.proof) return;
      flow = { ...flow, proof: view.proof };
      renderProof();
    },
    close,
  };
}
