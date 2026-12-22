// Receive only otherwise-unhandled input. Paste uses the WebView's own single
// paste event (including Shift+Insert), never a second clipboard read on keydown.
import { useCallback, useEffect, useLayoutEffect, useRef } from 'react';
import { composerClipboard, inlineText } from './composerPaste';
import { handleFieldPaste, insertFieldText } from './fieldEdit';

interface Draft {
  composerOwner: number;
  composerRevision: number;
  draft: string;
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

export function useTypeToCompose(rendered: Draft, current: () => Draft | null) {
  const target = useRef<ComposeTarget | null>(null);
  const latest = useRef({ rendered, current });
  useLayoutEffect(() => { latest.current = { rendered, current }; });
  const composing = useRef(false);
  const clickedTranscript = useRef<Element | null>(null);

  const receive = useCallback((event: KeyboardEvent | ClipboardEvent) => {
    if (event.defaultPrevented || !event.cancelable || composing.current || document.hidden ||
        document.designMode === 'on' || document.fullscreenElement) return;
    const active = document.activeElement;
    if (active === document.body) {
      if (document.body.isContentEditable || document.body.hasAttribute('contenteditable') ||
          ![window, document, document.body, document.documentElement].some((node) => node === event.target)) return;
    } else if (!active || active !== clickedTranscript.current || event.target !== active) return;

    const surface = target.current;
    const field = surface?.field;
    const origin = latest.current.current();
    // Refuse a host transition before React commits its new composer. Never
    // overwrite an unsynchronized native edit or read the clipboard too early.
    if (!origin || !field || !surface || origin.composerOwner !== latest.current.rendered.composerOwner ||
        origin.composerRevision !== latest.current.rendered.composerRevision ||
        field.value !== origin.draft || !field.closest('.workbench-shell') ||
        !canReceive(field) || document.getSelection()?.isCollapsed === false) return;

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
  }, []);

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
    function start() { composing.current = true; }
    function end() { composing.current = false; }
    function clear() { end(); clickedTranscript.current = null; }
    window.addEventListener('click', click, true);
    window.addEventListener('compositionstart', start, true);
    window.addEventListener('compositionend', end, true);
    window.addEventListener('blur', clear, true);
    window.addEventListener('paste', receive);
    return () => {
      window.removeEventListener('click', click, true);
      window.removeEventListener('compositionstart', start, true);
      window.removeEventListener('compositionend', end, true);
      window.removeEventListener('blur', clear, true);
      window.removeEventListener('paste', receive);
    };
  }, [receive]);

  return { target, key: (event: KeyboardEvent) => {
    if (printablePromptKey(event)) receive(event);
  } };
}

function canReceive(field: HTMLTextAreaElement): boolean {
  return field.isConnected && !field.disabled && !field.readOnly && !document.hidden &&
    !field.closest('[inert], [hidden], [aria-hidden="true"]') && !document.querySelector(overlays);
}
