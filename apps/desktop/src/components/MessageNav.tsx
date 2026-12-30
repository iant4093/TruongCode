import { memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type PointerEvent } from 'react';
import { CircleX, GitFork, Paperclip, Search, X } from 'lucide-react';
import { mousePosition } from '../lib/mousePosition';
import { focusFilterField } from '../lib/filterField';
import type { EffectiveKeymap } from '../lib/keymap';
import { pickerAliases, pickerStep } from '../lib/pickerNavigation';
import { optionInView, SCROLLED_AWAY, visibleOptionAtEdge } from '../lib/optionVisibility';
import { formatRelativeTime } from '../lib/format';
import { preparePromptSearch, type PromptRow, type PromptMatch } from '../lib/messageNav';
import type { AttachmentPrompt } from '../lib/messageNavMedia';
import {
  PROMPT_HEIGHT, PROMPT_WINDOW_THRESHOLD, promptIndices, promptPage, promptTop, promptViewport,
} from '../lib/messageNavWindow';
import { loadedLabel } from '../lib/transcript';

interface Props {
  pickerKeymap?: EffectiveKeymap;
  readingKeys?: boolean;
  rows: readonly PromptRow[];
  media?: readonly AttachmentPrompt[];
  loaded?: { partial: boolean };
  fork?: { total: number; reviewing: boolean; onFull: () => void };
  onPick: (turnId: string, media?: AttachmentPrompt) => void;
  onDismiss: () => void;
}

type Choice = string | PromptRow | null | typeof SCROLLED_AWAY;
interface SavedView {
  query: string;
  selected: Choice;
  top: number;
  start: number;
  end: number;
  direction: HTMLInputElement['selectionDirection'];
}

const EMPTY_VIEW: SavedView = { query: '', selected: null, top: 0, start: 0, end: 0, direction: null };

