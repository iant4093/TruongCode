import { useCallback, useId, useLayoutEffect, useRef, useState, type RefObject, type TextareaHTMLAttributes } from 'react';
import { createPortal } from 'react-dom';
import { CornerDownLeft, FileText } from 'lucide-react';
import {
  commentCompletions, commentFileQuery, typedCommentToken, type CommentProject, type CommentToken,
} from '../lib/commentFiles';
import { insertFieldText } from '../lib/fieldEdit';
import { optionInView, visibleOptionAtEdge } from '../lib/optionVisibility';
import { isTauri } from '../lib/tauri';
import { useWindowVisible, windowVisible } from '../lib/visibility';
import { useWorkspaceFileSearch } from '../lib/workspaceFileSearch';
import { getContextMenuRequest, useActiveContextMenu } from './ContextMenu';

interface Props extends TextareaHTMLAttributes<HTMLTextAreaElement> {
  ref?: RefObject<HTMLTextAreaElement | null>;
  project?: CommentProject;
  commentKey: string;
  limit: number;
  value: string;
}

interface Request extends CommentToken {
  owner: object;
  commentKey: string;
  queryPath: string | null;
}

function visibleField(field: HTMLTextAreaElement) {
  if (!field.isConnected || field.disabled || field.readOnly || document.activeElement !== field ||
      !windowVisible() || getContextMenuRequest() || field.closest('[hidden],[inert],[aria-hidden="true"]')) return false;
  for (const modal of document.querySelectorAll('[aria-modal="true"],dialog[open]')) {
    if (!modal.contains(field)) return false;
  }
  const rect = field.getBoundingClientRect();
  if (!rect.width || !rect.height || rect.bottom <= 0 || rect.right <= 0 ||
      rect.top >= window.innerHeight || rect.left >= window.innerWidth) return false;
  if (!document.elementFromPoint) return true;
  const x = (Math.max(0, rect.left) + Math.min(window.innerWidth, rect.right)) / 2;
  const y = (Math.max(0, rect.top) + Math.min(window.innerHeight, rect.bottom)) / 2;
  return document.elementFromPoint(x, y) === field;
}

function place(field: HTMLTextAreaElement, popup: HTMLDivElement) {
  const rect = field.getBoundingClientRect();
  const width = Math.min(Math.max(rect.width, 260), 440, window.innerWidth - 16);
  const above = rect.top - 50;
  const below = window.innerHeight - rect.bottom - 12;
  const up = below < 180 && above > below;
  const available = up ? above : below;
  if (available < 40 || width < 100) return false;
  popup.toggleAttribute('data-compact', available < 80 || width < 240);
  Object.assign(popup.style, {
    width: width + 'px', maxHeight: Math.min(240, available) + 'px',
    left: Math.max(8, Math.min(rect.left, window.innerWidth - width - 8)) + 'px',
    top: up ? 'auto' : rect.bottom + 4 + 'px',
    bottom: up ? window.innerHeight - rect.top + 4 + 'px' : 'auto',
  });
  return true;
}

/** A comment remains a native textarea. Only the focused, freshly typed
 * @token can briefly own its own path suggestions and their editing keys. */
