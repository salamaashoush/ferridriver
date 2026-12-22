/** What was said about a sent pin, and where a person answers. */

export interface PinMessage {
  role: 'human' | 'agent';
  text: string;
  author?: { name: string };
  createdAtMs: number;
  delivered?: boolean;
}

export type PinStatus = 'open' | 'question' | 'resolved' | 'dismissed';

/** Longest message ferridriver takes. */
const MAX_MESSAGE = 4000;

export interface ThreadView {
  root: HTMLElement;
  update(thread: PinMessage[], status: PinStatus): void;
  focus(): void;
  /** Whether the person is writing here now. */
  isActive(): boolean;
}

function ago(ms: number): string {
  const minutes = Math.round((Date.now() - ms) / 60_000);
  if (minutes < 1) return 'now';
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.round(minutes / 60);
  return hours < 24 ? `${hours} h` : new Date(ms).toLocaleDateString();
}

/** Build the thread of one pin. It keeps what is being typed across updates. */
export function createThread(label: string, send: (text: string) => boolean): ThreadView {
  const root = document.createElement('div');
  root.className = 'fd-thread';
  const list = document.createElement('div');
  list.className = 'fd-thread-list';
  list.setAttribute('role', 'log');
  list.setAttribute('aria-label', `Messages on ${label}`);
  const form = document.createElement('div');
  form.className = 'fd-thread-form';
  const input = document.createElement('textarea');
  input.className = 'fd-textarea fd-thread-input';
  input.rows = 1;
  input.maxLength = MAX_MESSAGE;
  input.setAttribute('aria-label', `Reply on ${label}`);
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'fd-btn fd-btn-primary';
  button.textContent = 'Reply';
  button.disabled = true;
  form.append(input, button);
  root.append(list, form);

  let shown = '';

  const submit = (): void => {
    const text = input.value.trim();
    if (!text || !send(text)) return;
    input.value = '';
    button.disabled = true;
  };
  input.addEventListener('input', () => {
    button.disabled = input.value.trim() === '';
  });
  input.addEventListener('keydown', e => {
    if (e.isComposing || e.key !== 'Enter' || e.shiftKey) return;
    e.preventDefault();
    e.stopPropagation();
    submit();
  });
  button.addEventListener('click', e => {
    if (!e.isTrusted) return;
    e.stopPropagation();
    submit();
  });
  root.addEventListener('click', e => e.stopPropagation());

  return {
    root,
    update(thread, status) {
      input.placeholder =
        status === 'question' ? 'Answer the agent…' : status === 'open' ? 'Add something…' : 'Not right yet? Say why…';
      const key = JSON.stringify(thread);
      if (key === shown) return;
      shown = key;
      list.textContent = '';
      for (const message of thread) {
        const row = document.createElement('div');
        row.className = `fd-message fd-message-${message.role}`;
        const who = document.createElement('span');
        who.className = 'fd-message-who';
        who.textContent = `${message.role === 'agent' ? 'Agent' : (message.author?.name ?? 'You')} · ${ago(message.createdAtMs)}`;
        const text = document.createElement('span');
        text.className = 'fd-message-text';
        text.textContent = message.text;
        row.append(who, text);
        list.appendChild(row);
      }
      list.scrollTop = list.scrollHeight;
    },
    focus: () => input.focus({ preventScroll: true }),
    isActive: () => (input.getRootNode() as ShadowRoot | Document).activeElement === input,
  };
}
