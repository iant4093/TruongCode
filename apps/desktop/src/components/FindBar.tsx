// T17 compact in-session find bar (⌘F). Rendered inside the workbench above
// the transcript; the transcript marks are drawn by App's overlay (findDom).
import { useId, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { ArrowLeft, ChevronDown, ChevronsDown, ChevronsUp, ChevronUp, Search, X } from 'lucide-react';
import { findStatusLabel, stepFindIndex } from '../lib/find';
import { FIND_HIGHLIGHT_LIMIT, FIND_PREVIEW_LIMIT, findScale, type FindPreview } from '../lib/findDom';
import { previewIndex, previewStart, previewWheel } from '../lib/findPreview';
import {
  ariaKeyshortcuts, detectMacPlatform, effectiveKeymap, formatChords, sessionFindStep, type EffectiveKeymap,
} from '../lib/keymap';

interface PreviewCursor {
  owner: FindPreview[];
  rows: FindPreview[];
  index: number;
  floating?: boolean;
  invalid?: string;
}

export function FindBar({
  keymap = effectiveKeymap({}, detectMacPlatform()),
  regionKeys,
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
  keymap?: EffectiveKeymap;
  regionKeys?: string;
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
  const count = useRef<HTMLButtonElement>(null);
  const rail = useRef<HTMLInputElement>(null);
  const pressed = useRef<FindPreview | null>(null);
  const composing = useRef<FindPreview[] | null>(null);
  const composingQuery = useRef(false);
  const wheel = useRef(0);
  const hoverTimer = useRef<number | undefined>(undefined);
  const previewEnter = useRef(false);
  const [cursor, setCursor] = useState<PreviewCursor | 'hover' | null>(null);
  const open = cursor !== null && previews.length > 0;
  const armed = cursor !== 'hover' && cursor !== null;
  const pinned = armed && !cursor.floating;
  const page = armed && cursor.owner === previews ? cursor : null;
  const changed = armed && !page;
  const changedHint = 'Matches changed. Reopen previews to choose a result.';
  const rows = page?.rows ?? previews;
  const first = rows[0]?.index ?? 0;
  const last = first + rows.length - 1;
  const selected = rows.find((row) => row.index === (page?.index ?? current)) ?? rows[0];
  const optionId = (index: number) => listId + '-' + index;
  const hint = total > FIND_HIGHLIGHT_LIMIT
    ? 'The nearest ' + FIND_HIGHLIGHT_LIMIT + ' matches are highlighted.' : undefined;
  const selectionHint = total && !open
    ? 'Shift+F10 offers Select match in transcript for a fully visible result. Press Shift+F10 again for message actions.'
    : undefined;
  function browse(index: number, from: 'query' | 'control' | 'wheel' = 'query') {
    if (index < 0 || index >= total || (from !== 'query' && changed)) return false;
    let choices = rows;
    if (index < first || index > last) {
      choices = onBrowse(previews, previewStart(index, first, total));
    }
    if (!choices.some((row) => row.index === index)) return false;
    if (from !== 'wheel') wheel.current = 0;
    setCursor({ owner: previews, rows: choices, index, floating: from === 'wheel' && !pinned });
    if (from === 'query') inputRef.current?.focus({ preventScroll: true });
    return true;
  }
  function pin() {
    if (selected && !pinned) browse(selected.index, 'control');
  }
  function editNumber(raw: string) {
    const index = previewIndex(raw, total);
    if (index !== null && !composing.current && browse(index, 'control')) return;
    if (selected && !changed) {
      setCursor({ owner: previews, rows, index: selected.index, invalid: raw.length <= 16 ? raw : '' });
    }
  }
  function leave() {
    window.clearTimeout(hoverTimer.current);
    hoverTimer.current = window.setTimeout(() => {
      setCursor(value => value === 'hover' || value?.floating ? null : value);
    }, 160);
  }
  function step(move: () => void) {
    setCursor(null);
    move();
  }
  function select(row: FindPreview) {
    setCursor(null);
    if (!changed) onPick(row);
    inputRef.current?.focus({ preventScroll: true });
  }
  useLayoutEffect(() => {
    wheel.current = 0;
    composing.current = null;
  }, [open, previews]);
  useLayoutEffect(() => {
    if (!open) {
      pressed.current = null;
      if (cursor !== null) setCursor(null);
    }
    return () => window.clearTimeout(hoverTimer.current);
  }, [open]);
  // React's delegated wheel handler is passive. Bind to the two actual
  // controls so the scrollable list, text fields and transcript remain native.
  useLayoutEffect(() => {
    if (!open || !selected || total < 2 || changed) return;
    const trigger = count.current;
    const slider = rail.current;
    let index = selected.index;
    function move(event: WheelEvent) {
      if (composing.current) return;
      const delta = previewWheel(event, wheel.current);
      if (!delta) return;
      event.preventDefault();
      wheel.current = delta.remainder;
      if (!delta.steps) return;
      const next = ((index + delta.steps) % total + total) % total;
      if (browse(next, 'wheel')) index = next;
    }
    trigger?.addEventListener('wheel', move, { passive: false });
    slider?.addEventListener('wheel', move, { passive: false });
    return () => {
      trigger?.removeEventListener('wheel', move);
      slider?.removeEventListener('wheel', move);
    };
  });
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
      // Integer offsets can clip the row by two physical pixels at 120%.
      // Round outward from the measured edges, scrolling only the list.
      const port = viewport.getBoundingClientRect();
      const choice = item.getBoundingClientRect();
      const scale = findScale(viewport, port);
      const height = port.height ? Math.floor(port.height / scale) : viewport.clientHeight;
      const top = choice.height ? Math.floor((choice.top - port.top) / scale) : item.offsetTop - viewport.scrollTop;
      const bottom = choice.height ? Math.ceil((choice.bottom - port.top) / scale) : top + item.offsetHeight;
      if (bottom - top > height) {
        // A wrapped snippet may be taller than the list. Keep it centered
        // where possible, with the match (or its first line) in view.
        let delta = (top + bottom - height) / 2;
        const mark = item.querySelector('mark')?.getBoundingClientRect();
        if (mark?.height) {
          const start = (mark.top - port.top) / scale;
          const end = (mark.bottom - port.top) / scale;
          delta = mark.height > height * scale ? Math.round(start)
            : Math.min(Math.floor(start), Math.max(Math.ceil(end) - height, delta));
        }
        viewport.scrollTop += delta;
      } else if (top < 0) viewport.scrollTop += top;
      else if (bottom > height) viewport.scrollTop += bottom - height;
    };
    layout();
    if (!bar || !shell || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(layout);
    observer.observe(shell);
    observer.observe(bar);
    if (bar.parentElement) observer.observe(bar.parentElement);
    return () => observer.disconnect();
  }, [open, selected?.index, rows]);
  const { bindings, isMac } = keymap;
  const nextLabel = [...formatChords(bindings.findNext, isMac), 'Enter'].join(' / ');
  const previousLabel = [...formatChords(bindings.findPrevious, isMac), 'Shift+Enter'].join(' / ');
  return (
    <div className="find-bar session-find-bar" role="search" aria-label="Find in session" aria-keyshortcuts={regionKeys}
      onMouseEnter={() => window.clearTimeout(hoverTimer.current)}
      onMouseLeave={() => { if (open && !pinned) leave(); }}
      onBlur={(event) => {
        const slider = rail.current;
        // WebKit blurs a range under the pointer as its native drag starts.
        // Keep that one gesture alive without capturing a later focus change.
        if (slider && event.target === slider && !event.relatedTarget && slider.matches(':active')) {
          queueMicrotask(() => {
            const doc = slider.ownerDocument;
            if (slider === rail.current && slider.isConnected && slider.matches(':active') &&
                doc.hasFocus() && doc.activeElement === doc.body) slider.focus({ preventScroll: true });
          });
          return;
        }
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setCursor(null);
      }}
      onKeyDown={(event) => {
        if (event.key === 'Escape' && !composing.current && !event.nativeEvent.isComposing && event.keyCode !== 229 && open) {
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
        title={selectionHint}
        aria-keyshortcuts="Shift+F10"
        aria-description={[
          selectionHint,
          onBack && 'Shift and Tab focuses Return to Quick switcher.',
          previews.length > 0 && 'Use Up and Down to preview matches. Enter jumps to the selected match.',
          total > FIND_PREVIEW_LIMIT && previews.length > 0 &&
            'Page Up and Page Down browse more matches. Tab to the match number to preview a specific result.',
        ].filter(Boolean).join(' ') || undefined}
        role={previews.length ? 'combobox' : undefined}
        aria-expanded={previews.length ? open : undefined}
        aria-controls={open ? listId : undefined}
        aria-activedescendant={open && selected ? optionId(selected.index) : undefined}
        placeholder="Find in session"
        value={query}
        spellCheck={false}
        autoComplete="off"
        onCompositionStart={event => { composingQuery.current = true; event.currentTarget.dataset.composing = 'true'; }}
        onCompositionEnd={event => { composingQuery.current = false; delete event.currentTarget.dataset.composing; }}
        onBlur={event => { composingQuery.current = false; delete event.currentTarget.dataset.composing; }}
        onChange={(event) => {
          setCursor(null);
          onQueryChange(event.target.value);
        }}
        onKeyDown={(event) => {
          if (composingQuery.current || event.nativeEvent.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) {
            event.stopPropagation();
            return;
          }
          if (open && sessionFindStep(event, keymap) !== null) {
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
            if (event.repeat && (onBack || previewEnter.current || open)) return;
            previewEnter.current = open && armed && !event.shiftKey;
            if (open && selected && armed && !event.shiftKey) {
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
      {previews.length > 0 ? <button type="button" ref={count} className="find-status find-preview-trigger"
        data-find-status aria-label={'Preview matches, ' + status} aria-haspopup="listbox"
        aria-expanded={open} aria-controls={open ? listId : undefined}
        title={'Preview matches (↑/↓) · Scroll to browse' + (hint ? ' · ' + hint : '')}
        onMouseEnter={() => setCursor((value) => value ?? 'hover')}
        onMouseDown={event => { if (event.button === 0) event.preventDefault(); }}
        onClick={() => {
          if (pinned) setCursor(null);
          else pin();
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
        {total > FIND_PREVIEW_LIMIT && selected && (
          <div className="find-preview-pages" role="group" aria-label="Preview pages"
            onMouseDown={(event) => {
              if (!(event.target instanceof HTMLInputElement)) event.preventDefault();
            }}>
            <button type="button" className="find-button" tabIndex={-1} disabled={selected?.index === 0}
              aria-label="First preview" title="First preview" onClick={() => browse(0)}>
              <ChevronsUp size={14} aria-hidden="true" />
            </button>
            <button type="button" className="find-button" tabIndex={-1} disabled={first === 0}
              aria-label="Previous preview page" title="Previous preview page (Page Up)" onClick={() => browse(first - 1)}>
              <ChevronUp size={14} aria-hidden="true" />
            </button>
            <div className="find-preview-position" onFocus={pin}
              onKeyDown={event => {
                if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229 ||
                    event.getModifierState('AltGraph')) {
                  event.stopPropagation();
                  return;
                }
                if (sessionFindStep(event, keymap) !== null) {
                  setCursor(null);
                  inputRef.current?.focus({ preventScroll: true });
                  return;
                }
                if (event.key === 'Enter') {
                  event.preventDefault();
                  event.stopPropagation();
                  if (event.repeat || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
                  previewEnter.current = true;
                  if (!page || page.invalid === undefined) select(selected);
                } else if (/^(Arrow(Up|Down|Left|Right)|Home|End|PageUp|PageDown|Backspace|Delete)$/.test(event.key)) {
                  event.stopPropagation(); // Preserve native range and text editing.
                }
              }}>
              <input type="text" className="find-preview-number" inputMode="numeric" autoComplete="off"
                spellCheck={false} aria-label="Preview match number" aria-controls={listId}
                aria-description={changed ? changedHint : 'Type a number from 1 to ' + total + '. Enter jumps to the preview.'}
                title={changed ? changedHint : 'Preview a match from 1 to ' + total + ' · Enter to jump'}
                aria-invalid={page?.invalid !== undefined}
                readOnly={changed}
                placeholder={changed ? 'Updated' : undefined}
                value={changed ? '' : page?.invalid ?? String(selected.index + 1)}
                onFocus={event => event.currentTarget.select()}
                onMouseDown={event => {
                  const field = event.currentTarget;
                  if (event.button === 0 && field.ownerDocument.activeElement !== field) {
                    event.preventDefault();
                    field.focus({ preventScroll: true });
                  }
                }}
                onCompositionStart={() => { composing.current = previews; }}
                onCompositionEnd={event => {
                  const owner = composing.current;
                  composing.current = null;
                  if (owner === previews) editNumber(event.currentTarget.value);
                }}
                onChange={event => editNumber(event.currentTarget.value)}
              />
              <input type="range" ref={rail} className="find-preview-range" aria-label="Browse match previews"
                aria-controls={listId} min={1} max={total} step={1} value={selected.index + 1}
                aria-disabled={changed}
                aria-valuetext={changed ? changedHint : 'Match ' + (selected.index + 1) + ' of ' + total}
                title={changed ? changedHint : 'Preview match ' + (selected.index + 1) + ' of ' + total + ' · Enter to jump'}
                onPointerDown={event => {
                  if (event.button === 0 && event.isPrimary) event.currentTarget.focus({ preventScroll: true });
                }}
                onChange={event => browse(event.currentTarget.valueAsNumber - 1, 'control')}
              />
              <span>{first + 1}–{last + 1}</span>
            </div>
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
            onMouseDown={event => {
              event.preventDefault();
              if (event.button === 0) pressed.current = row;
            }}
            onClick={event => {
              // A streamed change can reuse a hovered option's ordinal while
              // the mouse is down. Keyboard activation has no pointer press.
              const held = pressed.current;
              pressed.current = null;
              if (!event.detail || !held || held === row) select(row);
            }}>
            <span className="muted">{row.source} · {row.index + 1}</span>
            {row.prompt && <span className="muted find-preview-prompt">Prompt · <bdi>{row.prompt}</bdi></span>}
            <span dir="auto">{row.before}<mark>{row.match}</mark>{row.after}</span>
          </button>)}
        </div>
      </div>}
      <span className="find-actions">
        <button
          type="button"
          className="find-button"
          aria-label="Previous match"
          aria-keyshortcuts={ariaKeyshortcuts(bindings.findPrevious, isMac)}
          title={`Previous match (${previousLabel})`}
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
          aria-keyshortcuts={ariaKeyshortcuts(bindings.findNext, isMac)}
          title={`Next match (${nextLabel})`}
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
