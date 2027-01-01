// Keep the tree mounted independently so filtering never changes a folder's
// expansion, roving focus or scroll offset. This component is scoped to one
// workspace by FilesPanel, including the results shown during a refresh.
import { useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent, RefObject } from 'react';
import { Eye, FileText, Loader2, RefreshCw, Search, X } from 'lucide-react';
import { fileActionKeys, fileActionsKey, type FileGitBadge } from '../lib/fileTreeGit';
import type { PrepareFileMention } from '../lib/fileMention';
import type { ContextMenuItem } from './ContextMenu';
import { useFileMention } from './FileMention';
import { canPreviewSource } from '../lib/fileSnapshot';
import { focusFilterField } from '../lib/filterField';
import { useWorkspaceFileSearch } from '../lib/workspaceFileSearch';
import { useFileFilterNavigation, validFileResults } from '../lib/fileFilterNavigation';
import type { WorkspaceFileMatch } from '../contract';
import { describeError, pluralize } from '../lib/format';
import { quickOpenEmptyLabel } from '../lib/files';

const RESULT_LIMIT = 50;
const DEBOUNCE_MS = 120;

interface FilterResponse {
  request: { query: string; workspace?: string };
  files: WorkspaceFileMatch[];
  error?: string;
}

export function FileTreeFilter({
  gitFiles,
  onReview,
  inputRef,
  open,
  value,
  onChange,
  activePath,
  watchTick,
  refreshTick,
  onRefresh,
  onOpenFile,
  onPreview,
  workspace,
  prepareMention,
  current,
  onMenu,
}: {
  gitFiles?: ReadonlyMap<string, FileGitBadge>;
  onReview?: (path: string, anchor: HTMLElement) => void;
  inputRef: RefObject<HTMLInputElement | null>;
  open: boolean;
  value: string;
  onChange: (value: string) => void;
  activePath: string | null;
  watchTick: number;
  refreshTick: number;
  onRefresh: () => void;
  onOpenFile: (path: string) => void;
  onPreview?: (path: string) => void;
  workspace?: string;
  prepareMention?: PrepareFileMention;
  current?: () => boolean;
  onMenu: (event: MouseEvent<HTMLDivElement> | KeyboardEvent<HTMLInputElement>, file: WorkspaceFileMatch,
    mention?: ContextMenuItem | null, option?: HTMLElement) => void;
}) {
  const listId = useId();
  const query = value.trim();
  const [composing, setComposing] = useState(false);
  const [response, setResponse] = useState<FilterResponse | null>(null);
  const owner = useMemo(() => ({}), [workspace, query]);
  const press = useRef<{ request: object | null; path: string; preview: boolean } | null>(null);
  // Identity, including the refresh generation, invalidates the previous
  // answer even while debouncing, and even for A → B → A in the same root.
  const request = useMemo(
    () => open && query && !composing ? { query, workspace } : null,
    [open, query, composing, watchTick, refreshTick, workspace],
  );

  const searchFiles = useWorkspaceFileSearch();
  useLayoutEffect(() => {
    if (!request) {
      if (!query || !open) setResponse(null);
      if (!open) setComposing(false);
      return;
    }
    return searchFiles({
      workspace: request.workspace, query: request.query, delay: DEBOUNCE_MS, limit: RESULT_LIMIT,
      result: files => setResponse(validFileResults(files, RESULT_LIMIT) ? { request, files } :
        { request, files: [], error: 'The file list could not be verified. Retry to refresh it.' }),
      error: reason => setResponse({ request, files: [], error: describeError(reason) }),
    });
  }, [request, open, query, searchFiles]);

  const visible = open && query.length > 0;
  const loading = response?.request !== request;
  const error = loading ? undefined : response?.error;
  const files = response && response.request.workspace === workspace ? response.files : [];
  const ready = visible && !loading && !composing && !error;
  const navigation = useFileFilterNavigation(owner, files, ready);
  const { index } = navigation;
  const optionId = (i: number) => listId + '-' + i;
  const mentions = useFileMention(ready ? prepareMention : undefined,
    'files', workspace ?? '', request);
  const activeId = visible && !loading && files[index] ? optionId(index) : undefined;
  const reviewable = !!(activeId && onReview && gitFiles?.has(files[index].path));

  const previewable = useMemo(() => ready && onPreview && workspace
    ? new Set(files.filter(file => canPreviewSource(workspace, file.path)).map(file => file.path))
    : null, [ready, onPreview, workspace, files]);
  const previewChoice = !!activeId && previewable?.has(files[index].path);
  const keys = fileActionKeys(!!activeId && !!prepareMention, reviewable, !!activeId);

  function live() {
    const field = inputRef.current;
    return ready && field?.isConnected && field.value === value && !document.hidden &&
      !field.closest('[hidden],[inert]') && (current?.() ?? true);
  }

  function pick(i: number) {
    if (!live()) return;
    navigation.select(i);
    inputRef.current?.focus();
    onOpenFile(files[i].path);
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (composing || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
      event.stopPropagation();
      return;
    }
    const { key } = event;
    const preview = key === 'Enter' && event.altKey && !event.shiftKey && previewChoice;
    if (event.defaultPrevented || !visible || (event.altKey && !preview) || event.ctrlKey || event.metaKey ||
        event.getModifierState('AltGraph')) return;
    if (!event.shiftKey && ['ArrowDown', 'ArrowUp', 'PageUp', 'PageDown'].includes(key)) {
      event.preventDefault();
      event.stopPropagation();
      if (live()) navigation.move(key);
      return;
    }
    const actions = fileActionsKey(event);
    if (!actions && key !== 'Enter') return;
    const option = !event.repeat && live() && event.currentTarget === document.activeElement
      ? navigation.target() : null;
    if (option && mentions.key(event, files[index].path)) return;
    event.preventDefault();
    event.stopPropagation();
    if (!option) return;
    if (actions) onMenu(event, files[index], mentions.item(option, files[index].path), option);
    else if (preview) onPreview?.(files[index].path);
    else pick(index);
  }

  return (
    <>
      <div className="search-field files-filter" onMouseDown={focusFilterField}>
        <Search className="search-field-icon" size={13} aria-hidden="true" />
        <input
          ref={inputRef}
          className="search-field-input"
          type="search"
          role="combobox"
          aria-label="Filter workspace files"
          placeholder="Filter files…"
          title="Filter files by name or path. Use arrows or Page Up and Page Down to choose."
          autoComplete="off"
          autoCapitalize="off"
          spellCheck={false}
          aria-autocomplete="list"
          aria-expanded={visible}
          aria-controls={visible ? listId : undefined}
          aria-activedescendant={activeId}
          aria-keyshortcuts={previewChoice ? keys['aria-keyshortcuts'] + ' Alt+Enter' : keys['aria-keyshortcuts']}
          aria-description={previewChoice ? keys['aria-description'] + ' Alt+Enter previews beside chat.' : keys['aria-description']}
          value={value}
          onChange={(event) => onChange(event.currentTarget.value)}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
          onBlur={() => setComposing(false)}
          onKeyDown={onKeyDown}
        />
        {value && (
          <button
            type="button"
            className="search-field-clear"
            aria-label="Clear file filter"
            title="Clear file filter (Esc)"
            onClick={() => {
              onChange('');
              inputRef.current?.focus();
            }}
          >
            <X size={13} aria-hidden="true" />
          </button>
        )}
      </div>
      {visible && (
        <>
          {error !== undefined ? (
            <div className="files-state is-error" role="alert">
              <p className="files-state-title">Could not search files</p>
              <p className="files-state-detail">{error}</p>
              <button type="button" className="button files-retry" onClick={() => {
                inputRef.current?.focus();
                onRefresh();
              }}>
                <RefreshCw size={13} aria-hidden="true" /> Retry
              </button>
            </div>
          ) : (
            <div className="files-filter-status muted tabular" role="status">
              {loading ? (
                <><Loader2 size={12} className="spin" aria-hidden="true" /> Searching…</>
              ) : files.length === 0 ? quickOpenEmptyLabel(query)
                : files.length === RESULT_LIMIT ? 'Top ' + RESULT_LIMIT + ' matches'
                : pluralize(files.length, 'match', 'matches')}
              {ready && files.length > 0 && index < 0 && ' · Use arrows to select a file'}
            </div>
          )}
          <div id={listId} role="listbox" className="files-tree files-filter-results"
            ref={navigation.list} onScroll={navigation.onScroll}
            aria-label="Matching files" aria-busy={loading} onClickCapture={mentions.click}>
            {files.map((file, i) => {
              const selected = !loading && i === index;
              const isOpen = file.path === activePath;
              const preview = previewable?.has(file.path);
              const status = loading ? undefined : gitFiles?.get(file.path);
              return (
                <div
                  key={file.path}
                  id={optionId(i)}
                  role="option"
                  data-filter-path={file.path}
                  aria-selected={selected}
                  aria-current={isOpen || undefined}
                  aria-disabled={loading}
                  aria-label={status ? `${file.path}, ${status.label}` : file.path}
                  title={file.path}
                  className={'files-row is-file' + (selected ? ' is-active' : '') + (isOpen ? ' is-open' : '')}
                  onPointerDown={(event) => {
                    const eye = !!(event.target as Element).closest('[data-files-preview]');
                    press.current = { request: live() ? request : null, path: file.path, preview: eye };
                    if (press.current.request && !eye && !(event.target as Element).closest('[data-files-review]')) {
                      mentions.start(event, file.path);
                    }
                  }}
                  onMouseDown={(event) => event.preventDefault()}
                  onMouseMove={event => navigation.hovered(event, i)}
                  onClick={(event) => {
                    const down = press.current;
                    press.current = null;
                    const eye = !!(event.target as Element).closest('[data-files-preview]');
                    if (!live() || (event.detail && down &&
                        (down.request !== request || down.path !== file.path || down.preview !== eye))) return;
                    if (eye) {
                      if (!preview || event.defaultPrevented || event.button !== 0 || event.altKey ||
                          event.ctrlKey || event.metaKey || event.shiftKey) return;
                      navigation.select(i);
                      inputRef.current?.focus({ preventScroll: true });
                      onPreview?.(file.path);
                    } else if (status && onReview && (event.target as Element).closest('[data-files-review]')) {
                      if (inputRef.current) onReview(file.path, inputRef.current);
                    } else pick(i);
                  }}
                  onContextMenu={(event) => {
                    event.preventDefault();
                    event.stopPropagation();
                    if (!live()) return;
                    navigation.select(i);
                    onMenu(event, file, mentions.item(event.currentTarget, file.path));
                  }}
                >
                  <span className="files-row-icon" aria-hidden="true">
                    <FileText size={13} strokeWidth={1.6} />
                  </span>
                  <span className="files-row-name">{file.name}</span>
                  {file.dir && <span className="files-filter-dir">{file.dir}</span>}
                  {preview && <span className="files-row-preview" aria-hidden="true" data-files-preview=""
                    title="Preview beside chat · Alt+Enter"><Eye size={13} /></span>}
                  {status && <span className="files-git-mark" aria-hidden="true" data-git={status.tone}
                    data-files-review={onReview ? '' : undefined}
                    title={onReview ? status.label + ' · Review uncommitted change' : status.label}>{status.mark}</span>}
                </div>
              );
            })}
          </div>
        </>
      )}
    </>
  );
}
