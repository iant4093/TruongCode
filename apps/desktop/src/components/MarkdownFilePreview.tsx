import { Fragment, memo, useCallback, useId, useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from 'react';
import { Quote } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import {
  markdownQuoteDraft, sameMarkdownSelection, selectedMarkdown, type MarkdownSelection,
} from '../lib/markdownQuote';
import { getContextMenuRequest } from './ContextMenu';
import { usePreviewSelection } from '../lib/previewSelection';
import type { FileContextActions } from './FileSource';
import { MarkdownView } from './MarkdownView';
import { markdownRects, type MarkdownFindPosition } from '../lib/markdownFindLayout';
import type { FindOverlayRect } from '../lib/findDom';
import { retainMarkdownFocus } from '../lib/markdownHeadings';
import { splitMarkdownFrontmatter, type MarkdownProperty } from '../lib/markdownFrontmatter';
import { markdownCodeHref, markdownLinkTab, watchMarkdownLinks } from '../lib/markdownLinkTip';
import { previewDestination } from '../lib/previewLink';
import { ownsDiagramKey } from '../lib/mermaidView';

// WebKit can mismeasure ranges and overflow the viewport on very long
// single text nodes. Inline spans keep one continuous Find / quote block.
export const FileBlockText = memo(function FileBlockText({ text }: { text: string }) {
  const size = 8192;
  if (text.length <= size) return text;
  const segments = typeof Intl.Segmenter === 'function' ? new Intl.Segmenter().segment(text) : null;
  const parts = [];
  for (let start = 0; start < text.length;) {
    let end = Math.min(text.length, start + size);
    if (end < text.length) {
      const last = segments?.containing(end - 1);
      if (last) end = last.index + last.segment.length;
      else if (/[\uD800-\uDBFF]/.test(text[end - 1])) end++;
    }
    parts.push(<span key={start}>{text.slice(start, end)}</span>);
    start = end;
  }
  return parts;
});

function FileProperties({ entries }: { entries: MarkdownProperty[] }) {
  const id = useId();
  const [all, setAll] = useState(false);
  useLayoutEffect(() => setAll(false), [entries]);
  const collapsible = entries.length > 8;
  const visible = collapsible && !all ? entries.slice(0, 6) : entries;
  return <div className="md-file-header">
    <dl id={id} aria-label="File properties" data-markdown-properties>
      {visible.map(({ key, value, nested }, index) => (
        <Fragment key={index}>
          <dt><FileBlockText text={key} /></dt>
          <dd><pre data-nested={nested}><FileBlockText text={value} /></pre></dd>
        </Fragment>
      ))}
    </dl>
    {collapsible && (
      <button type="button" className="button button-quiet" aria-expanded={all} aria-controls={id}
        onKeyDown={event => {
          if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
        }}
        onClick={() => setAll(previous => !previous)}>
        {all ? 'Show fewer properties' : 'Show all ' + entries.length + ' properties'}
      </button>
    )}
  </div>;
}

export function MarkdownFilePreview({ file, text, mermaid, workspace, folders, context, revision, selectionOwner, blocked, ready, find, onClick, onOpenImage }: {
  file: WorkspaceFileContent;
  text: string;
  mermaid: boolean;
  workspace?: string;
  folders?: boolean;
  context?: FileContextActions;
  revision: string;
  selectionOwner?: object;
  blocked?: string;
  ready: () => boolean;
  onOpenImage?: (path: string) => void;
  find?: MarkdownFindPosition | null;
  onClick: (event: MouseEvent<HTMLDivElement>) => void;
}) {
  const root = useRef<HTMLDivElement>(null);
  const hint = useRef<HTMLDivElement>(null);
  const hintId = useId();
  const previewTab = useCallback((href: string) => !blocked && markdownLinkTab(href, file.path, workspace) &&
    (folders || previewDestination(href, file.path).kind !== 'folder'), [blocked, file.path, workspace, folders]);
  const previewCode = useMemo(() => !blocked && !file.truncated && workspace
    ? (text: string) => !folders && text.endsWith('/') ? null : markdownCodeHref(text, file.path, workspace) : undefined,
  [blocked, file.path, file.truncated, workspace, folders]);
  const active = !!context && !blocked;
  const owner = useMemo(() => ({ file, revision, active, selectionOwner }), [file, revision, active, selectionOwner]);
  const actions = usePreviewSelection(root, owner, ready);
  const live = useRef<typeof owner | null>(null);
  const latest = useRef({ context, ready, onOpenImage });
  latest.current = { context, ready, onOpenImage };
  const canLoadImages = !!onOpenImage && !blocked && !file.truncated;
  const imageDocument = useMemo(() => canLoadImages && workspace ? {
    workspace, path: file.path,
    current: () => latest.current.ready(),
    open: (path: string) => latest.current.onOpenImage?.(path),
  } : undefined, [canLoadImages, workspace, file, text, revision]);
  const [selection, setSelection] = useState<MarkdownSelection | null>(null);
  const { body, properties, literal } = useMemo(() => splitMarkdownFrontmatter(text, file.truncated),
    [text, file.truncated]);

  useLayoutEffect(() => {
    const region = root.current;
    if (region && !blocked) return retainMarkdownFocus(region, () => latest.current.ready());
  }, [file, text, revision, blocked]);

  const links = useRef<ReturnType<typeof watchMarkdownLinks> | null>(null);
  useLayoutEffect(() => {
    if (blocked || !root.current || !hint.current) return;
    const watch = watchMarkdownLinks(root.current, hint.current, file.path, workspace, () => latest.current.ready());
    links.current = watch;
    return () => { links.current = null; watch.dispose(); };
  }, [file, text, revision, blocked, workspace]);
  useLayoutEffect(() => {
    if (!hint.current?.hidden && !ready()) links.current?.hide();
  });

  function read() {
    return live.current === owner && active && latest.current.ready() && root.current
      ? selectedMarkdown(root.current) : null;
  }

  function quote(captured: MarkdownSelection | null) {
    const current = read();
    if (!current || current.problem || !sameMarkdownSelection(captured, current)) return;
    latest.current.context?.onAdd(markdownQuoteDraft(file.path, current));
  }

  function quoteItem(captured: MarkdownSelection) {
    return {
      id: 'markdown-quote', label: 'Quote selection', icon: Quote,
      shortcut: latest.current.context?.shortcut,
      onSelect: () => quote(captured),
    };
  }

  useLayoutEffect(() => {
    live.current = owner;
    setSelection(null);
    const element = root.current;
    if (!active || !element) return;
    const doc = element.ownerDocument;
    const update = () => {
      const next = read();
      setSelection((previous) => sameMarkdownSelection(previous, next) ? previous : next);
    };
    const keydown = (event: KeyboardEvent) => {
      if (ownsDiagramKey(element, event)) return;
      if (event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229 ||
          getContextMenuRequest() || (event.target instanceof Element &&
            event.target.closest('input,textarea,select,[contenteditable="true"]'))) return;
      const menuKey = event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10');
      if (!menuKey && !latest.current.context?.matches(event)) return;
      const selected = read();
      if (!selected || selected.problem) return;
      if (menuKey && (!(event.target instanceof Element) || !element.contains(event.target) ||
          event.target.closest('a:not([data-inline-file]),button'))) return;
      event.preventDefault();
      event.stopPropagation();
      if (menuKey) {
        const bounds = doc.getSelection()?.getRangeAt(0).getBoundingClientRect?.() ?? element.getBoundingClientRect();
        actions.open({ x: bounds.left, y: bounds.bottom }, quoteItem(selected));
      } else quote(selected);
    };
    doc.addEventListener('selectionchange', update);
    window.addEventListener('keydown', keydown, true);
    return () => {
      live.current = null;
      doc.removeEventListener('selectionchange', update);
      window.removeEventListener('keydown', keydown, true);
    };
  }, [owner]);

  const menuAtPointer = (event: MouseEvent<HTMLDivElement>) => {
    const selected = read();
    const offer = selected && !selected.problem && event.target instanceof Element &&
      !event.target.closest('a:not([data-inline-file]),button,input');
    actions.context(event, offer ? quoteItem(selected) : undefined);
  };
  const markdown = <MarkdownView key={file.path} text={body} mermaid={mermaid} math={!blocked && !file.truncated}
    completeTables={!blocked && !file.truncated}
    previewTab={previewTab} previewCode={previewCode} imageDocument={imageDocument} />;
  return (
    <>
      <div className="file-preview-scroll" onClick={onClick} onAuxClick={onClick}>
        <div ref={root} className="file-preview-markdown" data-markdown-preview role="region"
          aria-label={'Markdown preview of ' + file.path} tabIndex={0} onContextMenu={menuAtPointer}>
          {properties || literal ? (
            <div className="md-body">
              {properties
                ? <FileProperties key={revision} entries={properties} />
                : <pre className="md-file-header" aria-label="YAML frontmatter" data-markdown-yaml
                    tabIndex={literal && literal.length > 65536 ? 0 : undefined}>
                    <FileBlockText text={literal ?? ''} />
                  </pre>}
              {body && markdown}
            </div>
          ) : markdown}
          {find && <MarkdownHighlights find={find} ready={ready} />}
        </div>
      </div>
      <div ref={hint} className="file-link-tip" role="tooltip" id={hintId} hidden />
      {context && (
        <div className="file-context-bar" data-markdown-quote>
          <span role="status">
            {blocked ?? selection?.problem ?? (selection
              ? 'Quote selected text from preview' : 'Select text to quote in chat')}
          </span>
          <button type="button" className="button button-quiet"
            aria-keyshortcuts={context.ariaShortcut}
            disabled={!active || !selection || !!selection.problem}
            onMouseDown={(event) => event.preventDefault()} onClick={() => quote(selection)}>
            <Quote size={14} aria-hidden="true" /> Quote selection {context.shortcut && <kbd>{context.shortcut}</kbd>}
          </button>
        </div>
      )}
    </>
  );
}

export function MarkdownHighlights({ find, ready }: { find: MarkdownFindPosition; ready: () => boolean }) {
  const [rects, setRects] = useState<FindOverlayRect[]>([]);
  const latest = useRef(ready);
  latest.current = ready;
  useLayoutEffect(() => {
    const region = find.index.root.parentElement;
    const viewport = region?.parentElement;
    if (!region || !viewport) return;
    const draw = (reveal: boolean) => {
      if (!latest.current() || find.index.root.parentElement !== region) {
        setRects([]);
        return;
      }
      setRects(markdownRects(find, reveal));
    };
    draw(true);
    let frame = 0;
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(() => { frame = 0; draw(false); });
    };
    // Capture scroll events from nested code and table panes as well.
    viewport.addEventListener('scroll', schedule, true);
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule);
    observer?.observe(viewport);
    observer?.observe(region);
    return () => {
      viewport.removeEventListener('scroll', schedule, true);
      if (frame) cancelAnimationFrame(frame);
      observer?.disconnect();
    };
  }, [find]);
  return <div className="file-find-highlights" aria-hidden="true">
    {rects.map(({ index, left, top, width, height }, fragment) => (
      <span key={fragment} className={'find-match' + (find.current === index ? ' is-current' : '')}
        data-file-match={index} style={{ left, top, width, height }} />
    ))}
  </div>;
}
