import { useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Search, X } from 'lucide-react';
import { focusFilterField } from '../lib/filterField';
import type { EffectiveKeymap } from '../lib/keymap';
import { optionInView, visibleOptionAtEdge } from '../lib/optionVisibility';
import { pickerAliases, pickerFieldStep } from '../lib/pickerNavigation';
import { promptHits } from '../lib/promptHistory';
import { queueChoices, type QueueSource, type SelectQueued } from '../lib/queueSearch';

export function QueuePicker({ source, keymap, onPick, onDismiss }: {
  source: QueueSource;
  keymap: EffectiveKeymap;
  onPick: SelectQueued;
  onDismiss: () => void;
}) {
  const id = useId();
  const field = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const composing = useRef(false);
  const [query, setQuery] = useState('');
  const [index, select] = useState(0);
  const choices = useMemo(() => queueChoices(source), [source]);
  const entries = useMemo(() => choices.map(row => row.text), [choices]);
  const hits = useMemo(() => promptHits(entries, query), [entries, query]);
  const pressed = useRef<(typeof hits)[number] | null>(null);
  const active = hits[index] && choices[hits[index].index];
  const excluded = source.items.length - choices.length;
  const visible = () => optionInView(list.current?.children[index], true);

  useLayoutEffect(() => { field.current?.focus(); }, []);
  useLayoutEffect(() => {
    const hide = () => { if (document.hidden) onDismiss(); };
    document.addEventListener('visibilitychange', hide);
    return () => document.removeEventListener('visibilitychange', hide);
  }, [onDismiss]);
  useLayoutEffect(() => {
    const node = list.current;
    const check = () => {
      pressed.current = null;
      if (active && !visible()) select(-1);
    };
    node?.children[index]?.scrollIntoView?.({ block: 'nearest' });
    window.addEventListener('resize', check);
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(check) : null;
    if (node) observer?.observe(node);
    return () => {
      observer?.disconnect();
      window.removeEventListener('resize', check);
    };
  }, [index, hits]);

  function pick(at: number, edit = false) {
    const row = hits[at] && choices[hits[at].index];
    if (!row || composing.current || field.current?.value !== query || !document.hasFocus() ||
        !optionInView(list.current?.children[at], at === index)) return;
    onPick(row, row.review && !edit ? 'review' : 'edit');
  }

  return (
    <div className="palette-backdrop" onMouseDown={event => {
      if (event.target === event.currentTarget) onDismiss();
    }}>
      <div className="palette-panel message-nav queue-picker" role="dialog" aria-modal="true"
        aria-label="Search queued prompts" onKeyDown={event => {
          event.stopPropagation();
          if (event.defaultPrevented || composing.current || event.nativeEvent.isComposing ||
              event.keyCode === 229 || event.getModifierState('AltGraph')) return;
          if (event.key === 'Escape') {
            event.preventDefault();
            if (!event.repeat) onDismiss();
            return;
          }
          if (event.key === 'Tab') {
            event.preventDefault();
            const controls = [...event.currentTarget.querySelectorAll<HTMLElement>('input,button:enabled')];
            const at = controls.indexOf(document.activeElement as HTMLElement);
            controls[(at + (event.shiftKey ? -1 : 1) + controls.length) % controls.length]?.focus();
            return;
          }
          if (event.target !== field.current) {
            if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
            return;
          }
          if (document.activeElement !== field.current) return;
          if (event.key === 'Enter') {
            event.preventDefault();
            if (!event.ctrlKey && !event.metaKey && !event.altKey && !event.repeat) pick(index, event.shiftKey);
          } else if (hits.length) {
            const direction = pickerFieldStep(event.nativeEvent, keymap, field.current);
            if (!direction) return;
            event.preventDefault();
            const step = direction === 'next' ? 1 : -1;
            select(active && visible() ? Math.max(0, Math.min(hits.length - 1, index + step))
              : visibleOptionAtEdge(list.current, step));
          }
        }}>
        <div className="palette-search" onMouseDown={focusFilterField}>
          <Search className="palette-search-icon" size={16} aria-hidden="true" />
          <input ref={field} className="palette-search-input" role="combobox" aria-label="Search queued prompts"
            aria-expanded="true" aria-autocomplete="list" aria-controls={id} aria-describedby={id + '-info'}
            aria-activedescendant={active ? id + '-' + index : undefined}
            aria-keyshortcuts={hits.length ? pickerAliases(keymap) : undefined}
            autoComplete="off" spellCheck={false} maxLength={256} placeholder="Search queued prompts…"
            onCompositionStart={() => { composing.current = true; }}
            onCompositionEnd={() => { composing.current = false; }}
            onBlur={() => { composing.current = false; }}
            value={query} onChange={event => {
              pressed.current = null;
              setQuery(event.currentTarget.value);
              select(0);
            }} />
          <button type="button" className="palette-clear" aria-label="Close queue search" onClick={onDismiss}>
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <div role="listbox" aria-label="Queued prompts" ref={list} className="palette-list" id={id} onScroll={() => {
          pressed.current = null;
          if (active && !visible()) select(-1);
        }}>
          {hits.map((hit, at) => {
            const row = choices[hit.index];
            return <div key={row.position} role="option" id={id + '-' + at} aria-selected={index === at}
              data-choice-index={at} className={'palette-row' + (index === at ? ' is-active' : '')}
              onPointerDown={e => { pressed.current = e.button === 0 && e.isPrimary ? hit : null; }}
              onPointerCancel={() => { pressed.current = null; }}
              onMouseDown={e => e.preventDefault()}
              onClick={event => {
                const down = pressed.current;
                pressed.current = null;
                if (event.button || event.detail > 1 || (event.detail && down !== hit)) return;
                pick(at);
              }}>
              <span className="message-number">#{row.position}</span>
              <span className="palette-row-label message-excerpt" dir="auto">
                {hit.before && <span className="message-before"><bdi>{hit.before}</bdi></span>}
                {hit.match && <mark>{hit.match}</mark>}
                {hit.after && <span>{hit.after}</span>}
              </span>
              <span className="palette-row-meta">{row.review ? 'Review steer' : 'Edit'}</span>
            </div>;
          })}
        </div>
        {!hits.length && <div className="palette-empty" role="status">
          {entries.length ? 'No matching queued prompts.' : 'No searchable prompts in this queue.'}
        </div>}
        <div className="palette-footer palette-steps">
          <span role="status" id={id + '-info'}>{hits.length} of {source.items.length} queued
            {excluded > 0 && ' · ' + excluded + ' excluded from search'}</span>
          {active?.review && <button key={active.position} className="button button-quiet" type="button"
            aria-keyshortcuts="Shift+Enter" onClick={() => pick(index, true)}>
            Edit #{active.position} <kbd>Shift+Enter</kbd>
          </button>}
        </div>
      </div>
    </div>
  );
}
