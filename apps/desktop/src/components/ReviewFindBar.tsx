import { useCallback, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { ChevronDown, ChevronUp, Search, X } from 'lucide-react';
import type { ReviewFile } from '../contract';
import { stepFindIndex } from '../lib/find';
import {
  ariaKeyshortcuts, detectMacPlatform, effectiveKeymap, fixedShortcutLabel, formatChord,
  matchesFixedFindNext, matchesFixedFindPrevious, resolveKeymapAction, type EffectiveKeymap,
} from '../lib/keymap';
import {
  indexReview, MAX_REVIEW_FIND_QUERY, reviewFindResults, type ReviewFindIndex, type ReviewFindLocation,
} from '../lib/reviewFind';
import { FindPositionInput } from './FindPositionInput';

interface Search<Owner, File> {
  files: Owner;
  query: string;
  location: ReviewFindLocation<File> | null;
  cursor?: { owner: symbol; index: number };
}

/** The ordered file list belongs to one successful review load. Changing
 * owner, hiding the panel or entering a comment editor retires it immediately. */
export function useReviewFind(
  files: readonly ReviewFile[] | null,
  split: boolean,
  keymap?: EffectiveKeymap,
  context?: { file: ReviewFile; diff: string },
) {
  const index = useCallback((rows: readonly ReviewFile[]) => indexReview(rows, split, context), [split, context]);
  return useIndexedReviewFind(files, index, keymap);
}

/** The ordered rows can also belong to a verified page of a saved edit.
 * A page is a search destination, never a live workspace file. */
export function useIndexedReviewFind<Owner extends object, File extends { path: string; detail?: string }>(
  files: Owner | null,
  indexFiles: (owner: Owner) => ReviewFindIndex<File>,
  keymap?: EffectiveKeymap,
) {
  const bindings = useMemo(() => keymap ?? effectiveKeymap({}, detectMacPlatform()), [keymap]);
  const { isMac } = bindings;
  const shortcut = bindings.bindings.findInSession;
  const trigger = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const restore = useRef<HTMLElement | null>(null);
  const [search, setSearch] = useState<Search<Owner, File> | null>(null);
  const open = !!files && files === search?.files;
  const query = open ? search.query : '';
  const index = useMemo(() => open ? indexFiles(files) : null, [files, open, indexFiles]);
  const results = useMemo(() => index && query ? reviewFindResults(index, query) : null, [index, query]);
  const count = results?.count ?? 0;
  // A direct jump already has its packed offset. Resolve by source line
  // only when a layout or context change produces a different index.
  const resultOwner = useMemo(() => Symbol(), [results]);
  // The first result belongs to the search that chose it. A responsive
  // split can put an addition before a deletion without changing the
  // query. Snapshot only the location when the search changes, never
  // the previous index or text. A new query starts at its own first hit.
  const first = useMemo(() => results && !search?.location
    ? { owner: resultOwner, location: results.at(0) } : null, [search]);
  const current = useMemo(() => {
    if (search?.cursor?.owner === resultOwner) return search.cursor.index;
    if (first?.owner === resultOwner) return 0;
    return results?.current(search?.location ?? first?.location ?? null) ?? 0;
  }, [results, search, resultOwner, first]);
  const jumpOwner = useMemo(() => Symbol(), [results, search]);
  // A repeated step must reveal a lone match again after scrolling or folding.
  const position = useMemo(() => {
    if (!results || !count) return null;
    const location = results.at(current)!;
    return { ...location, marks: results.marks(current) };
  }, [results, count, current, search]);

  useLayoutEffect(() => {
    if (!open) {
      restore.current = null;
      setSearch(null);
      return;
    }
    input.current?.focus();
  }, [open]);

  function focus() {
    if (!files) return;
    if (open) {
      input.current?.focus();
      input.current?.select();
      return;
    }
    const node = document.activeElement;
    restore.current = node instanceof HTMLElement && trigger.current?.closest('.review-panel')?.contains(node)
      ? node : trigger.current;
    setSearch({ files, query: '', location: null });
  }
  function dismiss() {
    setSearch(null);
  }
  function close() {
    dismiss();
    const node = restore.current;
    const target = node?.isConnected && !node.matches(':disabled') ? node : trigger.current;
    target?.focus({ preventScroll: true });
  }
  function jump(index: number) {
    if (!results || !search || search.files !== files) return false;
    const location = results.at(index);
    if (!location) return false;
    setSearch({ ...search, location, cursor: { owner: resultOwner, index } });
    return true;
  }
  function step(delta: -1 | 1) {
    if (!count) return;
    if (document.activeElement?.closest('.review-find-bar .find-jump-control')) input.current?.focus({ preventScroll: true });
    jump(stepFindIndex(current, count, delta));
  }
  function handleKey(event: KeyboardEvent<HTMLElement>, fromPicker = false) {
    const target = event.target instanceof Element ? event.target : null;
    if (event.defaultPrevented || !target || !event.currentTarget.contains(target)) return false;
    const bar = target.closest('.review-find-bar');
    if (event.nativeEvent.isComposing || event.keyCode === 229 || event.getModifierState?.('AltGraph')) {
      if (bar) event.stopPropagation();
      return !!bar;
    }
    const find = resolveKeymapAction(event, bindings) === 'findInSession';
    if (!files || (!bar && !fromPicker && target.closest('textarea,input,select,[contenteditable],[data-review-comment-ui]'))) {
      // Disabled during loading or comment entry. Never focus the transcript
      // search behind a draft or consume an editor's ordinary text keys.
      if (find) event.stopPropagation();
      return false;
    }
    if (find) focus();
    else if (!open) return false;
    else if (event.key === 'Escape' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) {
      if (!event.repeat) close();
    }
    else if (matchesFixedFindNext(event, isMac)) step(1);
    else if (matchesFixedFindPrevious(event, isMac)) step(-1);
    else if ((event.key === 'F3' || (event.key === 'Enter' && target === input.current)) &&
        !event.altKey && !event.metaKey && !event.ctrlKey) step(event.shiftKey ? -1 : 1);
    else return !!bar;
    event.preventDefault();
    event.stopPropagation();
    return true;
  }
  return {
    available: !!files, trigger, input, open, query, count, current, position, isMac,
    handleKey, step, jump, jumpOwner, close, dismiss, toggle: open ? close : focus, partial: !!index?.partial,
    rememberPosition() {
      // Pin the currently displayed source line before revealing or
      // retiring extra context, which can add or remove matches.
      if (search && position && !search.location) {
        setSearch({ ...search, location: { row: position.row, start: position.start } });
      }
    },
    change(value: string) {
      if (files) setSearch({ files, query: value.slice(0, MAX_REVIEW_FIND_QUERY), location: null });
    },
    shortcut: shortcut[0] ? formatChord(shortcut[0], isMac) : '',
    ariaShortcut: ariaKeyshortcuts(shortcut, isMac),
  };
}

type ReviewFind = ReturnType<typeof useIndexedReviewFind>;

export function ReviewFindButton({ find }: { find: ReviewFind }) {
  return (
    <button type="button" ref={find.trigger} className="icon-button review-action"
      aria-label="Find in changes" aria-expanded={find.open} aria-keyshortcuts={find.ariaShortcut}
      title={'Find in changes' + (find.shortcut ? ' (' + find.shortcut + ')' : '')}
      onClick={find.toggle} disabled={!find.available}>
      <Search size={14} aria-hidden="true" />
    </button>
  );
}

export function ReviewFindBar({ find, partial }: { find: ReviewFind; partial?: boolean }) {
  if (!find.open) return null;
  const { input, query, current, count, isMac } = find;
  const row = find.position?.row;
  const label = row ? [row.file.path, row.file.detail, (row.side === 'old' ? 'Before' : 'After') + ' line ' + row.line]
    .filter(Boolean).join(' · ') : '';
  return (
    <div className="find-bar review-find-bar" role="search" aria-label="Find in changes" data-quote-ignore>
      <input type="text" ref={input} className="find-input" aria-label="Find in changes"
        placeholder="Find in changes" maxLength={MAX_REVIEW_FIND_QUERY}
        spellCheck={false} autoComplete="off" autoCapitalize="none" autoCorrect="off"
        value={query} onChange={(event) => find.change(event.target.value)} />
      <FindPositionInput input={input} current={current} total={count} query={query}
        owner={find.jumpOwner} jump={find.jump} title={label || 'Searches loaded diff lines'}>
        {row && <span className="sr-only">, {label}</span>}
        {query && (find.partial || partial) && <span title="Some changes could not be searched"> · partial</span>}
      </FindPositionInput>
      <span className="find-actions" onMouseDown={(event) => {
        if (document.activeElement === input.current) event.preventDefault();
      }}>
        <button type="button" className="find-button" aria-label="Previous match"
          title={'Previous match (' + fixedShortcutLabel('findPrevious', isMac) + ' / Shift+Enter)'}
          onClick={() => find.step(-1)} disabled={!count}>
          <ChevronUp size={14} aria-hidden="true" />
        </button>
        <button type="button" className="find-button" aria-label="Next match"
          title={'Next match (' + fixedShortcutLabel('findNext', isMac) + ' / Enter)'}
          onClick={() => find.step(1)} disabled={!count}>
          <ChevronDown size={14} aria-hidden="true" />
        </button>
        <button type="button" className="find-button find-close" aria-label="Close review search"
          title="Close review search (Esc)" onClick={find.close}>
          <X size={14} aria-hidden="true" />
        </button>
      </span>
    </div>
  );
}
