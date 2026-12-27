import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { GitFork, Search, X } from 'lucide-react';
import { focusFilterField } from '../lib/filterField';
import type { EffectiveKeymap } from '../lib/keymap';
import { pickerAliases, pickerStep } from '../lib/pickerNavigation';
import { optionInView, SCROLLED_AWAY, visibleOptionAtEdge } from '../lib/optionVisibility';
import { formatRelativeTime } from '../lib/format';
import { preparePromptSearch, type PromptRow, type PromptMatch } from '../lib/messageNav';
import {
  PROMPT_HEIGHT, PROMPT_WINDOW_THRESHOLD, promptIndices, promptPage, promptTop, promptViewport,
} from '../lib/messageNavWindow';
import { loadedLabel } from '../lib/transcript';

interface Props {
  pickerKeymap?: EffectiveKeymap;
  readingKeys?: boolean;
  rows: readonly PromptRow[];
  loaded?: { partial: boolean };
  fork?: { total: number; reviewing: boolean; onFull: () => void };
  onPick: (turnId: string) => void;
  onDismiss: () => void;
}

const SentTime = memo(function SentTime({ timestamp }: { timestamp: number | null }) {
  if (!timestamp || !Number.isSafeInteger(timestamp) || timestamp <= 0) return null;
  const date = new Date(timestamp);
  if (!Number.isFinite(date.getTime())) return null;
  const full = date.toLocaleString();
  return (
    <time className="palette-row-meta" dateTime={date.toISOString()} title={full} aria-label={`Sent ${full}`}>
      {timestamp > Date.now() + 60_000 ? date.toLocaleDateString() : formatRelativeTime(timestamp)}
    </time>
  );
});

const Excerpt = memo(function Excerpt({ match }: { match: PromptMatch }) {
  const { snippet } = match;
  return (
    <span className="palette-row-label message-excerpt" dir="auto">
      {snippet.before && (
        <span className={`message-before${snippet.before.startsWith('…') ? ' is-clipped' : ''}`}>
          <bdi>{snippet.before}</bdi>
        </span>
      )}
      {snippet.match && <mark>{snippet.match}</mark>}
      {snippet.after && <span className="message-after">{snippet.after}</span>}
    </span>
  );
});

