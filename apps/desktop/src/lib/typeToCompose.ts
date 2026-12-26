// Receive only otherwise-unhandled input. Paste uses the WebView's own single
// paste event (including Shift+Insert), never a second clipboard read on keydown.
import { useCallback, useEffect, useLayoutEffect, useRef } from 'react';
import { composerClipboard, inlineText } from './composerPaste';
import { handleFieldPaste, insertFieldText } from './fieldEdit';

interface Draft {
  composerOwner: number;
  composerRevision: number;
  draft: string;
  preferences: { activeTabId: string | null };
}

interface ReturnFocus {
  field: WeakRef<HTMLTextAreaElement>;
  owner: number;
  revision: number;
  tab: string | null;
  start: number;
  end: number;
  direction: HTMLTextAreaElement['selectionDirection'];
}

export interface ComposeTarget {
  field: HTMLTextAreaElement | null;
  addFiles: (files: readonly File[], stillAllowed: () => boolean) => Promise<void>;
}

const overlays = '[aria-modal="true"], [role="dialog"], [role="alertdialog"], dialog[open], ' +
  '[role="menu"], .composer-popup, .dropdown-menu, [data-question-dock]';
const controls = 'a, button, summary, label, form, [contenteditable], [role="button"], audio, video';

export function printablePromptKey(event: KeyboardEvent): boolean {
  // Space scrolls the conversation. Preserve platform shortcuts, international
  // input, screen-reader chords and held keys crossing a focus change.
  return !event.repeat && !event.isComposing && event.keyCode !== 229 &&
    !event.ctrlKey && !event.metaKey && !event.altKey &&
    !event.getModifierState('AltGraph') && !event.getModifierState('OS') &&
    !event.getModifierState('Super') && !event.getModifierState('Hyper') &&
    /^[^\p{C}\p{Z}]$/u.test(event.key);
}

