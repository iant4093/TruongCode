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

/** Keep Tab close to an explicit destination without changing any native
 * tab stops. An editor that opened the palette retains its insertion point. */
export function promptFocus(
  transcript: HTMLElement, source: Element | 'usage' | null, reader: boolean, turnId: string | null,
): (() => void) | null {
  const doc = transcript.ownerDocument;
  if (source === 'usage') {
    if (!reader) return null;
  } else if (source?.closest('input, textarea, select, [contenteditable], .xterm') ||
      (!reader && source && source !== doc.body && !transcript.contains(source))) return null;
  if (doc.getSelection()?.isCollapsed === false) return null;
  const before = doc.activeElement;
  const leaving = before?.closest('.palette-panel, [data-prompt-focus], [data-find-focus]');
  if (before && !leaving && before.closest('input, textarea, select, [contenteditable], .xterm')) return null;
  return () => {
    const active = doc.activeElement;
    // Only a dismissed palette or the previous jump's own heading can
    // disappear during the commit. A later field, selection or modal wins.
    if (active !== before && !(active === doc.body && leaving && !leaving.isConnected)) return;
    if (!transcript.isConnected || transcript.closest(inactive) || doc.hidden ||
        doc.querySelector(overlays + ', [data-context-menu]') || doc.getSelection()?.isCollapsed === false) return;
    if (turnId === null) {
      transcript.focus({ preventScroll: true });
      return;
    }
    const heading = transcript.querySelector<HTMLElement>(
      ':scope > .transcript-content > .turns > [data-prompt-turn][aria-current="true"] > [data-prompt-focus]',
    );
    if (heading?.parentElement?.dataset.turnId === turnId && !heading.closest(inactive)) {
      heading.focus({ preventScroll: true });
    }
  };
}

/** Scrolling clears the temporary heading. Keep Page Down and F6 working
 * instead of dropping the next keystroke on the document body. */
export function leavePromptFocus(transcript: HTMLElement | null) {
  const active = transcript?.ownerDocument.activeElement;
  if (transcript && active?.matches('[data-prompt-focus], [data-find-focus]') && transcript.contains(active)) {
    promptFocus(transcript, active, false, null)?.();
  }
}

function focusIn(group: HTMLElement, transcript: HTMLElement | null): boolean {
  const candidates = group === transcript || group instanceof HTMLTextAreaElement ? [group] : [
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
export function moveTranscriptFocus(
  event: KeyboardEvent, transcript: HTMLElement | null, bindings?: Bindings,
  terminalInput?: HTMLTextAreaElement | null,
): boolean {
  if (event.key !== 'F6' || event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229 ||
      event.altKey || event.ctrlKey || event.metaKey || event.getModifierState('AltGraph') ||
      bindings?.byChord[event.shiftKey ? 'Shift+F6' : 'F6']) return false;
  // A new thread has a composer but no transcript yet. It can still share
  // the cycle with a terminal in the same main workspace.
  const source = transcript ?? terminalInput?.closest('main.workspace')?.querySelector('.workbench-shell.is-empty');
  if (!source?.isConnected) return false;
  const target = event.target;
  const doc = source.ownerDocument;
  const root = source.closest('.workbench-shell, .chat-window');
  if (!root) return false;
  // The PTY lives beside the workbench, outside normal transcript groups.
  // Accept only the current panel's actual input, never a matching textarea
  // in a message, an inactive split, or another workspace.
  const workspace = root.closest('main.workspace');
  const terminal = workspace && terminalInput?.isConnected && !terminalInput.readOnly &&
    !terminalInput.closest(inactive) && terminalInput.closest('.terminal-panel')?.parentElement === workspace &&
    terminalInput.closest('.terminal-pane.is-active[data-status="running"]') ? terminalInput : null;
  const fromTerminal = target === terminal && terminal !== null;
  if (!(target instanceof HTMLElement) || doc.activeElement !== target || (!fromTerminal && !root.contains(target)) ||
      source.closest(inactive) || target.closest(inactive) || doc.querySelector(overlays) ||
      (!fromTerminal && target.closest('input, select, [contenteditable], .xterm, .cm-editor, .monaco-editor')) ||
      doc.getSelection()?.isCollapsed === false) return false;
  if (target instanceof HTMLTextAreaElement &&
      ((!fromTerminal && !target.matches('.composer-input, .chat-window-prompt textarea')) ||
        target.selectionStart !== target.selectionEnd)) return false;

  const groups = [
    root.querySelector<HTMLElement>('.session-panel-header, .chat-window-tools'),
    transcript,
    root.querySelector<HTMLElement>('.composer-dock, .chat-window-prompt'),
    terminal,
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
