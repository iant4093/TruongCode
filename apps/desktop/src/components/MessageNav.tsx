import { useEffect, useId, useRef, useState } from 'react';
import { Search, X } from 'lucide-react';
import { focusFilterField } from '../lib/filterField';
import { filterPrompts, type PromptRow } from '../lib/messageNav';
import { loadedLabel } from '../lib/transcript';

interface Props {
  rows: readonly PromptRow[];
  onPick: (turnId: string) => void;
  onDismiss: () => void;
}

export function MessageNav({ rows, onPick, onDismiss }: Props) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<string | null>(null);
  const matches = filterPrompts(rows, query);
  const index = Math.max(0, matches.findIndex((row) => row.turnId === selected));
  const current = matches[index];
  useEffect(() => { input.current?.focus(); }, []);
  useEffect(() => {
    document.getElementById(`${id}-${index}`)?.scrollIntoView?.({ block: 'nearest' });
  }, [id, index, query]);

  return (
    <div className="palette-backdrop" onMouseDown={(e) => {
      if (e.target === e.currentTarget) onDismiss();
    }}>
      <div className="palette-panel message-nav" role="dialog" aria-modal="true" aria-label="Jump to message"
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === 'Escape') {
            e.preventDefault();
            onDismiss();
          } else if (e.key === 'Tab') {
            e.preventDefault();
            (e.target === input.current ? close : input).current?.focus();
          } else if (e.target === input.current && current) {
            if (e.key === 'Enter') {
              e.preventDefault();
              onPick(current.turnId);
            } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
              e.preventDefault();
              const step = e.key === 'ArrowDown' ? 1 : -1;
              setSelected(matches[(index + step + matches.length) % matches.length].turnId);
            }
          }
        }}>
        <div className="palette-search" onMouseDown={focusFilterField}>
          <Search className="palette-search-icon" size={16} aria-hidden="true" />
          <input type="text" role="combobox" aria-label="Search user messages" aria-expanded="true"
            aria-autocomplete="list" aria-controls={id}
            aria-activedescendant={current ? `${id}-${index}` : undefined}
            ref={input} className="palette-search-input" placeholder="Jump to message…"
            value={query} onChange={(e) => { setQuery(e.target.value); setSelected(null); }} />
          <button type="button" className="palette-clear" aria-label="Close message picker" ref={close} onClick={onDismiss}>
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <div className="palette-list" id={id} role="listbox" aria-label="User messages">
          {matches.map((row, i) => (
            <div key={row.turnId} role="option" aria-selected={i === index} id={`${id}-${i}`}
              className={`palette-row${i === index ? ' is-active' : ''}`}
              onMouseDown={(e) => e.preventDefault()} onClick={() => onPick(row.turnId)}>
              <span aria-hidden="true" className="message-number">#{row.number}</span>
              <span className="sr-only">{loadedLabel('Prompt', row.number, rows.length)}</span>
              <span className="palette-row-label" dir="auto">{row.label.slice(0, 240)}</span>
            </div>
          ))}
        </div>
        {!current && <div className="palette-empty" role="status">No matching messages.</div>}
      </div>
    </div>
  );
}
