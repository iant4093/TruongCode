import { memo, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Search, X } from 'lucide-react';
import { focusFilterField } from '../lib/filterField';
import type { EffectiveKeymap } from '../lib/keymap';
import { pickerAliases, pickerStep } from '../lib/pickerNavigation';
import { formatRelativeTime } from '../lib/format';
import { preparePromptSearch, type PromptRow } from '../lib/messageNav';
import { loadedLabel } from '../lib/transcript';

interface Props {
  pickerKeymap?: EffectiveKeymap;
  rows: readonly PromptRow[];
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

export function MessageNav({ pickerKeymap, rows, onPick, onDismiss }: Props) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  const close = useRef<HTMLButtonElement>(null);
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<string | null>(null);
  const search = useMemo(() => preparePromptSearch(rows), [rows]);
  const matches = useMemo(() => search(query), [search, query]);
  const index = Math.max(0, matches.findIndex(({ row }) => row.turnId === selected));
  const current = matches[index]?.row;
  // Anchor even the default selection. A freshly delivered steer can
  // prepend a row between typing a search and pressing Enter.
  useLayoutEffect(() => {
    const id = current?.turnId ?? null;
    if (id !== selected) setSelected(id);
  }, [current?.turnId, selected]);
  useEffect(() => { input.current?.focus(); }, []);
  useEffect(() => {
    document.getElementById(`${id}-${index}`)?.scrollIntoView?.({ block: 'nearest' });
  }, [id, index, query, current?.turnId]);

  return (
    <div className="palette-backdrop" onMouseDown={(e) => {
      if (e.target === e.currentTarget) onDismiss();
    }}>
      <div className="palette-panel message-nav" role="dialog" aria-modal="true" aria-label="Jump to message"
        onKeyDown={(e) => {
          if (composing.current) {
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
          } else if (e.target === input.current && current) {
            const alias = pickerStep(e.nativeEvent, { keymap: pickerKeymap, anchor: input.current });
            const plain = !e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey;
            if (e.key === 'Enter') {
              e.preventDefault();
              onPick(current.turnId);
            } else if (alias || (plain && (e.key === 'ArrowUp' || e.key === 'ArrowDown'))) {
              e.preventDefault();
              if (alias) e.stopPropagation();
              const step = alias === 'next' || e.key === 'ArrowDown' ? 1 : -1;
              setSelected(matches[(index + step + matches.length) % matches.length].row.turnId);
            }
          }
        }}>
        <div className="palette-search" onMouseDown={focusFilterField}>
          <Search className="palette-search-icon" size={16} aria-hidden="true" />
          <input type="text" role="combobox" aria-label="Search user messages" aria-expanded="true"
            aria-autocomplete="list" aria-controls={id} spellCheck={false} autoComplete="off"
            aria-keyshortcuts={current ? pickerAliases(pickerKeymap) : undefined}
            onCompositionStart={() => { composing.current = true; }}
            onCompositionEnd={() => { composing.current = false; }}
            onBlur={() => { composing.current = false; }}
            aria-activedescendant={current ? `${id}-${index}` : undefined}
            ref={input} className="palette-search-input" placeholder="Jump to message…"
            value={query} onChange={(e) => { setQuery(e.target.value); setSelected(null); }} />
          <button type="button" className="palette-clear" aria-label="Close message picker" ref={close} onClick={onDismiss}>
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <div className="palette-list" id={id} role="listbox" aria-label="User messages">
          {matches.map(({ row, numbered, snippet }, i) => (
            <div key={row.turnId} role="option" aria-selected={i === index} id={`${id}-${i}`}
              className={`palette-row${i === index ? ' is-active' : ''}`}
              onMouseDown={(e) => e.preventDefault()} onClick={() => onPick(row.turnId)}>
              <span aria-hidden="true" className="message-number">
                {numbered ? <mark>#{row.number}</mark> : `#${row.number}`}
              </span>
              <span className="sr-only">{loadedLabel('Prompt', row.number, rows.length)}</span>
              <span className="palette-row-label message-excerpt" dir="auto">
                {snippet.before && (
                  <span className={`message-before${snippet.before.startsWith('…') ? ' is-clipped' : ''}`}>
                    <bdi>{snippet.before}</bdi>
                  </span>
                )}
                {snippet.match && <mark>{snippet.match}</mark>}
                {snippet.after && <span className="message-after">{snippet.after}</span>}
              </span>
              <SentTime timestamp={row.createdAt} />
            </div>
          ))}
        </div>
        {!current && <div className="palette-empty" role="status">No matching messages.</div>}
      </div>
    </div>
  );
}
