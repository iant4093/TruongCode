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
    if (!turn.request || turn.request.report || turn.steerPending) continue;
    count++;
    if (turn.id === turnId) current = count;
  }
  return current ? loadedLabel('Prompt', current, count) : null;
}

type Bindings = Pick<EffectiveKeymap, 'byChord'>;

export function transcriptShortcuts(bindings?: Bindings): string | undefined {
  return ['F6', 'Shift+F6'].filter((key) => !bindings?.byChord[key]).join(' ') || undefined;
}

const popups = '[aria-modal="true"], [role="dialog"], [role="alertdialog"], dialog[open], ' +
  '[role="menu"], .composer-popup, .dropdown-menu, .prompt-history';
const overlays = popups + ', [data-question-dock]';
const inactive = '[hidden], [inert], [aria-hidden="true"], [aria-disabled="true"], :disabled';
const controls = 'button, a[href], [tabindex="0"]';

// Jump scrolls the same transcript without entering or answering the
// question. All other focus commands still treat the dock as an overlay.
function inlineQuestion(owner: HTMLElement, question: HTMLElement, id: string | undefined): boolean {
  const stage = owner.nextElementSibling;
  return !!id && question.dataset.questionId === id && owner.ownerDocument.hasFocus() &&
    owner.ownerDocument.querySelectorAll('[data-question-dock]').length === 1 &&
    !question.closest(inactive) && !question.matches('[data-background], [aria-busy="true"], .is-busy') &&
    owner.matches('.workbench-shell > .workbench-scroll-wrap:not([data-session-find])') &&
    stage !== null && stage.matches('section.composer-stage') &&
    stage.querySelector(':scope > div > .composer-dock > .view-content > section.question-dock[data-question-dock]') === question;
}

/** Hand focus to the log before removing its Jump to latest button.
 * Do this synchronously so neither a late reply nor a completed scroll
 * can take focus away from a subsequent edit. */
