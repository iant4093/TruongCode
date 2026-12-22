import type { EffectiveKeymap } from './keymap';
import type { TurnView } from './ledger';

export function loadedLabel(kind: 'Prompt' | 'Turn' | 'Message', number: number, count: number): string {
  return kind + ' ' + number + ' of ' + count + ' loaded';
}

/** Match the prompt picker, even when assistant-only history is present.
 * Live announcements never need message text, filenames or tool output. */
export function loadedPromptLabel(
  turns: readonly Pick<TurnView, 'id' | 'request' | 'steerPending'>[],
  turnId: string,
): string | null {
  let count = 0;
  let current = 0;
  for (const turn of turns) {
    if (!turn.request || turn.steerPending) continue;
    count++;
    if (turn.id === turnId) current = count;
  }
  return current ? loadedLabel('Prompt', current, count) : null;
}

type Bindings = Pick<EffectiveKeymap, 'byChord'>;

export function transcriptShortcuts(bindings?: Bindings): string | undefined {
  return ['F6', 'Shift+F6'].filter((key) => !bindings?.byChord[key]).join(' ') || undefined;
}

const overlays = '[aria-modal="true"], [role="dialog"], [role="alertdialog"], dialog[open], ' +
  '[role="menu"], .composer-popup, .dropdown-menu, .prompt-history, [data-question-dock]';
const inactive = '[hidden], [inert], [aria-hidden="true"], [aria-disabled="true"], :disabled';
const controls = 'button, a[href], [tabindex="0"]';

function focusIn(group: HTMLElement, transcript: HTMLElement): boolean {
  const candidates = group === transcript ? [transcript] : [
    ...group.querySelectorAll<HTMLElement>('[data-session-heading]'),
    ...group.querySelectorAll<HTMLElement>('textarea.composer-input, .chat-window-prompt textarea'),
    ...group.querySelectorAll<HTMLElement>(controls),
  ];
  for (const candidate of candidates) {
    // Enter the header at its title. Skip it in the ordinary Tab order.
    if ((candidate.tabIndex < 0 && !candidate.hasAttribute('data-session-heading')) || candidate.closest(inactive)) continue;
    candidate.focus({ preventScroll: true });
    if (candidate.ownerDocument.activeElement === candidate) return true;
  }
  return false;
}

/** F6 crosses the current chat's regions without changing native Tab order
 * or making every message a tab stop. Never wrap inside the transcript. */
export function moveTranscriptFocus(event: KeyboardEvent, transcript: HTMLElement | null, bindings?: Bindings): boolean {
  if (event.key !== 'F6' || event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229 ||
      event.altKey || event.ctrlKey || event.metaKey || event.getModifierState('AltGraph') ||
      bindings?.byChord[event.shiftKey ? 'Shift+F6' : 'F6'] || !transcript?.isConnected) return false;
  const target = event.target;
  const doc = transcript.ownerDocument;
  const root = transcript.closest('.workbench-shell, .chat-window');
  if (!(target instanceof HTMLElement) || doc.activeElement !== target || !root?.contains(target) ||
      transcript.closest(inactive) || target.closest(inactive) || doc.querySelector(overlays) ||
      target.closest('input, select, [contenteditable], .xterm, .cm-editor, .monaco-editor') ||
      doc.getSelection()?.isCollapsed === false) return false;
  if (target instanceof HTMLTextAreaElement &&
      (!target.matches('.composer-input, .chat-window-prompt textarea') ||
        target.selectionStart !== target.selectionEnd)) return false;

  const groups = [
    root.querySelector<HTMLElement>('.session-panel-header, .chat-window-tools'),
    transcript,
    root.querySelector<HTMLElement>('.composer-dock, .chat-window-prompt'),
  ];
  const from = groups.findIndex((group) => group?.contains(target));
  if (from < 0) return false;
  for (let i = 1; i < groups.length; i++) {
    const next = groups[(from + groups.length + (event.shiftKey ? -i : i)) % groups.length];
    if (next && focusIn(next, transcript)) {
      event.preventDefault();
      return true;
    }
  }
  return false;
}
