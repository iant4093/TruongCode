import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { ChevronDown, ChevronRight, FileCode2, MessageSquareText } from 'lucide-react';
import { sourceLineLabel, type StoredSourceComment } from '../lib/sourceComments';

interface Props {
  items: readonly StoredSourceComment[];
  onShow: (item: StoredSourceComment, anchor: HTMLButtonElement) => Promise<void>;
}

function matches(note: StoredSourceComment, query: string) {
  if (!query) return true;
  const line = /^#?\d+$/.test(query) ? Number(query.replace('#', '')) : 0;
  return (note.first <= line && line <= note.last) ||
    (note.path + ':' + note.first).toLowerCase().includes(query) ||
    sourceLineLabel(note).toLowerCase().includes(query) || note.body.toLowerCase().includes(query);
}

/** Browsing local notes never stages context or reads the listed files. */
export function SourceCommentList({ items, onShow }: Props) {
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState('');
  const [pending, setPending] = useState<StoredSourceComment>();
  const [active, setActive] = useState<string>();
  const trigger = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const press = useRef<StoredSourceComment | null>(null);
  const id = useId();
  const rows = useMemo(() => {
    const query = filter.trim().toLowerCase();
    return open ? items.filter(note => matches(note, query)) : [];
  }, [items, open, filter]);
  const current = rows.some(note => note.id === active) ? active : rows[0]?.id;
  const draft = items[0]?.session === null;

  useLayoutEffect(() => {
    if (open) field.current?.focus({ preventScroll: true });
  }, [open]);

  function close() {
    setOpen(false);
    setFilter('');
    setActive(undefined);
    trigger.current?.focus({ preventScroll: true });
  }

  function navigate(event: KeyboardEvent, index = -1) {
    const key = event.key;
    const composing = event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229;
    const modified = event.altKey || event.metaKey || event.ctrlKey || event.shiftKey;
    if (index >= 0 && (key === 'Enter' || key === ' ')) {
      if (composing || modified || event.repeat) event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (composing || modified) return;
    if (key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) close();
      return;
    }
    if (!rows.length) return;
    const first = key === 'Home' && index >= 0;
    const last = key === 'End' && index >= 0;
    if (!first && !last && key !== 'ArrowDown' && key !== 'ArrowUp') return;
    event.preventDefault();
    event.stopPropagation();
    const next = first ? 0 : last ? rows.length - 1 : key === 'ArrowDown' ? Math.min(rows.length - 1, index + 1) :
      index < 0 ? rows.length - 1 : index - 1;
    if (next === -1) field.current?.focus();
    else (list.current?.children[next] as HTMLButtonElement | undefined)?.focus();
  }

  return (
    <div className="file-comments">
      <button ref={trigger} type="button" className="button button-quiet file-comments-toggle"
        aria-expanded={open} aria-controls={open ? id : undefined}
        title="Browse local comments in this chat. Nothing is added to the prompt."
        onKeyDown={event => {
          if (event.key === 'Escape' && open) navigate(event);
          if ((event.key === ' ' || event.key === 'Enter') &&
              (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) event.preventDefault();
        }}
        onClick={() => open ? close() : setOpen(true)}>
        <MessageSquareText size={13} aria-hidden="true" />
        {draft ? 'Draft file comments' : 'File comments'} ({items.length})
        {open ? <ChevronDown size={12} aria-hidden="true" /> : <ChevronRight size={12} aria-hidden="true" />}
      </button>
      {open && (
        <section id={id} aria-label="File comments in this chat" className="file-comments-panel">
          <div className="file-comments-filter">
            <input ref={field} className="text-input" type="text" maxLength={256} autoComplete="off" spellCheck={false}
              aria-label="Filter file comments by path, line or text" placeholder="Filter by path, line or text"
              value={filter} onKeyDown={event => navigate(event)}
              onChange={event => {
                setFilter(event.target.value);
                setActive(undefined);
                if (list.current) list.current.scrollTop = 0;
              }} />
            <span role="status">{rows.length ? rows.length + ' of ' + items.length : 'No matches'}</span>
          </div>
          <div ref={list} className="file-comments-rows" role="group" aria-label="Show in file">
            {rows.map((note, index) => {
              const location = sourceLineLabel(note);
              const unavailable = note.fingerprint.startsWith('live-');
              const opening = note === pending;
              return (
                <button key={note.id} type="button" className="file-comment-row"
                  tabIndex={current === note.id ? 0 : -1}
                  aria-label={'Show in file · ' + note.path + ' · ' + location}
                  aria-describedby={id + note.id} aria-disabled={unavailable || opening}
                  aria-busy={opening} title={(unavailable ? 'Original preview expired' : 'Show in file') +
                    ' · ' + note.path + ' · ' + location}
                  onPointerDown={event => { press.current = event.button === 0 ? note : null; }}
                  onPointerCancel={() => { press.current = null; }}
                  onFocus={() => setActive(note.id)} onKeyDown={event => navigate(event, index)}
                  onClick={event => {
                    const original = press.current;
                    press.current = null;
                    if (unavailable || opening || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey ||
                        (event.detail && original !== note)) return;
                    setPending(note);
                    void onShow(note, event.currentTarget).finally(() =>
                      setPending(value => value === note ? undefined : value));
                  }}>
                  <FileCode2 size={14} aria-hidden="true" />
                  <bdi className="file-comment-path" dir="ltr">{note.path}</bdi>
                  <span className="file-comment-line">{location}</span>
                  <span id={id + note.id} className="file-comment-excerpt" dir="auto">
                    {unavailable ? 'Original preview expired. ' : opening ? 'Opening… ' : ''}{note.body}
                  </span>
                  {!unavailable && !opening && <span className="file-comment-action" aria-hidden="true">Show in file</span>}
                </button>
              );
            })}
          </div>
        </section>
      )}
    </div>
  );
}