export function useTypeToCompose(rendered: Draft, current: (reason?: 'return') => Draft | null) {
  const target = useRef<ComposeTarget | null>(null);
  const latest = useRef({ rendered, current });
  useLayoutEffect(() => { latest.current = { rendered, current }; });
  const composing = useRef(false);
  const clickedTranscript = useRef<Element | null>(null);
  const pending = useRef<ReturnFocus | null>(null);

  // A visible draft is eligible only after React has committed the same
  // owner and revision. Never retain the draft or its window while away.
  const ready = useCallback((reason?: 'return') => {
    const surface = target.current;
    const field = surface?.field;
    const origin = latest.current.current(reason);
    if (!origin || !field || !surface || origin.composerOwner !== latest.current.rendered.composerOwner ||
        origin.composerRevision !== latest.current.rendered.composerRevision ||
        origin.preferences.activeTabId !== latest.current.rendered.preferences.activeTabId ||
        field.value !== origin.draft || !field.closest('.workbench-shell') ||
        !canReceive(field) || document.getSelection()?.isCollapsed === false) return;
    return { surface, field, origin };
  }, []);

  const unclaimed = useCallback(() => {
    if (document.activeElement !== document.body || document.body.isContentEditable ||
        document.body.hasAttribute('contenteditable') || document.designMode === 'on' ||
        document.fullscreenElement || composing.current) return;
    const editor = ready('return');
    if (editor && editor.field.ownerDocument === document && !editor.field.dataset.composing) return editor;
  }, [ready]);

  const restoreFocus = useCallback((visible: boolean) => {
    const saved = pending.current;
    pending.current = null;
    if (!visible || !saved || !document.hasFocus()) return;
    const editor = unclaimed();
    if (!editor) return;
    const { field, origin } = editor;
    if (field !== saved.field.deref() || saved.owner !== origin.composerOwner ||
        saved.revision !== origin.composerRevision || saved.tab !== origin.preferences.activeTabId ||
        field.selectionStart !== saved.start || field.selectionEnd !== saved.end ||
        field.selectionDirection !== saved.direction) return;
    // Native focus preserves the textarea's own selection, scroll and undo.
    // Do not issue an edit or override a focus listener's newer choice.
    field.focus({ preventScroll: true });
  }, [unclaimed]);

  const receive = useCallback((event: KeyboardEvent | ClipboardEvent) => {
    if (event.defaultPrevented || !event.cancelable || composing.current || document.hidden ||
        document.designMode === 'on' || document.fullscreenElement) return;
    const active = document.activeElement;
    if (active === document.body) {
      if (document.body.isContentEditable || document.body.hasAttribute('contenteditable') ||
          ![window, document, document.body, document.documentElement].some((node) => node === event.target)) return;
    } else if (!active || active !== clickedTranscript.current || event.target !== active) return;

    const editor = ready();
    if (!editor) return;
    const { surface, field, origin } = editor;

    let text: string;
    let files: File[] = [];
    if ('key' in event) {
      text = event.key;
    } else {
      const data = event.clipboardData;
      if (!data) return;
      try {
        ({ files, text } = composerClipboard(data));
      } catch {
        return;
      }
      if (!files.length && !text) return;
    }

    const allowed = () => latest.current.current()?.composerOwner === origin.composerOwner &&
      canReceive(field);
    // Cancel the browser edit before moving focus. A focus listener may open
    // a prompt, switch chats or change the draft synchronously.
    event.preventDefault();
    field.focus({ preventScroll: true });
    if (document.activeElement !== field || field !== target.current?.field || !allowed() ||
        latest.current.current()?.composerRevision !== origin.composerRevision ||
        field.value !== origin.draft) return;

    const end = field.value.length;
    if (files.length) {
      field.setSelectionRange(end, end);
      void surface.addFiles(files, allowed);
    } else {
      const range = { start: end, end };
      if (!('key' in event)) {
        field.setSelectionRange(end, end);
        if (handleFieldPaste(field, text, range, event.clipboardData)) return;
        text = inlineText(text);
      }
      insertFieldText(field, range, text);
    }
  }, [ready]);

  useEffect(() => {
    // Only an ordinary click on the transcript permits routing from its
    // focusable reading region. Tab and assistive navigation keep their keys.
    function click(event: MouseEvent) {
      const active = document.activeElement;
      const node = event.target;
      clickedTranscript.current = event.detail > 0 && event.button === 0 &&
        active?.matches('.workbench-shell .workbench-scroll') &&
        node instanceof Element && node.closest('[tabindex]') === active &&
        !node.closest(controls) ? active : null;
    }
    function cancel() { pending.current = null; }
    function start() { cancel(); composing.current = true; }
    function end() { composing.current = false; }
    function clear(event: FocusEvent) {
      // Ignore blur captured from a child field in the same document.
      if (event.target === event.currentTarget) {
        const editor = unclaimed();
        pending.current = editor ? {
          field: new WeakRef(editor.field), owner: editor.origin.composerOwner,
          revision: editor.origin.composerRevision, tab: editor.origin.preferences.activeTabId,
          start: editor.field.selectionStart, end: editor.field.selectionEnd, direction: editor.field.selectionDirection,
        } : null;
      }
      end();
      clickedTranscript.current = null;
    }
    window.addEventListener('focusin', cancel, true);
    window.addEventListener('pointerdown', cancel, true);
    window.addEventListener('click', click, true);
    window.addEventListener('compositionstart', start, true);
    window.addEventListener('compositionend', end, true);
    window.addEventListener('blur', clear, true);
    window.addEventListener('paste', receive);
    return () => {
      cancel();
      window.removeEventListener('focusin', cancel, true);
      window.removeEventListener('pointerdown', cancel, true);
      window.removeEventListener('click', click, true);
      window.removeEventListener('compositionstart', start, true);
      window.removeEventListener('compositionend', end, true);
      window.removeEventListener('blur', clear, true);
      window.removeEventListener('paste', receive);
    };
  }, [receive, unclaimed]);

  return { target, restoreFocus, key: (event: KeyboardEvent) => {
    if (printablePromptKey(event)) receive(event);
  } };
}

function canReceive(field: HTMLTextAreaElement): boolean {
  return field.isConnected && !field.disabled && !field.readOnly && !document.hidden &&
    !field.closest('[inert], [hidden], [aria-hidden="true"]') && !document.querySelector(overlays);
}
