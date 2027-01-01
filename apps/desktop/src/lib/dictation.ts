import { watchVisibility, windowVisible } from './visibility';
import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { beginDictation, endDictation, type DictationEvent } from '../contract';
import { isPrivateCommand, isPrivatePrefix } from './secretCommands';
import { trackDictationHold } from './dictationHold';

export type DictationStatus =
  | { phase: 'preparing' | 'finishing' }
  | { phase: 'listening'; started: number }
  | { phase: 'error'; message: string; summary: string };

interface Recording {
  finish(): void;
  abort(): void;
  current(): boolean;
  listening(): boolean;
}

// Only public, static device guidance may reach the UI. Do not echo raw IPC
// exceptions (which can include native paths) or any partial transcription.
const unavailable = 'Dictation unavailable. Check your microphone and installed speech languages.';
const guidance = new Map([
  ['Voice input requires macOS or Windows.', 'Use macOS or Windows.'],
  ['Local speech recognition is unavailable. Check your installed speech languages.', 'Check speech languages.'],
  ['Return to the current chat to start voice input.', 'Return to this chat.'],
  ['Allow Microphone and Speech Recognition for TruongCode in System Settings → Privacy & Security.', 'Allow mic and speech access.'],
  ["Check the Mac's input device and microphone settings.", 'Check microphone settings.'],
  ['Open the installed TruongCode app to use dictation.', 'Use the installed app.'],
  ['Check the default microphone and Windows microphone privacy settings.', 'Check microphone access.'],
  ['Windows could not finish this recording. Try a shorter phrase.', 'Try a shorter phrase.'],
  ['No speech was recognized. Try again or check the microphone.', 'No speech detected.'],
  ['Voice input is already active.', 'Voice input is active.'],
  ['Voice input took too long to start. Check microphone permissions.', 'Check microphone access.'],
  ['Speech recognition took too long. Try a shorter phrase.', 'Try a shorter phrase.'],
  ['The speech result could not be inserted. Try a shorter phrase.', 'Try a shorter phrase.'],
]);

function editable(field: HTMLTextAreaElement): boolean {
  return windowVisible() && field.isConnected && !field.disabled && !field.readOnly && !field.closest('[inert]') &&
    !document.querySelector('[aria-modal="true"]');
}

// Match OpenCode's word boundaries, including replacements in mid-sentence.
// Keep any padding in the same undo step as the words themselves.
function transcript(raw: string, draft: string, { start, end }: { start: number; end: number }): string | null {
  if (raw.length > 16384 || new TextEncoder().encode(raw).length > 16384) return null;
  const words = raw.trim().replace(/\r\n?/g, '\n');
  if (!words || /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(words)) return null;
  const left = draft.slice(0, start);
  const right = draft.slice(end);
  const text = (/\S$/.test(left) ? ' ' : '') + words + (/^\S/.test(right) ? ' ' : '');
  const next = left + text + right;
  return isPrivateCommand(next) || isPrivatePrefix(next) ? null : text;
}

