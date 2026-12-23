// T17 compact in-session find bar (⌘F). Rendered inside the workbench above
// the transcript; the transcript marks are drawn by App's overlay (findDom).
import { useId, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { ArrowLeft, ChevronDown, ChevronsDown, ChevronsUp, ChevronUp, Search, X } from 'lucide-react';
import { findStatusLabel, stepFindIndex } from '../lib/find';
import { FIND_HIGHLIGHT_LIMIT, FIND_PREVIEW_LIMIT, findScale, type FindPreview } from '../lib/findDom';
import { detectMacPlatform, fixedShortcutLabel, matchesFixedFindNext, matchesFixedFindPrevious } from '../lib/keymap';

interface PreviewCursor {
  owner: FindPreview[];
  rows: FindPreview[];
  index: number;
}

export function FindBar({
  query,
  current,
  total,
  previews,
  onBrowse,
  onPick,
  inputRef,
  onQueryChange,
  onNext,
  onPrevious,
  onClose,
  onBack,
}: {
  query: string;
  current: number;
  total: number;
  previews: FindPreview[];
  onBrowse: (owner: FindPreview[], first: number) => FindPreview[];
  onPick: (match: FindPreview) => void;
  inputRef: RefObject<HTMLInputElement | null>;
  onQueryChange: (query: string) => void;
  onNext: () => void;
  onPrevious: () => void;
  onClose: () => void;
  onBack?: () => void;
}) {
  const status = findStatusLabel(current, total, query);
  const listId = useId();
  const list = useRef<HTMLDivElement>(null);
  const back = useRef<HTMLButtonElement>(null);
  const [cursor, setCursor] = useState<PreviewCursor | 'hover' | null>(null);
  const open = cursor !== null && previews.length > 0;
  const pinned = cursor !== 'hover' && cursor !== null;
  const page = pinned && cursor.owner === previews ? cursor : null;
  const rows = page?.rows ?? previews;
  const first = rows[0]?.index ?? 0;
  const last = first + rows.length - 1;
  const selected = rows.find((row) => row.index === (page?.index ?? current)) ?? rows[0];
  const optionId = (index: number) => listId + '-' + index;
  const hint = total > FIND_HIGHLIGHT_LIMIT
    ? 'The nearest ' + FIND_HIGHLIGHT_LIMIT + ' matches are highlighted.' : undefined;
  function browse(index: number) {
    let choices = rows;
    if (index < first || index > last) {
      // Page at the edge, including a wrap across the first or last result.
      const offset = index < first ? Math.min(index, first - FIND_PREVIEW_LIMIT)
        : Math.max(first + FIND_PREVIEW_LIMIT, index - FIND_PREVIEW_LIMIT + 1);
      const start = Math.max(0, Math.min(total - FIND_PREVIEW_LIMIT, offset));
      choices = onBrowse(previews, start);
    }
    if (!choices.some((row) => row.index === index)) return;
    setCursor({ owner: previews, rows: choices, index });
    inputRef.current?.focus({ preventScroll: true });
  }
  function step(move: () => void) {
    setCursor(null);
    move();
  }
  function select(row: FindPreview) {
    setCursor(null);
    onPick(row);
    inputRef.current?.focus({ preventScroll: true });
  }
  useLayoutEffect(() => {
    if (!open) return;
    const viewport = list.current;
    const menu = viewport?.parentElement;
    if (!viewport || !menu) return;
    const bar = menu.closest<HTMLElement>('.session-find-bar');
    const shell = bar?.closest<HTMLElement>('.workbench-shell');
    // Docked terminals and UI zoom can leave less than 45vh. Constrain
    // the list to the chat, then reveal the active option inside it.
    const layout = () => {
      const bounds = shell?.getBoundingClientRect();
      if (shell && bounds?.height) {
        const room = (bounds.bottom - menu.getBoundingClientRect().top) / findScale(shell, bounds);
        menu.style.setProperty('--find-preview-room', Math.max(0, Math.floor(room)) + 'px');
      }
      const item = viewport.querySelector<HTMLElement>('[aria-selected="true"]');
      if (!item) return;
      if (item.offsetTop < viewport.scrollTop) viewport.scrollTop = item.offsetTop;
      else if (item.offsetTop + item.offsetHeight > viewport.scrollTop + viewport.clientHeight) {
        viewport.scrollTop = item.offsetTop + item.offsetHeight - viewport.clientHeight;
      }
    };
    layout();
    if (!bar || !shell || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(layout);
    observer.observe(shell);
    observer.observe(bar);
    if (bar.parentElement) observer.observe(bar.parentElement);
    return () => observer.disconnect();
  }, [open, selected?.index]);
  // Find next/previous are fixed keys, but their labels are platform-aware
  // (⌘G/⇧⌘G on macOS, Ctrl+G/Ctrl+Shift+G elsewhere) — T50 hint consistency.
  const isMac = detectMacPlatform();
  const nextLabel = fixedShortcutLabel('findNext', isMac);
  const previousLabel = fixedShortcutLabel('findPrevious', isMac);
  return (
    <div className="find-bar session-find-bar" role="search" aria-label="Find in session"
      onMouseLeave={() => setCursor((value) => value === 'hover' ? null : value)}
      onBlur={(event) => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setCursor(null);
      }}
      onKeyDown={(event) => {
        if (event.key === 'Escape' && !event.nativeEvent.isComposing && event.keyCode !== 229 && open) {
          event.preventDefault();
          event.stopPropagation();
          setCursor(null);
          inputRef.current?.focus({ preventScroll: true });
        }
      }}>
      {onBack ? (
        <button type="button" className="find-button" ref={back} onClick={onBack}
          title="Return to Quick switcher" aria-label="Return to Quick switcher">
          <ArrowLeft size={15} aria-hidden="true" />
        </button>
      ) : <Search size={14} className="find-bar-icon" aria-hidden="true" />}
      <input
        ref={inputRef}
        type="text"
        className="find-input"
        aria-label="Find in session"
        aria-description={[
          onBack && 'Shift and Tab focuses Return to Quick switcher.',
          previews.length > 0 && 'Use Up and Down to preview matches. Enter jumps to the selected match.',
          total > FIND_PREVIEW_LIMIT && previews.length > 0 && 'Page Up and Page Down browse more matches.',
        ].filter(Boolean).join(' ') || undefined}
        role={previews.length ? 'combobox' : undefined}
        aria-expanded={previews.length ? open : undefined}
        aria-controls={open ? listId : undefined}
        aria-activedescendant={open && selected ? optionId(selected.index) : undefined}
        placeholder="Find in session"
        value={query}
        spellCheck={false}
        autoComplete="off"
        onChange={(event) => {
          setCursor(null);
          onQueryChange(event.target.value);
        }}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) return;
          if (open && (matchesFixedFindNext(event, isMac) || matchesFixedFindPrevious(event, isMac))) {
            setCursor(null);
            return; // App handles the existing next/previous shortcuts.
          }
          // WebKit can skip buttons when tabbing between text fields.
          if (event.key === 'Tab' && event.shiftKey && !event.ctrlKey && !event.altKey &&
              !event.metaKey && back.current) {
            event.preventDefault();
            event.stopPropagation();
            back.current.focus();
            return;
          }
          if (selected && !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey) {
            const byPage = event.key === 'PageDown' || event.key === 'PageUp';
            if (event.key === 'ArrowDown' || event.key === 'ArrowUp' || (byPage && total > FIND_PREVIEW_LIMIT)) {
              event.preventDefault();
              event.stopPropagation();
              const direction = event.key === 'ArrowDown' || event.key === 'PageDown' ? 1 : -1;
              const index = selected.index;
              const edge = direction === 1 ? total - 1 : 0;
              browse(byPage && index !== edge
                ? Math.max(0, Math.min(total - 1, index + direction * FIND_PREVIEW_LIMIT))
                : stepFindIndex(index, total, direction));
              return;
            }
          }
          if (event.key === 'Enter') {
            event.preventDefault();
            event.stopPropagation();
            if (onBack && event.repeat) return;
            if (open && selected && pinned && !event.shiftKey) {
              // A stream edit may replace the preview between key presses.
              if (page) select(selected);
              else setCursor(null);
            } else step(event.shiftKey ? onPrevious : onNext);
          } else if (event.key === 'Escape' && !open) {
            event.preventDefault();
            event.stopPropagation();
            onClose();
          }
        }}
      />
      {previews.length > 0 ? <button type="button" className="find-status find-preview-trigger"
        data-find-status aria-label={'Preview matches, ' + status} aria-haspopup="listbox"
        aria-expanded={open} aria-controls={open ? listId : undefined}
        title={'Preview matches (↑/↓)' + (hint ? ' · ' + hint : '')}
        onMouseEnter={() => setCursor((value) => value ?? 'hover')}
        onClick={() => {
          setCursor(pinned ? null : { owner: previews, rows: previews, index: current });
          inputRef.current?.focus({ preventScroll: true });
        }}>
        <span role="status" aria-live="polite">{status}</span>
        <ChevronDown size={12} aria-hidden="true" />
      </button> : <span
        className={`find-status${status === 'No matches' ? ' is-empty' : ''}`}
        title={hint}
        role="status"
        aria-live="polite"
        data-find-status
      >
        {status || 'Type to search'}
      </span>}
      {open && <div className="find-previews">
        {total > FIND_PREVIEW_LIMIT && (
          <div className="find-preview-pages" role="group" aria-label="Preview pages"
            onMouseDown={(event) => event.preventDefault()}>
            <button type="button" className="find-button" tabIndex={-1} disabled={selected?.index === 0}
              aria-label="First preview" title="First preview" onClick={() => browse(0)}>
              <ChevronsUp size={14} aria-hidden="true" />
            </button>
            <button type="button" className="find-button" tabIndex={-1} disabled={first === 0}
              aria-label="Previous preview page" title="Previous preview page (Page Up)" onClick={() => browse(first - 1)}>
              <ChevronUp size={14} aria-hidden="true" />
            </button>
            <span>{first + 1}–{last + 1}</span>
            <button type="button" className="find-button" tabIndex={-1} disabled={last === total - 1}
              aria-label="Next preview page" title="Next preview page (Page Down)" onClick={() => browse(last + 1)}>
              <ChevronDown size={14} aria-hidden="true" />
            </button>
            <button type="button" className="find-button" tabIndex={-1} disabled={selected?.index === total - 1}
              aria-label="Last preview" title="Last preview" onClick={() => browse(total - 1)}>
              <ChevronsDown size={14} aria-hidden="true" />
            </button>
          </div>
        )}
        <div id={listId} ref={list} role="listbox" aria-label="Preview matches">
          {rows.map((row) => <button type="button" role="option" key={row.index}
            id={optionId(row.index)} aria-selected={selected?.index === row.index} tabIndex={-1}
            aria-posinset={row.index + 1} aria-setsize={total}
            onMouseDown={(event) => event.preventDefault()} onClick={() => select(row)}>
            <span className="muted">{row.source} · {row.index + 1}</span>
            <span dir="auto">{row.before}<mark>{row.match}</mark>{row.after}</span>
          </button>)}
        </div>
      </div>}
      <span className="find-actions">
        <button
          type="button"
          className="find-button"
          aria-label="Previous match"
          title={`Previous match (${previousLabel} / Shift+Enter)`}
          onMouseDown={(event) => { if (event.button === 0) event.preventDefault(); }}
          onClick={() => step(onPrevious)}
          disabled={total === 0}
        >
          <ChevronUp size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="find-button"
          aria-label="Next match"
          title={`Next match (${nextLabel} / Enter)`}
          onMouseDown={(event) => { if (event.button === 0) event.preventDefault(); }}
          onClick={() => step(onNext)}
          disabled={total === 0}
        >
          <ChevronDown size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="find-button find-close"
          aria-label="Close find"
          title="Close find (Esc)"
          onClick={onClose}
        >
          <X size={14} aria-hidden="true" />
        </button>
      </span>
    </div>
  );
}
