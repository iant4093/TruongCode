// Keep the tree mounted independently so filtering never changes a folder's
// expansion, roving focus or scroll offset. This component is scoped to one
// workspace by FilesPanel, including the results shown during a refresh.
import { useEffect, useId, useLayoutEffect, useMemo, useState } from 'react';
import type { KeyboardEvent, MouseEvent, RefObject } from 'react';
import { FileText, Loader2, RefreshCw, Search, X } from 'lucide-react';
import { fileActionKeys, fileActionsKey, type FileGitBadge } from '../lib/fileTreeGit';
import type { PrepareFileMention } from '../lib/fileMention';
import type { ContextMenuItem } from './ContextMenu';
import { useFileMention } from './FileMention';
import { focusFilterField } from '../lib/filterField';
import { useWorkspaceFileSearch } from '../lib/workspaceFileSearch';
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
  workspace,
  prepareMention,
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
  workspace?: string;
  prepareMention?: PrepareFileMention;
  onMenu: (event: MouseEvent<HTMLDivElement> | KeyboardEvent<HTMLInputElement>, file: WorkspaceFileMatch,
    mention?: ContextMenuItem | null, option?: HTMLElement) => void;
}) {
  const listId = useId();
  const query = value.trim();
  const [composing, setComposing] = useState(false);
  const [response, setResponse] = useState<FilterResponse | null>(null);
  const [pickedPath, setPickedPath] = useState<string | null>(null);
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
      result: files => setResponse({ request, files }),
      error: reason => setResponse({ request, files: [], error: describeError(reason) }),
    });
  }, [request, open, query, searchFiles]);

  const visible = open && query.length > 0;
  const loading = response?.request !== request;
  const error = loading ? undefined : response?.error;
  const files = response && response.request.workspace === workspace ? response.files : [];
  const index = Math.max(0, files.findIndex((file) => file.path === pickedPath));
  const optionId = (i: number) => listId + '-' + i;
  const mentions = useFileMention(visible && !loading && !composing ? prepareMention : undefined,
    'files', workspace ?? '', request);
  const activeId = visible && !loading && files[index] ? optionId(index) : undefined;
  const reviewable = !!(activeId && onReview && gitFiles?.has(files[index].path));

  useEffect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView?.({ block: 'nearest' });
  }, [activeId]);

  function edit(next: string) {
    if (next.trim() !== query) setPickedPath(null);
    onChange(next);
  }

  function pick(file: WorkspaceFileMatch) {
    if (loading || !visible) return;
    setPickedPath(file.path);
    inputRef.current?.focus();
    onOpenFile(file.path);
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (composing || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
      event.stopPropagation();
      return;
    }
    if (activeId && fileActionsKey(event) && !event.defaultPrevented) {
      event.preventDefault();
      event.stopPropagation();
      const option = document.getElementById(activeId);
      if (option && !event.repeat) onMenu(event, files[index], mentions.item(option, files[index].path), option);
      return;
    }
    if (activeId && mentions.key(event, files[index].path)) return;
    if (!visible || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const direction = event.key === 'ArrowDown' ? 1 : event.key === 'ArrowUp' ? -1 : 0;
    if (!direction && event.key !== 'Enter') return;
    event.preventDefault();
    event.stopPropagation();
    if (loading || !files.length) return;
    if (direction) setPickedPath(files[(index + direction + files.length) % files.length].path);
    else if (!event.repeat) pick(files[index]);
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
          title="Filter files by name or path (press / in the tree)"
          autoComplete="off"
          autoCapitalize="off"
          spellCheck={false}
          aria-autocomplete="list"
          aria-expanded={visible}
          aria-controls={visible ? listId : undefined}
          aria-activedescendant={activeId}
          {...fileActionKeys(!!activeId && !!prepareMention, reviewable, !!activeId)}
          value={value}
          onChange={(event) => edit(event.currentTarget.value)}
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
              edit('');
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
            </div>
          )}
          <div id={listId} role="listbox" className="files-tree files-filter-results"
            aria-label="Matching files" aria-busy={loading} onClickCapture={mentions.click}>
            {files.map((file, i) => {
              const selected = !loading && i === index;
              const current = file.path === activePath;
              const status = loading ? undefined : gitFiles?.get(file.path);
              return (
                <div
                  key={file.path}
                  id={optionId(i)}
                  role="option"
                  data-filter-path={file.path}
                  aria-selected={selected}
                  aria-current={current || undefined}
                  aria-disabled={loading}
                  aria-label={status ? `${file.path}, ${status.label}` : file.path}
                  title={file.path}
                  className={'files-row is-file' + (selected ? ' is-active' : '') + (current ? ' is-open' : '')}
                  onPointerDown={(event) => {
                    if (!(event.target as Element).closest('[data-files-review]')) mentions.start(event, file.path);
                  }}
                  onMouseDown={(event) => event.preventDefault()}
                  onMouseMove={() => { if (!loading) setPickedPath(file.path); }}
                  onClick={(event) => {
                    if (status && onReview && (event.target as Element).closest('[data-files-review]')) {
                      if (inputRef.current) onReview(file.path, inputRef.current);
                    } else pick(file);
                  }}
                  onContextMenu={(event) => {
                    event.preventDefault();
                    event.stopPropagation();
                    if (loading) return;
                    setPickedPath(file.path);
                    onMenu(event, file, mentions.item(event.currentTarget, file.path));
                  }}
                >
                  <span className="files-row-icon" aria-hidden="true">
                    <FileText size={13} strokeWidth={1.6} />
                  </span>
                  <span className="files-row-name">{file.name}</span>
                  {file.dir && <span className="files-filter-dir">{file.dir}</span>}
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