export function prepareLatestJump(button: HTMLButtonElement, log: HTMLElement | null): boolean {
  if (!log?.isConnected || !button.isConnected || button.closest(inactive) || log.closest(inactive)) return false;
  const owner = log.parentElement;
  const doc = log.ownerDocument;
  const covered = () => doc.hidden || doc.querySelector(popups + ', [data-context-menu], .plus-menu, .composer-access-menu');
  if (!owner || covered()) return false;
  const container = button.parentElement;
  const attached = owner.matches('main.chat-window')
    ? container?.parentElement === owner && container.matches('.chat-window-tools')
    : container === owner && owner.matches('.workbench-scroll-wrap');
  if (!attached) return false;

  const question = doc.querySelector<HTMLElement>('[data-question-dock]');
  const id = question?.dataset.questionId;
  if (question && !inlineQuestion(owner, question, id)) return false;
  if (doc.activeElement === button) {
    if (!doc.hasFocus()) return false;
    log.focus({ preventScroll: true });
    // The focus handoff can synchronously replace or cover the form.
    return doc.activeElement === log && (!question ||
      (button.parentElement === owner && log.parentElement === owner && !covered() && inlineQuestion(owner, question, id)));
  }
  return true;
}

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
  const candidates = group === transcript || group instanceof HTMLTextAreaElement || group instanceof HTMLInputElement ? [group] : [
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

function cycle(event: KeyboardEvent, target: HTMLElement, transcript: HTMLElement | null, groups: (HTMLElement | null)[]) {
  const from = groups.findIndex(group => group?.contains(target));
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

/** The isolated chat has no access to workbench preferences. Follow the
 * default physical Control+L on both platforms, never Command+L. Only the
 * current chat's own refs can receive focus, including while Find is open. */
export function moveChatWindowFocus(
  event: KeyboardEvent, log: HTMLElement | null, query: HTMLInputElement | null, input: HTMLTextAreaElement | null,
): boolean {
  if (!log?.isConnected || event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229 ||
      event.altKey || event.metaKey || event.getModifierState('AltGraph')) return false;
  const direct = event.ctrlKey && !event.shiftKey && (
    event.code && event.code !== 'Unidentified' ? event.code === 'KeyL' : event.key.toLowerCase() === 'l');
  if (!direct && (event.ctrlKey || event.key !== 'F6')) return false;
  const root = log.parentElement;
  const doc = log.ownerDocument;
  const target = event.target;
  if (!root?.matches('main.chat-window') || doc.hidden || log.closest(inactive) || doc.querySelector(overlays) ||
      !(target instanceof HTMLElement) || doc.activeElement !== target || target.closest(inactive) ||
      (!root.contains(target) && !(direct && target === doc.body))) return false;

  const search = query?.parentElement?.parentElement === root && query.parentElement.matches('.chat-window-find') ? query : null;
  const prompt = input?.closest('.chat-window-prompt');
  const editor = input && !input.readOnly && prompt?.parentElement === root ? input : null;
  // Never blur a partially edited match number, a selected transcript
  // excerpt, or another input on behalf of this shortcut.
  if (target !== search && target !== editor && target.closest('textarea,input,select,[contenteditable]')) return false;
  const selected = doc.getSelection();
  if (selected?.isCollapsed === false && (target !== search || log.contains(selected.anchorNode))) return false;
  if (direct) {
    if (!editor || !focusIn(editor, log)) return false;
    event.preventDefault();
    return true;
  }
  if (editor && target === editor && editor.selectionStart !== editor.selectionEnd) return false;
  const source = search?.parentElement?.contains(target) ? search : editor && prompt?.contains(target) ? editor : target;
  return cycle(event, source, log, [root.querySelector(':scope > .chat-window-tools'), search, log, editor]);
}

/** Main Find keeps the query mounted. Focus the existing prompt directly
 * so a fresh focus signal cannot move its saved caret to the end. */
export function moveFindFocus(
  event: KeyboardEvent, query: HTMLInputElement | null, log: HTMLElement | null, direct: boolean, editable: boolean,
) {
  if (!query?.isConnected || event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229 ||
      event.getModifierState('AltGraph') || (!direct && (event.key !== 'F6' || event.ctrlKey || event.altKey || event.metaKey))) {
    return false;
  }
  const doc = query.ownerDocument;
  const bar = query.parentElement;
  const stage = bar?.parentElement;
  const root = stage?.parentElement;
  const target = event.target;
  if (!bar?.matches('.session-find-bar') || !root?.matches('.workbench-shell') || !stage ||
      (log ? log.parentElement !== stage : !stage.matches('.new-thread-stage')) ||
      !(target instanceof HTMLElement) || target !== doc.activeElement || !root.contains(target) ||
      target.closest(inactive) || query.closest(inactive) || doc.hidden ||
      doc.querySelector(overlays + ', [data-context-menu], .plus-menu, .composer-access-menu')) return false;

  const dock = root.querySelector<HTMLElement>(':scope > section > div > .composer-dock');
  const fields = editable && dock?.querySelectorAll<HTMLTextAreaElement>('form.composer-card > textarea.composer-input');
  const field = fields && fields.length === 1 ? fields[0] : null;
  const editor = field && !field.readOnly && !field.dataset.composing && !field.closest(inactive) ? field : null;
  if (target !== query && target !== editor && target.closest('textarea,input,select,[contenteditable]')) return false;
  const selection = doc.getSelection();
  if (selection?.isCollapsed === false && (target !== query || log?.contains(selection.anchorNode))) return false;
  if (direct) return target === query && !!editor && focusIn(editor, log);
  if (editor && target === editor && editor.selectionStart !== editor.selectionEnd) return false;
  const source = bar.contains(target) ? query : editor && dock?.contains(target) ? editor : target;
  return cycle(event, source, log, [root.querySelector(':scope > .session-panel-header'), query, log, editor]);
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
  return cycle(event, target, transcript, groups);
}
