// T17 compact in-session find bar (⌘F). Rendered inside the workbench above
// the transcript; the transcript marks are drawn by App's overlay (findDom).
import type { RefObject } from 'react';
import { ChevronDown, ChevronUp, Search, X } from 'lucide-react';
import { findStatusLabel } from '../lib/find';
import { detectMacPlatform, fixedShortcutLabel } from '../lib/keymap';

export function FindBar({
  query,
  current,
  total,
  inputRef,
  onQueryChange,
  onNext,
  onPrevious,
  onClose,
}: {
  query: string;
  current: number;
  total: number;
  inputRef: RefObject<HTMLInputElement | null>;
  onQueryChange: (query: string) => void;
  onNext: () => void;
  onPrevious: () => void;
  onClose: () => void;
}) {
  const status = findStatusLabel(current, total, query);
  // Find next/previous are fixed keys, but their labels are platform-aware
  // (⌘G/⇧⌘G on macOS, Ctrl+G/Ctrl+Shift+G elsewhere) — T50 hint consistency.
  const isMac = detectMacPlatform();
  const nextLabel = fixedShortcutLabel('findNext', isMac);
  const previousLabel = fixedShortcutLabel('findPrevious', isMac);
  return (
    <div className="find-bar" role="search" aria-label="Find in session">
      <Search size={14} className="find-bar-icon" aria-hidden="true" />
      <input
        ref={inputRef}
        type="text"
        className="find-input"
        aria-label="Find in session"
        placeholder="Find in session"
        value={query}
        spellCheck={false}
        autoComplete="off"
        onChange={(event) => onQueryChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Enter') {
            event.preventDefault();
            event.stopPropagation();
            if (event.shiftKey) onPrevious();
            else onNext();
          } else if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            onClose();
          }
        }}
      />
      <span
        className={`find-status${status === 'No matches' ? ' is-empty' : ''}`}
        role="status"
        aria-live="polite"
        data-find-status
      >
        {status || 'Type to search'}
      </span>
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