function attachmentRow(row: PromptRow): row is AttachmentPrompt {
  return 'count' in row && typeof row.count === 'number';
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

export function MessageNav({ pickerKeymap, readingKeys, rows, media, onPick, onDismiss, fork, loaded }: Props) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  const searchAction = useRef<HTMLButtonElement>(null);
  const actionPressed = useRef(false);
  const modes = useRef<HTMLDivElement>(null);
  const [attachments, setAttachments] = useState(false);
  const showModes = !fork && !loaded && (!!media?.length || attachments);
  const inactive = useRef<SavedView | null>(null);
  const restore = useRef<SavedView | null>(null);
  const pressed = useRef<PromptRow | null>(null);
  const [query, setQuery] = useState('');
  // Null chooses the initial result (Full session when forking). Losing the
  // selection while browsing must never bring that default action back.
  const [selected, setSelected] = useState<Choice>(null);
  const source = attachments ? media ?? [] : rows;
  const search = useMemo(() => preparePromptSearch(source), [source]);
  const matches = useMemo(() => search(query), [search, query]);
  const full = !!fork && !query.trim();
  const offset = full ? 1 : 0;
  const count = matches.length + offset;
  // A refreshed attachment list can reuse a turn ID with different files.
  // Require the precise row the user selected, including across view switches.
  const position = selected === null || selected === SCROLLED_AWAY ? -1
    : matches.findIndex(({ row }) => attachments ? row === selected : row.turnId === selected);
  const index = selected === null ? 0 : position < 0 ? -1 : position + offset;
  const current = matches[index - offset]?.row;
  const reviewing = fork?.reviewing === true;
  const actionLabel = !query ? 'Close message picker'
    : attachments ? 'Clear attachment search' : fork ? 'Clear prompt search' : 'Clear message search';
  // A press on Clear must never close the picker or erase a replacement filter.
  useLayoutEffect(() => { actionPressed.current = false; }, [query, attachments, rows, media, reviewing]);
  // Anchor even the default selection. A freshly delivered steer can
  // prepend a row between typing a search and pressing Enter.
  useLayoutEffect(() => {
    const choice = index < 0 ? SCROLLED_AWAY : (attachments ? current : current?.turnId) ?? null;
    if (choice !== selected) setSelected(choice);
  }, [current, attachments, selected, index]);
  useEffect(() => { if (!reviewing) input.current?.focus(); }, [reviewing]);

  const list = useRef<HTMLDivElement>(null);
  const pointer = useRef<{ x: number; y: number; overOnly?: boolean } | null>(mousePosition());
  const pointed = useRef<HTMLElement | null>(null);

  function restoreView(saved: SavedView) {
    restore.current = saved;
    pressed.current = null;
    setQuery(saved.query);
    setSelected(saved.selected);
  }

  function switchView(next: boolean) {
    const field = input.current;
    if (!field || !showModes || composing.current) return;
    if (next === attachments) {
      field.focus({ preventScroll: true });
      return;
    }
    const saved = inactive.current ?? EMPTY_VIEW;
    inactive.current = {
      query, selected, top: list.current?.scrollTop ?? 0,
      start: field.selectionStart ?? 0, end: field.selectionEnd ?? 0, direction: field.selectionDirection,
    };
    setAttachments(next);
    restoreView(saved);
  }

  function choose(row: PromptRow) {
    if (attachments) {
      if (attachmentRow(row)) onPick(row.turnId, row);
    } else {
      if (fork) setSelected(row.turnId);
      onPick(row.turnId);
    }
  }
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
    const hovered = pointed.current;
    pointed.current = null;
    const active = current?.turnId;
    previous.current = windowed && !reviewing ? { matches, query, active } : null;
    if (reviewing || !el) return;
    const saved = restore.current;
    if (saved) {
      restore.current = null;
      el.scrollTop = saved.top;
      input.current?.focus({ preventScroll: true });
      input.current?.setSelectionRange(saved.start, saved.end, saved.direction ?? undefined);
    } else if (windowed && prior && (prior.active === active || index < 0) && prior.query === query) {
      // A live prompt can arrive while browsing away from the active
      // option. Keep the same row at the top of the viewport.
      const top = promptTop(el.scrollTop);
      const anchor = prior.matches[top - offset]?.row.turnId;
      if (top && anchor && prior.matches !== matches) {
        const next = matches.findIndex(item => item.row.turnId === anchor);
        if (next !== -1) el.scrollTop += (next + offset - top) * PROMPT_HEIGHT;
      }
    } else if (index >= 0) {
      // Even a fully visible row can scroll the list by its scroll margin.
      const row = document.getElementById(`${id}-${index}`);
      if (row !== hovered) row?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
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

  // Scrolling or filtering can move rows under a stationary mouse. Wheel
  // coordinates are integer pixels even when pointer coordinates are not.
  function trackPointer({ clientX, clientY }: { clientX: number; clientY: number }, overOnly = false) {
    const x = Math.floor(clientX), y = Math.floor(clientY);
    const last = pointer.current;
    if (last && !last.overOnly && last.x === x && last.y === y) return false;
    pointer.current = { x, y, overOnly };
    return true;
  }

  // Opening under the mouse produces pointerover alone. Once a key or
  // scroll intervenes, WebKit may send pointermove at that parked position.
  function settlePointer() {
    if (pointer.current) pointer.current.overOnly = false;
  }

  function trackPress(event: PointerEvent) {
    if (event.isPrimary && event.pointerType === 'mouse') trackPointer(event);
  }

  function hover(event: PointerEvent<HTMLDivElement>) {
    if (event.pointerType !== 'mouse' || !event.isPrimary ||
        event.defaultPrevented || event.buttons || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey ||
        !trackPointer(event) || reviewing || composing.current || !document.hasFocus() ||
        document.activeElement !== input.current) return;
    const option = event.target instanceof Element ? event.target.closest<HTMLElement>('[role="option"]') : null;
    const next = Number(option?.dataset.choiceIndex);
    if (!option || next === index || option.closest('[role="listbox"]') !== list.current ||
        option.id !== `${id}-${next}` || !optionInView(option)) return;
    if (document.elementFromPoint && !option.contains(document.elementFromPoint(event.clientX, event.clientY))) return;
    const selection = window.getSelection();
    if (selection && !selection.isCollapsed &&
        (list.current?.contains(selection.anchorNode) || list.current?.contains(selection.focusNode))) return;
    const row = matches[next - offset]?.row;
    if (!row && !(full && next === 0)) return;
    if (row && matches.some((match, i) => i !== next - offset && match.row.turnId === row.turnId)) return;
    pointed.current = option;
    setSelected((attachments ? row : row?.turnId) ?? null);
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
      const row = matches[next - offset]?.row;
      setSelected((attachments ? row : row?.turnId) ?? null);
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
      <div key={(attachments ? 'files-' : 'prompt-') + row.turnId} {...props}
        title={attachments ? row.label : undefined}
        aria-label={attachments ? 'Prompt ' + row.number + ', ' + row.label : undefined}
        onMouseDown={e => {
          e.preventDefault();
          if (attachments) pressed.current = e.button === 0 ? row : null;
        }} onClick={e => {
          if (attachments && ((e.detail > 0 && pressed.current !== row) || !optionInView(e.currentTarget))) return;
          choose(row);
        }}>
        <span aria-hidden="true" className="message-number">
          {numbered ? <mark>#{row.number}</mark> : `#${row.number}`}
        </span>
        <span className="sr-only">{loadedLabel('Prompt', row.number, fork?.total ?? rows.length)}</span>
        {attachments && attachmentRow(row) && <span className="message-file-count" aria-hidden="true">
          <Paperclip size={13} />{row.count}
        </span>}
        <Excerpt match={match} />
        <SentTime timestamp={row.createdAt} />
      </div>
    );
  });

  return (
    <div className="palette-backdrop" onPointerMove={hover} onWheelCapture={trackPointer}
      onPointerOver={event => {
        if (!pointer.current && event.isPrimary && event.pointerType === 'mouse') trackPointer(event, true);
      }}
      onPointerDownCapture={trackPress} onPointerUpCapture={trackPress}
      onMouseDown={e => {
        if (e.target !== e.currentTarget || e.button !== 0 || e.defaultPrevented || reviewing ||
            document.hidden || e.currentTarget.closest('[hidden],[inert],[aria-hidden="true"]')) return;
        // The owner restores focus on dismissal. A later native blur would undo it.
        e.preventDefault();
        onDismiss();
      }}>
      <div className="palette-panel message-nav" role="dialog" aria-modal="true"
        aria-label={fork ? 'Fork before prompt' : 'Jump to message'}
        aria-describedby={fork || loaded ? id + '-guide' : undefined}
        onKeyDown={(e) => {
          settlePointer();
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
            const controls = [input.current, searchAction.current, ...Array.from(modes.current?.querySelectorAll('button') ?? [])];
            const at = controls.findIndex(el => el === e.target);
            controls[(at + (e.shiftKey ? -1 : 1) + controls.length) % controls.length]?.focus();
          } else if (e.target === searchAction.current || modes.current?.contains(e.target as Node)) {
            if (e.repeat && (e.key === 'Enter' || e.key === ' ')) e.preventDefault();
          } else if (e.target === input.current && count) {
            const alias = pickerStep(e.nativeEvent, { keymap: pickerKeymap, anchor: input.current });
            const plain = !e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey;
            if (e.key === 'Enter') {
              e.preventDefault();
              if (e.repeat || ((fork || loaded || attachments) && !plain)) return;
              // Recheck geometry in case the scroll event has not arrived.
              if (!visibleChoice()) setSelected(SCROLLED_AWAY);
              else if (current) choose(current);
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
          <input type="text" role="combobox" aria-label={attachments ? 'Search attachment names' : 'Search user messages'} aria-expanded="true"
            aria-autocomplete="list" aria-controls={id} spellCheck={false} autoComplete="off"
            aria-keyshortcuts={count ? pickerAliases(pickerKeymap) : undefined}
            onCompositionStart={() => { composing.current = true; actionPressed.current = false; }}
            onCompositionEnd={() => { composing.current = false; }}
            onBlur={() => { composing.current = false; }}
            aria-activedescendant={count && index >= 0 ? `${id}-${index}` : undefined}
            ref={input} className="palette-search-input" maxLength={attachments ? 240 : undefined}
            placeholder={fork ? 'Search prompts…' : attachments ? 'Search attachment names…' : 'Jump to message…'}
            value={query} onChange={(e) => { setQuery(e.target.value); setSelected(null); }} />
          <button key={actionLabel} type="button" className="palette-clear" ref={searchAction}
            aria-label={actionLabel} title={actionLabel} disabled={reviewing}
            onPointerDown={e => { actionPressed.current = e.button === 0 && !composing.current && !reviewing; }}
            onPointerCancel={() => { actionPressed.current = false; }}
            onMouseDown={e => e.preventDefault()}
            onClick={e => {
              const valid = e.detail === 0 || actionPressed.current;
              actionPressed.current = false;
              if (!valid || reviewing || composing.current) return;
              if (query) restoreView(EMPTY_VIEW);
              else onDismiss();
            }}>
            {query ? <CircleX size={15} aria-hidden="true" /> : <X size={15} aria-hidden="true" />}
          </button>
        </div>
        {showModes && <div className="message-nav-modes">
          <div ref={modes} className="segmented-control" role="group" aria-label="Jump to message filter">
            <button type="button" className="button" aria-pressed={!attachments} onClick={() => switchView(false)}>Prompts</button>
            <button type="button" className="button" aria-pressed={attachments} onClick={() => switchView(true)}>Attachments</button>
          </div>
        </div>}
        <div className="palette-list" id={id} role="listbox" aria-label={fork ? 'Fork options' : attachments ? 'Prompts with attachments' : 'User messages'}
          ref={list} onScroll={() => {
            settlePointer();
            if (!reviewing && count && index >= 0 && !visibleChoice()) setSelected(SCROLLED_AWAY);
            measure();
          }}>
          {windowed ? (
            <div className="message-window" role="presentation" style={{ height: count * PROMPT_HEIGHT }}>
              {options}
            </div>
          ) : options}
        </div>
        {!count && <div className="palette-empty" role="status">
          {attachments ? 'No matching attachments.' : 'No matching messages.'}
        </div>}
        {fork && rows.length > 0 && fork.total > rows.length && (
          <p className="fork-picker-guide">Only prompts that can be safely restored are shown.</p>
        )}
      </div>
    </div>
  );
}
