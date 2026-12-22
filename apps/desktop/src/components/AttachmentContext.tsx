import { useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type Ref } from 'react';
import { ChevronLeft, ChevronRight, FileText, Folder, X } from 'lucide-react';
import type { LocalContextInput } from '../contract';
import { selectElementText } from '../lib/fieldEdit';
import type { TurnRequest } from '../lib/ledger';
import type { StoredContext } from '../lib/localContextHistory';
import { useAttachmentFind } from './AttachmentFind';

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

export function AttachmentContext({ file, id, close, stored = false, controls }: {
  file: LocalContextInput;
  controls?: ReactNode;
  stored?: boolean;
  id: string;
  close: () => void;
}) {
  const pages = useMemo(() => contextPageOffsets(file.data), [file.data]);
  const find = useAttachmentFind(file.data, pages, close);
  const { page, match } = find;
  const start = pages[page];
  // Include a match that straddles a page boundary. Pathological combining
  // sequences can span an entire file, so render at most one extra page.
  const end = Math.min(
    Math.max(pages[page + 1] ?? file.data.length, match?.end ?? 0),
    pages[page + 2] ?? file.data.length,
  );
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
  useLayoutEffect(() => {
    const node = preview.current;
    const mark = node?.querySelector('mark');
    if (!node || !mark) return;
    // Scroll only this preview, never the surrounding chat or draft.
    const box = node.getBoundingClientRect();
    const hit = mark.getBoundingClientRect();
    if (!box.height) return;
    const scale = node.offsetHeight / box.height;
    node.scrollTop += (hit.top - box.top) * scale - Math.max(0, (node.clientHeight - hit.height * scale) / 2);
  }, [match]);
  useLayoutEffect(() => {
    // An explicit Find can add a second row on small windows. Give a
    // saved attachment room above Jump to latest without moving the
    // transcript again as the query, results or current match change.
    if (!stored || !find.open) return;
    const node = preview.current;
    const scroller = node?.closest<HTMLElement>('.workbench-scroll');
    const field = node?.parentElement?.querySelector('input');
    if (!scroller || !node || !field || field !== document.activeElement) return;
    const box = scroller.getBoundingClientRect();
    if (!box.height) return;
    const jump = scroller.parentElement?.querySelector('.jump-latest');
    const bottom = jump?.getBoundingClientRect().top ?? box.bottom;
    const delta = Math.min(node.getBoundingClientRect().bottom - bottom + 6,
      (node.parentElement ?? field).getBoundingClientRect().top - box.top);
    // Stay outside App's 56px follow threshold. Otherwise ResizeObserver
    // can pin the chat to the bottom and scroll the input offscreen.
    const limit = scroller.scrollHeight - scroller.clientHeight - 60;
    if (delta > 0 && scroller.scrollTop < limit) {
      scroller.scrollTop = Math.min(limit, scroller.scrollTop + delta * scroller.offsetHeight / box.height);
    }
  }, [stored, find.open]);
  const directory = file.media_type === 'text/x-directory-list';
  return <section id={id} className="composer-context-preview" aria-label={'Review ' + file.name}
    onClick={() => {
      // Pointer activation in WebKit may leave focus on an ancestor such
      // as the transcript scroller. Escape still belongs to this preview.
      const node = preview.current;
      if (node && document.activeElement?.contains(node)) node.focus({ preventScroll: true });
    }}
    onKeyDown={find.onKeyDown}>
    <div data-quote-ignore="true">
      <span title={file.name}>{file.name}</span>
      {pages.length > 1 && <>
        <button type="button" className="icon-button" aria-label="Previous preview page"
          disabled={page === 0} onClick={() => find.changePage(page - 1)}><ChevronLeft size={14} /></button>
        <small role="status">{page + 1} / {pages.length}</small>
        <button type="button" className="icon-button" aria-label="Next preview page"
          disabled={page + 1 === pages.length} onClick={() => find.changePage(page + 1)}><ChevronRight size={14} /></button>
      </>}
      {find.button}
      <button type="button" className="icon-button" aria-label="Close preview" onClick={close}><X size={14} /></button>
    </div>
    {find.bar}
    {controls ?? <small className={stored && find.open ? 'sr-only' : undefined} data-quote-ignore="true">{stored
      ? directory ? 'Saved listing. Folders end in /.' : 'Saved text from this message.'
      : directory ? 'Sends immediate names only. Folders end in /.' :
        'Sends the full text with your next message.'}</small>}
    <pre ref={preview} tabIndex={0} aria-label={directory ? 'Folder listing' : 'Text file contents'}>
      {match ? <>{file.data.slice(start, match.start)}<mark>
        {file.data.slice(match.start, Math.min(match.end, end))}
      </mark>{file.data.slice(match.end, end)}</> : file.data.slice(start, end)}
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
