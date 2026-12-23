// T17 compact in-session find bar (⌘F). Rendered inside the workbench above
// the transcript; the transcript marks are drawn by App's overlay (findDom).
import { useEffect, useId, useRef, useState, type RefObject } from 'react';
import { ArrowLeft, ChevronDown, ChevronUp, Search, X } from 'lucide-react';
import { findStatusLabel } from '../lib/find';
import { FIND_HIGHLIGHT_LIMIT, type FindPreview } from '../lib/findDom';
import { detectMacPlatform, fixedShortcutLabel } from '../lib/keymap';

export function FindBar({
  query,
  current,
  total,
  previews,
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
  const [cursor, setCursor] = useState<number | 'hover' | null>(null);
  const open = cursor !== null && previews.length > 0;
  const selected = previews.find((row) => row.index === cursor) ??
    previews.find((row) => row.index === current) ?? previews[0];
  const optionId = (index: number) => listId + '-' + index;
  const hint = total > FIND_HIGHLIGHT_LIMIT
    ? 'The nearest ' + FIND_HIGHLIGHT_LIMIT + ' matches are highlighted.' : undefined;
  function select(row: FindPreview) {
    setCursor(null);
    onPick(row);
    inputRef.current?.focus({ preventScroll: true });
  }
  useEffect(() => {
    if (!open) return;
    list.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' });
  }, [open, selected?.index]);
  // Find next/previous are fixed keys, but their labels are platform-aware
  // (⌘G/⇧⌘G on macOS, Ctrl+G/Ctrl+Shift+G elsewhere) — T50 hint consistency.
  const isMac = detectMacPlatform();
  const nextLabel = fixedShortcutLabel('findNext', isMac);
  const previousLabel = fixedShortcutLabel('findPrevious', isMac);
  return (
    <div className="find-bar" role="search" aria-label="Find in session"
      onMouseLeave={() => setCursor((value) => value === 'hover' ? null : value)}
      onBlur={(event) => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setCursor(null);
      }}
      onKeyDown={(event) => {
        if (event.key === 'Escape' && !event.nativeEvent.isComposing && open) {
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
        aria-description={onBack ? 'Shift and Tab focuses Return to Quick switcher.' : undefined}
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
          if (event.nativeEvent.isComposing || event.keyCode === 229) return;
          // WebKit can skip buttons when tabbing between text fields.
          if (event.key === 'Tab' && event.shiftKey && !event.ctrlKey && !event.altKey &&
              !event.metaKey && back.current) {
            event.preventDefault();
            event.stopPropagation();
            back.current.focus();
            return;
          }
          if (selected && (event.key === 'ArrowDown' || event.key === 'ArrowUp') &&
              !event.ctrlKey && !event.metaKey && !event.shiftKey) {
            event.preventDefault();
            event.stopPropagation();
            const offset = previews.indexOf(selected) + (event.key === 'ArrowDown' ? 1 : -1);
            setCursor(previews[(offset + previews.length) % previews.length]!.index);
            return;
          }
          if (event.key === 'Enter') {
            event.preventDefault();
            event.stopPropagation();
            if (onBack && event.repeat) return;
            if (open && selected && typeof cursor === 'number' && !event.shiftKey) select(selected);
            else if (event.shiftKey) onPrevious();
            else onNext();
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
        title={hint ?? 'Preview nearby matches (↑/↓)'}
        onMouseEnter={() => setCursor((value) => value ?? 'hover')}
        onClick={() => {
          setCursor(typeof cursor === 'number' ? null : current);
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
      {open && <div id={listId} ref={list} role="listbox" aria-label="Nearby results" className="find-previews">
        {previews.map((row) => <button type="button" role="option" key={row.index}
          id={optionId(row.index)} aria-selected={selected?.index === row.index} tabIndex={-1}
          aria-posinset={row.index + 1} aria-setsize={total}
          onMouseDown={(event) => event.preventDefault()} onClick={() => select(row)}>
          <span className="muted">{row.source} · {row.index + 1}</span>
          <span dir="auto">{row.before}<mark>{row.match}</mark>{row.after}</span>
        </button>)}
      </div>}
      <span className="find-actions">
        <button
          type="button"
          className="find-button"
          aria-label="Previous match"
          title={`Previous match (${previousLabel} / Shift+Enter)`}
          onClick={onPrevious}
          disabled={total === 0}
        >
          <ChevronUp size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="find-button"
          aria-label="Next match"
          title={`Next match (${nextLabel} / Enter)`}
          onClick={onNext}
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
