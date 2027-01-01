import { useLayoutEffect, useMemo, useRef, useState, type MouseEvent, type PointerEvent } from 'react';
import type { SessionDto } from '../contract';
import { detectMacPlatform, eventMatchesChords, matchesFixedReloadSwallow } from '../lib/keymap';
import { beginRename, usePendingRename, type TabRenameAction } from '../lib/sessionTabs';
import { validateSessionTitle } from '../lib/sessions';

type Review = {
  title: string;
  current: () => boolean;
  save: (title: string) => void;
};

export type PrepareSidebarRename = (row: {
  id: string; workspace: string; createdAt: number; label: string;
}) => {
  activate: TabRenameAction['activate'];
  review: () => Review | null;
} | null;

type Edit = {
  identity: string;
  wrapper: HTMLElement;
  review: Review;
  finish: (value: string | null, restore: boolean) => void;
};

function plain(event: MouseEvent<HTMLElement>) {
  return !event.defaultPrevented && event.button === 0 &&
    !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey;
}

// A blur can save before mouseup. Re-sorting the renamed chat under the
// pointer then loses the intended click. Hold only that row's sort key for
// this press, keeping titles, membership and all controls live.
export function useRenameOrder(sessions: readonly SessionDto[], workspace: string, active: string | null) {
  const [press, hold] = useState<{ original: SessionDto; title: string; workspace: string }>();
  function start(event: PointerEvent<HTMLElement>) {
    const field = document.activeElement;
    if (!(field instanceof HTMLInputElement) || !field.matches('.session-row-rename') ||
        !(event.target instanceof Element) || !event.target.closest('.session-row-wrap') ||
        event.target === field || event.button !== 0) return;
    const original = sessions.find(row => row.id === active && row.parent_id === null);
    const title = field.value.trim();
    if (original && title && title !== original.title.trim()) hold({ original, title, workspace });
  }
  useLayoutEffect(() => {
    if (!press) return;
    const controller = new AbortController();
    const options = { capture: true, signal: controller.signal };
    const clear = () => hold(undefined);
    let frame: number | undefined;
    for (const name of ['pointerdown', 'pointercancel', 'keydown', 'click', 'visibilitychange']) {
      window.addEventListener(name, clear, options);
    }
    window.addEventListener('blur', clear, { signal: controller.signal });
    window.addEventListener('pointerup', () => { frame = requestAnimationFrame(clear); }, options);
    return () => {
      controller.abort();
      if (frame !== undefined) cancelAnimationFrame(frame);
    };
  }, [press]);
  const ordered = useMemo(() => {
    if (!press || workspace !== press.workspace || active !== press.original.id) return sessions;
    const { original, title } = press;
    const index = sessions.findIndex(row => row.id === original.id && row.parent_id === null &&
      row.created_at === original.created_at && row.title === title);
    if (index < 0) return sessions;
    const rows = sessions.slice();
    rows[index] = { ...rows[index]!, updated_at: original.updated_at };
    return rows;
  }, [press, sessions, workspace, active]);
  return { ordered, start };
}

// One pending gesture and one editor per Recent list. Leave the memoized
// rows free of per-session keyboard, pointer and focus listeners.
export function useSidebarRename(prepare?: PrepareSidebarRename) {
  const pending = usePendingRename();
  const [editing, setEditing] = useState<Edit>();
  const restore = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    const attempt = pending.current;
    if (attempt && (!prepare || !attempt.anchor.isConnected)) attempt.cancel();
    if (editing && (!prepare || !editing.wrapper.isConnected || !editing.review.current())) setEditing(undefined);
    const wrapper = restore.current;
    restore.current = null;
    if (wrapper?.isConnected && !document.hidden && document.activeElement === document.body) {
      wrapper.querySelector<HTMLElement>('.session-row.is-active:enabled')?.focus({ preventScroll: true });
    }
  });

  function start(event: MouseEvent<HTMLButtonElement>, row: Parameters<PrepareSidebarRename>[0]) {
    pending.current?.cancel();
    const wrapper = event.currentTarget.parentElement;
    const identity = wrapper?.dataset.sessionOwner;
    if (!prepare || !wrapper || !identity || !plain(event) || event.detail !== 1) return false;
    const action = prepare(row);
    if (!action) return false;
    const attempt = beginRename(wrapper, {
      activate: action.activate,
      rename() {
        const review = action.review();
        if (!review || wrapper.dataset.sessionOwner !== identity) return;
        const edit: Edit = {
          identity, wrapper, review,
          finish(value, focus) {
            const valid = wrapper.isConnected && wrapper.dataset.sessionOwner === identity && review.current();
            if (valid && focus) restore.current = wrapper;
            setEditing(previous => previous === edit ? undefined : previous);
            if (valid && value && value !== review.title.trim()) review.save(value);
          },
        };
        setEditing(edit);
      },
    }, 'recent');
    pending.current = attempt;
    attempt.signal.addEventListener('abort', () => {
      if (pending.current === attempt) pending.current = null;
    });
    return true;
  }

  function repeat(event: MouseEvent<HTMLDivElement>) {
    const attempt = pending.current;
    if (!prepare || event.detail < 2 || !plain(event)) return;
    // A different row or menu button may have moved under the pointer.
    // Never run a second selection or an action from a mismatched press.
    event.preventDefault();
    event.stopPropagation();
    if (!attempt || attempt.anchor !== event.currentTarget || event.detail !== 2 ||
        !(event.target instanceof Element) || (event.target !== attempt.anchor && !event.target.closest('.session-row'))) {
      attempt?.cancel();
      return;
    }
    if (event.type === 'dblclick') void attempt.open();
    else attempt.repeat();
  }
  return { start, repeat, editing };
}

export function SidebarRename({ edit }: { edit: Edit }) {
  const field = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  const ended = useRef(false);
  useLayoutEffect(() => {
    const input = field.current;
    if (!input || !edit.review.current()) return;
    input.focus({ preventScroll: true });
    input.setSelectionRange(0, input.value.length, 'backward');
  }, [edit]);

  function finish(input: HTMLInputElement, save: boolean, restore: boolean) {
    if (ended.current) return;
    const next = save ? input.value.trim() : '';
    if (next && restore) {
      const error = validateSessionTitle(next);
      if (error) {
        input.setCustomValidity(error);
        input.reportValidity();
        return;
      }
    }
    ended.current = true;
    edit.finish(next || null, restore);
  }

  return <input ref={field} className="text-input session-row-rename"
    defaultValue={edit.review.title} aria-label="Rename session" aria-keyshortcuts="Enter Escape"
    title="Enter to save, Escape to cancel" dir="auto" autoComplete="off"
    onCompositionStart={() => { composing.current = true; }}
    onCompositionEnd={() => { composing.current = false; }}
    onInput={event => event.currentTarget.setCustomValidity('')}
    onBlur={event => finish(event.currentTarget, !composing.current && !document.hidden && document.hasFocus(), false)}
    onKeyDown={event => {
      event.stopPropagation();
      if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return;
      if ((event.ctrlKey || event.metaKey) && !event.altKey) {
        const mac = detectMacPlatform();
        if (matchesFixedReloadSwallow(event, mac) ||
            eventMatchesChords(event, ['Mod+R', 'Mod+W', 'Mod+P', 'Mod+F'], mac)) event.preventDefault();
      }
      if (event.key !== 'Escape' && event.key !== 'Enter') return;
      event.preventDefault();
      if (!event.repeat && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
          !event.getModifierState('AltGraph')) finish(event.currentTarget, event.key === 'Enter', true);
    }} />;
}
