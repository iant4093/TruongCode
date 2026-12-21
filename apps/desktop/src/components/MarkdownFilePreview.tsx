import { useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from 'react';
import { Quote } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import {
  markdownQuoteDraft, sameMarkdownSelection, selectedMarkdown, type MarkdownSelection,
} from '../lib/markdownQuote';
import { getContextMenuRequest, hideContextMenu, openGenericContextMenu } from './ContextMenu';
import type { FileContextActions } from './FileSource';
import { MarkdownView } from './MarkdownView';
import { retainMarkdownFocus } from '../lib/markdownHeadings';

export function MarkdownFilePreview({ file, text, mermaid, context, revision, blocked, ready, onClick }: {
  file: WorkspaceFileContent;
  text: string;
  mermaid: boolean;
  context?: FileContextActions;
  revision: string;
  blocked?: string;
  ready: () => boolean;
  onClick: (event: MouseEvent<HTMLDivElement>) => void;
}) {
  const root = useRef<HTMLDivElement>(null);
  const menu = useRef<number | null>(null);
  const active = !!context && !blocked;
  const owner = useMemo(() => ({ file, revision, active }), [file, revision, active]);
  const live = useRef<typeof owner | null>(null);
  const latest = useRef({ context, ready });
  latest.current = { context, ready };
  const [selection, setSelection] = useState<MarkdownSelection | null>(null);

  useLayoutEffect(() => {
    const region = root.current;
    if (region && !blocked) return retainMarkdownFocus(region, () => latest.current.ready());
  }, [file, text, revision, blocked]);

  function read() {
    return live.current === owner && active && latest.current.ready() && root.current
      ? selectedMarkdown(root.current) : null;
  }

  function quote(captured: MarkdownSelection | null) {
    const current = read();
    if (!current || current.problem || !sameMarkdownSelection(captured, current)) return;
    latest.current.context?.onAdd(markdownQuoteDraft(file.path, current));
  }

  function showMenu(point: { x: number; y: number }, target: Element, captured: MarkdownSelection) {
    menu.current = openGenericContextMenu(point, target, {
      id: 'markdown-quote',
      label: 'Quote selection',
      icon: Quote,
      shortcut: latest.current.context?.shortcut,
      onSelect: () => quote(captured),
    });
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
      if (event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229 ||
          getContextMenuRequest() || (event.target instanceof Element &&
            event.target.closest('input,textarea,select,[contenteditable="true"]'))) return;
      const menuKey = event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10');
      if (!menuKey && !latest.current.context?.matches(event)) return;
      const selected = read();
      if (!selected || selected.problem) return;
      if (menuKey && (!(event.target instanceof Element) || !element.contains(event.target) ||
          event.target.closest('a,button'))) return;
      event.preventDefault();
      event.stopPropagation();
      if (menuKey) {
        const bounds = doc.getSelection()?.getRangeAt(0).getBoundingClientRect?.() ?? element.getBoundingClientRect();
        showMenu({ x: bounds.left, y: bounds.bottom }, element, selected);
      } else quote(selected);
    };
    doc.addEventListener('selectionchange', update);
    window.addEventListener('keydown', keydown, true);
    return () => {
      live.current = null;
      doc.removeEventListener('selectionchange', update);
      window.removeEventListener('keydown', keydown, true);
      if (getContextMenuRequest()?.id === menu.current) hideContextMenu();
      menu.current = null;
      // Identical Markdown can reuse text nodes after a refresh. Only clear
      // a selection wholly inside this retired preview, never another pane.
      const previous = doc.getSelection();
      if (previous && !previous.isCollapsed && element.contains(previous.anchorNode) &&
          element.contains(previous.focusNode)) previous.removeAllRanges();
    };
  }, [owner]);

  const menuAtPointer = (event: MouseEvent<HTMLDivElement>) => {
    if (!(event.target instanceof Element) || event.target.closest('a,button,input')) return;
    const selected = read();
    if (!selected || selected.problem) return;
    event.preventDefault();
    event.stopPropagation();
    showMenu({ x: event.clientX, y: event.clientY }, event.target, selected);
  };
  return (
    <>
      <div className="file-preview-scroll" onClick={onClick} onAuxClick={onClick}>
        <div ref={root} className="file-preview-markdown" data-markdown-preview role="region"
          aria-label={'Markdown preview of ' + file.path} tabIndex={0} onContextMenu={menuAtPointer}>
          <MarkdownView key={file.path} text={text} mermaid={mermaid} />
        </div>
      </div>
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