// Only an explicit activation calls start(). A channel can beat the IPC
// result, so finish and cancellation belong to the individual request even
// when we don't know its native id yet.
export function useDictation(
  fieldRef: RefObject<HTMLTextAreaElement | null>,
  workspace: string,
  sessionId: string | null | undefined,
  draft: string,
  owns: (() => boolean) | undefined,
  insert: (field: HTMLTextAreaElement, range: { start: number; end: number }, text: string) => void,
) {
  const active = useRef<Recording | null>(null);
  const controls = useRef<HTMLDivElement>(null);
  const [status, setStatus] = useState<DictationStatus | null>(null);
  const recording = !!status && status.phase !== 'error';
  const available = !!owns && !!workspace.trim() && !isPrivateCommand(draft) && !isPrivatePrefix(draft);

  function cancel(restore = false) {
    const restoreFocus = restore && owns?.() && (!active.current || active.current.current());
    active.current?.abort();
    setStatus(null);
    const field = fieldRef.current;
    if (restoreFocus && field && editable(field)) field.focus({ preventScroll: true });
  }

  useLayoutEffect(() => {
    setStatus(null);
    return () => active.current?.abort();
  }, [workspace, sessionId, draft, owns]);

  useLayoutEffect(() => {
    if (!recording) return;
    const field = fieldRef.current;
    const check = () => {
      if (active.current && !active.current.current()) cancel();
    };
    const edit = () => { if (active.current) cancel(); };
    const blur = () => {
      // The operating system can temporarily take focus for consent.
      if (active.current?.listening()) cancel();
    };
    const leave = (event: Event) => {
      // Re-enabling Send underneath a pointer press could submit the draft.
      if (event.target instanceof Element && event.target.closest('button:disabled')) return;
      if (event.target !== field && event.target instanceof Node &&
          !controls.current?.contains(event.target)) edit();
    };
    const key = (event: KeyboardEvent) => {
      if (!active.current || event.isComposing || event.keyCode === 229) return;
      if (event.key === 'Escape' && active.current.current()) {
        event.preventDefault();
        event.stopPropagation();
        cancel(true);
      }
    };
    window.addEventListener('keydown', key, true);
    window.addEventListener('blur', blur);
    window.addEventListener('pagehide', edit);
    const unwatch = watchVisibility(check);
    document.addEventListener('focusin', leave, true);
    document.addEventListener('pointerdown', leave, true);
    field?.addEventListener('beforeinput', edit);
    field?.addEventListener('select', check);
    return () => {
      window.removeEventListener('keydown', key, true);
      window.removeEventListener('blur', blur);
      window.removeEventListener('pagehide', edit);
      unwatch();
      document.removeEventListener('focusin', leave, true);
      document.removeEventListener('pointerdown', leave, true);
      field?.removeEventListener('beforeinput', edit);
      field?.removeEventListener('select', check);
    };
  }, [recording, fieldRef, owns]);

  function start(shortcut?: KeyboardEvent) {
    const field = fieldRef.current;
    if (!field || !available || active.current || !owns?.() || !editable(field) || field.value !== draft) return;
    const range = { start: field.selectionStart, end: field.selectionEnd };
    let id: string | null = null;
    let cancelled = false;
    let ready = false;
    let finishing = false;
    let timer: number;
    let stopTracking: (() => void) | undefined;
    const request: Recording = {
      current: () => active.current === request && owns() && field === fieldRef.current && editable(field) &&
        field.value === draft && field.selectionStart === range.start && field.selectionEnd === range.end,
      listening: () => ready,
      finish() {
        if (!ready || finishing || active.current !== request) return;
        if (!request.current()) return cancel();
        stopTracking?.();
        finishing = true;
        setStatus({ phase: 'finishing' });
        // The native recognizer has a ten-second finalization limit.
        deadline(12_000, 'Speech recognition took too long. Try a shorter phrase.');
        if (id) stop(id, false);
      },
      abort() {
        if (active.current !== request) return;
        cancelled = true;
        close();
        if (id) stop(id, true);
      },
    };
    function close() {
      stopTracking?.();
      window.clearTimeout(timer);
      active.current = null;
    }
    function deadline(ms: number, reason: string) {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => fail(reason), ms);
    }
    function fail(reason: unknown, terminal = false) {
      if (active.current !== request) return;
      const current = request.current();
      if (terminal) close();
      else request.abort();
      const message = typeof reason === 'string' && guidance.has(reason) ? reason : unavailable;
      setStatus(current ? {
        phase: 'error', message, summary: guidance.get(message) ?? 'Dictation unavailable.',
      } : null);
    }
    function stop(token: string, discard: boolean) {
      void endDictation(token, discard).catch(() => { if (!discard) fail(null); });
    }
    const receive = (event: DictationEvent) => {
      if (active.current !== request) return;
      if (!request.current()) return cancel();
      if (event?.type === 'cancelled') {
        close();
        return cancel(true);
      }
      if (event?.type === 'failed') return fail(event.message, true);
      if (event?.type === 'ready') {
        if (ready) return;
        ready = true;
        window.clearTimeout(timer);
        setStatus({ phase: 'listening', started: performance.now() });
        timer = window.setTimeout(request.finish, 60_000);
        return;
      }
      if (event?.type !== 'finished' || !ready || typeof event.text !== 'string') {
        return fail(null);
      }
      const text = transcript(event.text, draft, range);
      if (!text) return fail('The speech result could not be inserted. Try a shorter phrase.', true);
      // Release first so the editor's own input event cannot cancel the edit.
      close();
      setStatus(null);
      insert(field, range, text);
    };

    active.current = request;
    if (shortcut) {
      // Start tracking before either the first render or a native reply.
      // Releasing a long hold before readiness discards this request.
      const discard = () => { if (active.current === request) cancel(); };
      stopTracking = trackDictationHold(shortcut, () => {
        if (ready) request.finish();
        else if (active.current === request) cancel(true);
      }, discard);
    }
    setStatus({ phase: 'preparing' });
    deadline(45_000, 'Voice input took too long to start. Check microphone permissions.');
    void open();
    async function open() {
      try {
        id = await beginDictation(workspace, receive);
        if (cancelled) stop(id, true);
        else if (active.current === request && finishing) stop(id, false);
      } catch (reason) {
        fail(reason, true);
      }
    }
  }

  return { status, controls, available, recording, start,
    finish: () => active.current?.finish(), cancel: () => cancel(true) };
}