export function CommentField({ ref, project, commentKey, limit, value, ...props }: Props) {
  const own = useRef<HTMLTextAreaElement>(null);
  const field = ref ?? own;
  const id = useId();
  const popup = useRef<HTMLDivElement>(null);
  const stage = useRef({ project, commentKey, value });
  const typed = useRef<Request | null>(null);
  const composing = useRef(false);
  const startKey = useRef(false);
  const press = useRef<{ request: Request; path: string; top: number } | null>(null);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const [token, setToken] = useState<Request | null>(null);
  const [paths, setPaths] = useState<string[]>([]);
  const [index, setIndex] = useState(0);
  const visible = useWindowVisible();
  const menu = useActiveContextMenu();
  const schedule = useWorkspaceFileSearch();

  const clear = useCallback(() => {
    if (!typed.current) return;
    typed.current = null;
    press.current = null;
    setToken(null);
    setIndex(0);
    setPaths([]);
  }, []);

  const current = useCallback((request: Request) => {
    const input = field.current;
    const now = stage.current;
    return !!input && !composing.current && typed.current === request &&
      request.owner === now.project?.owner && request.commentKey === now.commentKey &&
      now.project.current() && input.value === now.value &&
      input.selectionStart === request.end && input.selectionEnd === request.end &&
      input.value.slice(request.start, request.end) === '@' + request.query && visibleField(input);
  }, [field]);

  const active = visible && !menu && token && token.owner === project?.owner && token.commentKey === commentKey &&
    token.queryPath ? token : null;

  useLayoutEffect(() => {
    stage.current = { project, commentKey, value };
    const request = typed.current;
    if (request && (!current(request) || (popup.current && field.current && !place(field.current, popup.current)))) clear();
  });
  useLayoutEffect(() => {
    if (!token) return;
    const check = () => { if (typed.current === token && !current(token)) clear(); };
    const position = () => {
      check();
      if (typed.current === token && popup.current && field.current && !place(field.current, popup.current)) clear();
    };
    window.addEventListener('blur', clear);
    window.addEventListener('resize', position);
    window.addEventListener('scroll', position, true);
    document.addEventListener('selectionchange', check);
    return () => {
      window.removeEventListener('blur', clear);
      window.removeEventListener('resize', position);
      window.removeEventListener('scroll', position, true);
      document.removeEventListener('selectionchange', check);
    };
  }, [token, current, clear]);

  const workspace = project?.workspace;
  useLayoutEffect(() => {
    if (!workspace || !active?.queryPath || !current(active)) return;
    const finish = (next: string[]) => {
      if (typed.current !== active) return;
      if (!next.length || !current(active)) clear();
      else setPaths(next);
    };
    return schedule({
      workspace, query: active.queryPath, limit: 50, delay: 160, current: () => current(active),
      result: rows => finish(commentCompletions(workspace, rows, value, active, limit)),
      error: () => finish([]),
    });
  }, [workspace, active, value, limit, current, schedule, clear]);

  useLayoutEffect(() => {
    popup.current?.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' });
  }, [paths, index]);

  // The sticky key hints can cover a row even when it fits inside the list.
  function footerTop() {
    const help = popup.current?.querySelector('.comment-files-help')?.getBoundingClientRect();
    return help?.height ? help.top : undefined;
  }

  function visiblePath(i: number, selected: boolean) {
    const row = popup.current?.children[i];
    return row?.id === id + '-' + i && optionInView(row, selected, undefined, footerTop());
  }

  function accept(i: number, selected: boolean) {
    if (!field.current || !active || !current(active)) return clear();
    const path = paths[i];
    if (!path || !visiblePath(i, selected)) {
      setIndex(-1);
      return;
    }
    const element = field.current;
    clear();
    insertFieldText(element, active, '@' + path + ' ');
  }

  return <>
    <textarea {...props} ref={field} value={value}
      data-comment-files={active ? paths.length ? 'ready' : 'loading' : undefined}
      aria-autocomplete={project ? 'list' : undefined}
      aria-description={active ? 'Arrow keys choose a file. Enter or Tab inserts its path. Escape dismisses suggestions.' :
        props['aria-description']}
      aria-controls={active ? id : undefined}
      aria-activedescendant={active && paths[index] ? id + '-' + index : undefined}
      onClick={event => { clear(); props.onClick?.(event); }}
      onBlur={event => { composing.current = false; startKey.current = false; clear(); props.onBlur?.(event); }}
      onCompositionStart={event => { composing.current = true; startKey.current = false; clear(); props.onCompositionStart?.(event); }}
      onCompositionEnd={event => { composing.current = false; props.onCompositionEnd?.(event); }}
      onPaste={event => { startKey.current = false; clear(); props.onPaste?.(event); }}
      onDrop={event => { startKey.current = false; clear(); props.onDrop?.(event); }}
      onKeyUp={event => { startKey.current = false; props.onKeyUp?.(event); }}
      onChange={event => {
        const input = event.currentTarget;
        const before = typed.current;
        const edit = event.nativeEvent as InputEvent;
        const span = project && !composing.current && isTauri() && input === field.current &&
          (before || startKey.current) && input.selectionStart === input.selectionEnd
          ? typedCommentToken(before?.owner === project.owner && before.commentKey === commentKey ? before : null,
              value, input.value, input.selectionStart, edit)
          : null;
        startKey.current = false;
        clear();
        if (span && project && project.current() && visibleField(input)) {
          const queryPath = commentFileQuery(project.workspace, span);
          if (queryPath || !span.query) {
            const request = { ...span, owner: project.owner, commentKey, queryPath };
            typed.current = request;
            setToken(request);
          }
        }
        props.onChange?.(event);
      }}
      onKeyDown={event => {
        // Native clipboard fallback can also emit insertText. The first @
        // has to come from the keyboard while this editor owns the caret.
        startKey.current = event.key === '@' && !event.repeat && !event.defaultPrevented &&
          !event.nativeEvent.isComposing && event.keyCode !== 229 && !event.metaKey &&
          (!event.ctrlKey || event.getModifierState('AltGraph'));
        if (active && !event.defaultPrevented && !event.altKey && !event.shiftKey && !event.ctrlKey && !event.metaKey &&
            !event.nativeEvent.isComposing && !composing.current && event.nativeEvent.keyCode !== 229 &&
            !event.getModifierState('AltGraph')) {
          const step = event.key === 'ArrowDown' ? 1 : event.key === 'ArrowUp' ? -1 : 0;
          if (event.key === 'Escape' || event.key === 'Enter' || (paths.length && (step || event.key === 'Tab'))) {
            event.preventDefault();
            event.stopPropagation();
            if (event.key === 'Escape' || !current(active)) clear();
            else if (step) setIndex(visiblePath(index, true)
              ? (index + step + paths.length) % paths.length
              : visibleOptionAtEdge(popup.current, step, footerTop()));
            else if (!event.repeat && paths.length) accept(index, true);
            return;
          }
        }
        props.onKeyDown?.(event);
      }} />
    {active && createPortal(
      <div ref={popup} className="composer-popup comment-files" id={id} role={paths.length ? 'listbox' : 'status'}
        aria-label="Workspace paths for comment" aria-busy={!paths.length}
        onWheelCapture={event => { pointer.current = { x: event.clientX, y: event.clientY }; }}
        onScroll={() => {
          if (paths.length && index >= 0 && !visiblePath(index, true)) setIndex(-1);
        }}
        onMouseDown={event => event.preventDefault()}>
        {!paths.length && <span className="composer-popup-empty">
          Searching workspace files…
        </span>}
        {paths.map((path, i) => <div className={'composer-popup-row' + (index === i ? ' is-active' : '')}
          key={path} role="option" id={id + '-' + i} aria-selected={index === i} title={path} data-choice-index={i}
          onPointerDown={event => {
            press.current = event.button === 0 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey
              ? { request: active, path, top: popup.current?.scrollTop ?? 0 } : null;
          }}
          onPointerCancel={() => { press.current = null; }}
          onMouseMove={event => {
            const previous = pointer.current;
            pointer.current = { x: event.clientX, y: event.clientY };
            if (!event.buttons && (previous?.x !== event.clientX || previous.y !== event.clientY)) setIndex(i);
          }}
          onClick={event => {
            event.preventDefault();
            event.stopPropagation();
            const down = press.current;
            press.current = null;
            if (event.button === 0 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
                (!event.detail || (down?.request === active && down.path === path &&
                  down.top === popup.current?.scrollTop))) accept(i, false);
          }}>
          <FileText size={14} className="composer-popup-icon" aria-hidden="true" />
          <bdi className="mono composer-popup-path">{path}</bdi>
          {index === i && <CornerDownLeft size={13} className="composer-popup-icon" aria-hidden="true" />}
        </div>)}
        {!!paths.length && <span className="comment-files-help" aria-hidden="true">
          ↑↓ Choose · Enter or Tab inserts · Esc closes
        </span>}
      </div>, document.body)}
  </>;
}
