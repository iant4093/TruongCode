import { useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type Ref } from 'react';
import { ChevronLeft, ChevronRight, FileText, Folder, X } from 'lucide-react';
import type { LocalContextInput } from '../contract';
import { selectElementText } from '../lib/fieldEdit';
import type { TurnRequest } from '../lib/ledger';
import type { StoredContext } from '../lib/localContextHistory';

// Page very long lines as well as large files. Never split a surrogate pair
// or a CRLF boundary. Render plain text only, with no Markdown or links.
export function contextPageOffsets(text: string) {
  const offsets = [0];
  for (let next = 16_384; next < text.length; next += 16_384) {
    if (/[\udc00-\udfff]/.test(text[next]!) || text.slice(next - 1, next + 1) === '\r\n') next++;
    if (next < text.length) offsets.push(next);
  }
  return offsets;
}

export function AttachmentContext({ file, id, close, stored = false }: {
  file: LocalContextInput;
  stored?: boolean;
  id: string;
  close: () => void;
}) {
  const [page, setPage] = useState(0);
  const pages = useMemo(() => contextPageOffsets(file.data), [file.data]);
  const preview = useRef<HTMLPreElement>(null);
  useLayoutEffect(() => { preview.current?.focus({ preventScroll: true }); }, []);
  useLayoutEffect(() => {
    const node = preview.current;
    if (!node) return;
    node.scrollTop = node.scrollLeft = 0;
    // WebKit pointer clicks blur the preview, and the last page disables
    // Next. Keep Escape on the preview instead of the running turn.
    const focus = document.activeElement;
    if (focus?.contains(node) || (focus?.matches('button:disabled') && node.parentElement?.contains(focus))) {
      node.focus({ preventScroll: true });
    }
  }, [page]);
  const directory = file.media_type === 'text/x-directory-list';
  return <section id={id} className="composer-context-preview" aria-label={'Review ' + file.name}
    onClick={() => {
      // Pointer activation in WebKit may leave focus on an ancestor such
      // as the transcript scroller. Escape still belongs to this preview.
      const node = preview.current;
      if (node && document.activeElement?.contains(node)) node.focus({ preventScroll: true });
    }}
    onKeyDown={(e) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        close();
      }
    }}>
    <div data-quote-ignore="true">
      <span title={file.name}>{file.name}</span>
      {pages.length > 1 && <>
        <button type="button" className="icon-button" aria-label="Previous preview page"
          disabled={page === 0} onClick={() => setPage(page - 1)}><ChevronLeft size={14} /></button>
        <small role="status">{page + 1} / {pages.length}</small>
        <button type="button" className="icon-button" aria-label="Next preview page"
          disabled={page + 1 === pages.length} onClick={() => setPage(page + 1)}><ChevronRight size={14} /></button>
      </>}
      <button type="button" className="icon-button" aria-label="Close preview" onClick={close}><X size={14} /></button>
    </div>
    <small data-quote-ignore="true">{stored
      ? directory ? 'Saved listing. Folders end in /.' : 'Saved text from this message.'
      : directory ? 'Sends immediate names only. Folders end in /.' :
        'Sends the full text with your next message.'}</small>
    <pre ref={preview} tabIndex={0} aria-label={directory ? 'Folder listing' : 'Text file contents'}>
      {file.data.slice(pages[page], pages[page + 1])}
    </pre>
  </section>;
}

/** A stored prompt is still one user message. Keep the exact text available
 * for Find, copying and Select all without interpreting file bytes as links. */
export function StoredPrompt({ request, history, finding, selectAll, onResize, children }: {
  request: TurnRequest;
  history: StoredContext;
  finding: boolean;
  selectAll: Ref<() => void>;
  onResize?: () => void;
  children: ReactNode;
}) {
  const id = useId();
  const text = useRef<HTMLDivElement>(null);
  const pending = useRef<'select' | 'resize' | null>(null);
  const [view, setView] = useState<{
    owner: StoredContext;
    index: number | 'raw';
    trigger?: HTMLButtonElement;
  } | null>(null);
  const current = view?.owner === history ? view : null;
  const raw = finding || current?.index === 'raw';
  const file = typeof current?.index === 'number' ? history.files[current.index] : null;

  useImperativeHandle(selectAll, () => () => {
    if (raw && text.current?.isConnected) {
      selectElementText(text.current, 'text');
      return;
    }
    pending.current = 'select';
    setView({ owner: history, index: 'raw' });
  }, [history, raw]);

  useLayoutEffect(() => {
    if (view && !current) {
      pending.current = null;
      setView(null);
      return;
    }
    if (!pending.current) return;
    if (pending.current === 'select' && text.current?.isConnected) selectElementText(text.current, 'text');
    pending.current = null;
    onResize?.();
  }, [view, current, onResize]);

  function close() {
    pending.current = 'resize';
    setView(null);
    if (current?.trigger?.isConnected) current.trigger.focus({ preventScroll: true });
  }

  return <>
    {raw ? <div id={id} ref={text} className="turn-bubble-text"
      data-find-message-id={finding ? request.id : undefined}>{request.text}</div> : children}
    {!finding && <>
      {!raw && <div className="turn-attachments turn-local-files" role="group"
        aria-label="Saved local attachments" data-quote-ignore="true">
        {history.files.map((item, index) => {
          const folder = item.media_type === 'text/x-directory-list';
          const active = current?.index === index;
          return <button key={index} type="button" className="turn-document"
            aria-expanded={active} aria-controls={active ? id : undefined}
            aria-label={'Review saved ' + (folder ? 'folder listing ' : 'text file ') + (index + 1) + ', ' + item.name}
            title={item.name} onClick={(event) => {
              if (active) return close();
              pending.current = 'resize';
              setView({ owner: history, index, trigger: event.currentTarget });
            }}>
            {folder ? <Folder size={15} /> : <FileText size={15} />}
            <span>{item.name}</span>
            <strong>Review</strong>
          </button>;
        })}
      </div>}
      {!raw && file && <AttachmentContext key={current?.index} stored file={file} id={id} close={close} />}
      <button type="button" className="turn-fold-toggle turn-local-original" data-quote-ignore="true"
        aria-expanded={raw} aria-controls={raw ? id : undefined} onClick={() => {
          if (raw) return close();
          pending.current = 'resize';
          setView({ owner: history, index: 'raw' });
        }}>{raw ? 'Hide original text' : 'Show original text'}</button>
    </>}
  </>;
}