export function MessageNav({ pickerKeymap, readingKeys, rows, onPick, onDismiss, fork, loaded }: Props) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  const close = useRef<HTMLButtonElement>(null);
  const [query, setQuery] = useState('');
  // Null chooses the initial result (Full session when forking). Losing the
  // selection while browsing must never bring that default action back.
  const [selected, setSelected] = useState<string | null | typeof SCROLLED_AWAY>(null);
  const search = useMemo(() => preparePromptSearch(rows), [rows]);
  const matches = useMemo(() => search(query), [search, query]);
  const full = !!fork && !query.trim();
  const offset = full ? 1 : 0;
  const count = matches.length + offset;
  const position = typeof selected === 'string' ? matches.findIndex(({ row }) => row.turnId === selected) : -1;
  const index = selected === null ? 0 : position < 0 ? -1 : position + offset;
  const current = matches[index - offset]?.row;
  const reviewing = fork?.reviewing === true;
  // Anchor even the default selection. A freshly delivered steer can
  // prepend a row between typing a search and pressing Enter.
  useLayoutEffect(() => {
    const id = index < 0 ? SCROLLED_AWAY : current?.turnId ?? null;
    if (id !== selected) setSelected(id);
  }, [current?.turnId, selected, index]);
  useEffect(() => { if (!reviewing) input.current?.focus(); }, [reviewing]);

  const list = useRef<HTMLDivElement>(null);
  const windowed = !readingKeys && count > PROMPT_WINDOW_THRESHOLD;
  const [viewport, setViewport] = useState(() => promptViewport(0, 400));
  const measure = useCallback(() => {
    const el = list.current;
    if (!windowed || reviewing || !el) return;
    const next = promptViewport(el.scrollTop, el.clientHeight);
    setViewport(prior => prior.first === next.first && prior.end === next.end ? prior : next);
  }, [windowed, reviewing]);

  const previous = useRef<{
    matches: PromptMatch[]; query: string; active?: string;
  } | null>(null);
  useLayoutEffect(() => {
    const el = list.current;
    const prior = previous.current;
    const active = current?.turnId;
    previous.current = windowed && !reviewing ? { matches, query, active } : null;
    if (reviewing || !el) return;
    if (windowed && prior && (prior.active === active || index < 0) && prior.query === query) {
      // A live prompt can arrive while browsing away from the active
      // option. Keep the same row at the top of the viewport.
      const top = promptTop(el.scrollTop);
      const anchor = prior.matches[top - offset]?.row.turnId;
      if (top && anchor && prior.matches !== matches) {
        const next = matches.findIndex(item => item.row.turnId === anchor);
        if (next !== -1) el.scrollTop += (next + offset - top) * PROMPT_HEIGHT;
      }
    } else if (index >= 0) {
      document.getElementById(`${id}-${index}`)?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    }
    measure();
  }, [windowed, reviewing, matches, query, offset, current?.turnId, id, index, measure]);
  useLayoutEffect(() => {
    const el = list.current;
    if (!windowed || reviewing || !el || typeof ResizeObserver === 'undefined') return;
    let mounted = true;
    const observer = new ResizeObserver(() => { if (mounted) measure(); });
    observer.observe(el);
    return () => { mounted = false; observer.disconnect(); };
  }, [windowed, reviewing, measure]);

  function visibleChoice() {
    const row = list.current?.querySelector('[aria-selected="true"]');
    return index >= 0 && row?.id === `${id}-${index}` && optionInView(row, true);
  }

  function navigate(direction: 1 | -1, page = false) {
    const edge = page ? direction === 1 ? -1 : 1 : direction;
    const next = !visibleChoice() ? visibleOptionAtEdge(list.current, edge)
      : page ? promptPage(index, count, list.current?.clientHeight ?? 0, direction)
        : (index + direction + count) % count;
    if (next < 0 || next >= count) setSelected(SCROLLED_AWAY);
    else if (next === index) {
      document.getElementById(`${id}-${index}`)?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    } else {
      setSelected(matches[next - offset]?.row.turnId ?? null);
    }
  }

  const options = promptIndices(count, index, windowed ? viewport : null).map(i => {
    const props = {
      id: `${id}-${i}`,
      role: 'option',
      'data-choice-index': i,
      'aria-selected': i === index,
      'aria-posinset': windowed ? i + 1 : undefined,
      'aria-setsize': windowed ? count : undefined,
      className: `palette-row${i === index ? ' is-active' : ''}`,
      style: windowed ? { top: i * PROMPT_HEIGHT, height: PROMPT_HEIGHT } : undefined,
    };
    if (full && i === 0) return (
      <div key="full" {...props} onMouseDown={e => e.preventDefault()} onClick={() => {
        setSelected(null);
        fork.onFull();
      }}>
        <GitFork size={14} aria-hidden="true" />
        <span className="palette-row-label">Full session</span>
      </div>
    );
    const match = matches[i - offset];
    const { row, numbered } = match;
    return (
      <div key={'prompt-' + row.turnId} {...props} onMouseDown={e => e.preventDefault()} onClick={() => {
        if (fork) setSelected(row.turnId);
        onPick(row.turnId);
      }}>
        <span aria-hidden="true" className="message-number">
          {numbered ? <mark>#{row.number}</mark> : `#${row.number}`}
        </span>
        <span className="sr-only">{loadedLabel('Prompt', row.number, fork?.total ?? rows.length)}</span>
        <Excerpt match={match} />
        <SentTime timestamp={row.createdAt} />
      </div>
    );
  });

  return (
    <div className="palette-backdrop" onMouseDown={(e) => {
      if (e.target === e.currentTarget) onDismiss();
    }}>
      <div className="palette-panel message-nav" role="dialog" aria-modal="true"
        aria-label={fork ? 'Fork before prompt' : 'Jump to message'}
        aria-describedby={fork || loaded ? id + '-guide' : undefined}
        onKeyDown={(e) => {
          if (reviewing || composing.current) {
            e.stopPropagation();
            return;
          }
          if (e.defaultPrevented || e.nativeEvent.isComposing || e.keyCode === 229 || e.getModifierState('AltGraph')) return;
          if (e.key === 'Escape') {
            e.preventDefault();
            onDismiss();
          } else if (e.key === 'Tab') {
            e.preventDefault();
            (e.target === input.current ? close : input).current?.focus();
          } else if (e.target === input.current && count) {
            const alias = pickerStep(e.nativeEvent, { keymap: pickerKeymap, anchor: input.current });
            const plain = !e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey;
            if (e.key === 'Enter') {
              e.preventDefault();
              if (e.repeat || ((fork || loaded) && !plain)) return;
              // Recheck geometry in case the scroll event has not arrived.
              if (!visibleChoice()) setSelected(SCROLLED_AWAY);
              else if (current) onPick(current.turnId);
              else if (full) fork.onFull();
            } else if (plain && (e.key === 'PageDown' || e.key === 'PageUp')) {
              e.preventDefault();
              navigate(e.key === 'PageDown' ? 1 : -1, true);
            } else if (alias || (plain && (e.key === 'ArrowUp' || e.key === 'ArrowDown'))) {
              e.preventDefault();
              if (alias) e.stopPropagation();
              navigate(alias === 'next' || e.key === 'ArrowDown' ? 1 : -1);
            }
          }
        }}>
        {fork && <p className="fork-picker-guide" id={id + '-guide'}>
          {rows.length ? 'Choose a prompt to edit in a new chat. Only earlier messages will be copied.'
            : 'This chat has no reusable prompts. You can still copy the full session.'}
        </p>}
        {loaded && <p className="fork-picker-guide" id={id + '-guide'}>
          {rows.length === 1 ? '1 loaded prompt.' : rows.length + ' loaded prompts.'}
          {loaded.partial ? ' Some messages or text are omitted.' : ' Numbered oldest first.'}
        </p>}
        <div className="palette-search" onMouseDown={focusFilterField}>
          <Search className="palette-search-icon" size={16} aria-hidden="true" />
          <input type="text" role="combobox" aria-label="Search user messages" aria-expanded="true"
            aria-autocomplete="list" aria-controls={id} spellCheck={false} autoComplete="off"
            aria-keyshortcuts={count ? pickerAliases(pickerKeymap) : undefined}
            onCompositionStart={() => { composing.current = true; }}
            onCompositionEnd={() => { composing.current = false; }}
            onBlur={() => { composing.current = false; }}
            aria-activedescendant={count && index >= 0 ? `${id}-${index}` : undefined}
            ref={input} className="palette-search-input" placeholder={fork ? 'Search prompts…' : 'Jump to message…'}
            value={query} onChange={(e) => { setQuery(e.target.value); setSelected(null); }} />
          <button type="button" className="palette-clear" aria-label="Close message picker" ref={close} onClick={onDismiss}>
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <div className="palette-list" id={id} role="listbox" aria-label={fork ? 'Fork options' : 'User messages'}
          ref={list} onScroll={() => {
            if (!reviewing && count && index >= 0 && !visibleChoice()) setSelected(SCROLLED_AWAY);
            measure();
          }}>
          {windowed ? (
            <div className="message-window" role="presentation" style={{ height: count * PROMPT_HEIGHT }}>
              {options}
            </div>
          ) : options}
        </div>
        {!count && <div className="palette-empty" role="status">No matching messages.</div>}
        {fork && rows.length > 0 && fork.total > rows.length && (
          <p className="fork-picker-guide">Only prompts that can be safely restored are shown.</p>
        )}
      </div>
    </div>
  );
}
