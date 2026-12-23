import { useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ListTree, X } from 'lucide-react';
import {
  cancelWorkspaceFileSymbols, workspaceFileSymbols, type FileSearchRequest, type FileSymbol,
  type FileSymbols, type PermissionRequest, type WorkspaceFileContent,
} from '../contract';
import { completeFileText, filePaths, matchesFileLabel } from '../lib/filePathCopy';
import type { FilePreviewKind } from '../lib/filePreview';
import { fileOutline, outlineError, outlineReadApproval, validOutlineTicket } from '../lib/fileOutline';
import { searchConsumerId } from '../lib/searchConsumer';
import { getContextMenuRequest } from './ContextMenu';

export type OutlineJump = {
  file: WorkspaceFileContent; line: number; column: number; current: () => boolean;
  clearSelection?: boolean;
};

export type LookupOwner = {
  file: WorkspaceFileContent; workspace: string; session: string; ticket: string;
  path: string; content: string; size: number; mtime: number;
};
export function intactLookup(owner: LookupOwner) {
  const { file } = owner;
  return file.path === owner.path && matchesFileLabel(file) && file.size === owner.size &&
    file.mtime_ms === owner.mtime && file.content === owner.content && file.outline_ticket === owner.ticket &&
    file.binary === false && file.truncated === false && file.office === undefined;
}
type Panel = {
  owner: LookupOwner; current: () => boolean; visible: boolean;
  loading?: boolean; result?: FileSymbols; error?: string;
};

/** No prefetch. Only the manual Load action may contact a language server.
 * Keep results local to this exact viewer snapshot. */
export function useFileOutline({
  file, kind, workspace, session, current, permission, watch, suspended, onJump,
}: {
  file: WorkspaceFileContent | null; kind: FilePreviewKind; workspace?: string; session?: string;
  current: () => boolean; permission?: PermissionRequest | null; watch?: number;
  suspended: boolean; onJump: (jump: OutlineJump) => void;
}) {
  const owner = useMemo<LookupOwner | null>(() => {
    if (!file || !session || !workspace || !validOutlineTicket(file.outline_ticket) ||
        !matchesFileLabel(file) || !filePaths(workspace, file.path) || !completeFileText(file, kind)) return null;
    return { file, workspace, session, ticket: file.outline_ticket,
      path: file.path, content: file.content, size: file.size, mtime: file.mtime_ms };
  }, [file, kind, session, workspace, watch]);
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const region = useRef<HTMLDivElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);
  const dismiss = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const consumer = useRef('');
  const sequence = useRef(0);
  const pending = useRef<FileSearchRequest | null>(null);
  const [panel, setPanel] = useState<Panel | null>(null);
  const [query, setQuery] = useState('');
  const [index, setIndex] = useState(0);
  const same = !!owner && !!panel && panel.owner === owner && intactLookup(owner);
  const open = same && panel.visible;
  // A read prompt suspends the viewer and makes current() false. Retain
  // only its own lookup, even if the result arrives before the dialog closes.
  const waiting = open && suspended && outlineReadApproval(permission, owner.session, owner.workspace, owner.path);

  function cancel() {
    const request = pending.current;
    pending.current = null;
    if (request) void cancelWorkspaceFileSymbols(request).catch(() => {});
  }
  useLayoutEffect(() => cancel, []);
  useLayoutEffect(() => {
    if (!panel) return;
    if (!same || (!waiting && (suspended || !current() || !panel.current()))) {
      cancel();
      setPanel(null);
      setQuery('');
      setIndex(0);
    }
  });
  function close(restore: boolean) {
    cancel();
    setPanel(same && panel.result ? { ...panel, visible: false } : null);
    setQuery('');
    setIndex(0);
    if (restore && !suspended && current()) trigger.current?.focus({ preventScroll: true });
  }

  const active = open && !suspended;
  useLayoutEffect(() => {
    if (!active || !panel.current() || !current()) return;
    const container = region.current;
    const target = input.current ?? confirm.current ?? dismiss.current;
    if (document.activeElement === document.body || document.activeElement === trigger.current ||
        container?.contains(document.activeElement)) target?.focus({ preventScroll: true });
    const outside = (event: Event) => {
      if (!(event.target instanceof Node) || container?.contains(event.target) ||
          trigger.current?.contains(event.target)) return;
      if (trigger.current?.closest('.file-viewer-panel')?.contains(event.target)) close(false);
    };
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('focusin', outside, true);
    return () => {
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('focusin', outside, true);
    };
  }, [active, panel?.loading, panel?.result]);

  function available() {
    const button = trigger.current;
    return !!owner && !suspended && !!button?.isConnected && !button.closest('[inert], [hidden]') &&
      !button.closest('.file-viewer-panel')?.querySelector('[data-source-editor]') &&
      !getContextMenuRequest() && current() && intactLookup(owner);
  }
  function toggle() {
    if (open) return close(true);
    if (!owner || !available()) return;
    trigger.current?.focus({ preventScroll: true });
    setPanel({ owner, current, visible: true, result: same ? panel.result : undefined });
  }
  async function load() {
    if (!open || !available() || !panel.current() || panel.loading || panel.result || pending.current) return;
    let request: FileSearchRequest;
    try {
      consumer.current ||= searchConsumerId();
      request = { consumer: consumer.current, sequence: ++sequence.current };
    } catch {
      setPanel({ ...panel, error: outlineError(null) });
      return;
    }
    pending.current = request;
    setPanel({ ...panel, loading: true, error: undefined });
    try {
      const reply = await workspaceFileSymbols(owner.ticket, owner.path, owner.workspace, request);
      if (pending.current !== request) return;
      const result = fileOutline(reply, owner.file);
      if (!result) throw new Error();
      setPanel({ ...panel, result, error: undefined });
    } catch (reason) {
      if (pending.current === request) setPanel({ ...panel, error: outlineError(reason) });
    } finally {
      if (pending.current === request) pending.current = null;
    }
  }

  const rows = useMemo(() => {
    const list = panel?.result?.symbols ?? [];
    const text = query.trim().toLowerCase();
    return text ? list.filter(row => (row.name + ' ' + row.kind.replaceAll('_', ' ')).toLowerCase().includes(text)) : list;
  }, [panel?.result, query]);
  function choose(row: FileSymbol) {
    if (!open || !panel.current() || !available() || !rows.includes(row)) return;
    close(false);
    onJump({ file: owner.file, line: row.line, column: row.column, current: panel.current });
  }
  useLayoutEffect(() => {
    if (active) region.current?.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' });
  }, [active, rows, index]);

  return {
    owner,
    escape(event: KeyboardEvent) {
      if (!open || event.key !== 'Escape') return false;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) close(true);
      return true;
    },
    button: owner && (
      <button type="button" className="icon-button file-outline-toggle" ref={trigger} disabled={suspended} onClick={toggle}
        aria-expanded={open} aria-controls={open ? id : undefined} aria-label="File symbols" title="File symbols">
        <ListTree size={14} aria-hidden="true" />
      </button>
    ),
    panel: active && (
      <div className="file-outline" ref={region} id={id} role="region" aria-label="File symbols">
        <div className="file-outline-head">
          {panel.result?.symbols.length ? (
            <input ref={input} type="text" className="find-input" aria-label="Filter file symbols"
              autoComplete="off" spellCheck={false} placeholder="Filter file symbols" maxLength={192}
              role="combobox" aria-expanded="true" aria-controls={id + '-list'} aria-autocomplete="list"
              aria-activedescendant={rows[index] ? id + '-' + index : undefined} value={query}
              onChange={event => { setQuery(event.target.value); setIndex(0); }}
              onKeyDown={event => {
                if (event.nativeEvent.isComposing || event.keyCode === 229 || event.defaultPrevented ||
                    event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || !rows.length) return;
                if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
                  const step = event.key === 'ArrowDown' ? 1 : -1;
                  setIndex(i => (i + step + rows.length) % rows.length);
                } else if (event.key === 'Enter') {
                  if (!event.repeat && rows[index]) choose(rows[index]);
                } else return;
                event.preventDefault();
                event.stopPropagation();
              }} />
          ) : <strong>File symbols</strong>}
          <button type="button" ref={dismiss} className="icon-button"
            aria-label={panel.loading ? 'Cancel symbol lookup' : 'Close file symbols'}
            title={panel.loading ? 'Cancel symbol lookup' : 'Close file symbols'}
            onClick={() => close(true)}><X size={14} aria-hidden="true" /></button>
        </div>
        {panel.loading ? <div role="status">Loading file symbols…</div> : panel.result ? (
          <>
            <div role="status">{rows.length ? rows.length + (rows.length === 1 ? ' symbol' : ' symbols')
              : panel.result.symbols.length ? 'No matching symbols.' : 'No symbols returned.'}
              {panel.result.truncated && (rows.length ? '. Some symbols were omitted.' : ' Some symbols were omitted.')}</div>
            {panel.result.symbols.length > 0 && (
              <div role="listbox" aria-label="Symbols in this file" id={id + '-list'}>
                {rows.map((row, i) => (
                  <div role="option" key={i} id={id + '-' + i} aria-selected={index === i}
                    onMouseDown={e => e.preventDefault()} onClick={() => choose(row)}
                    style={{ paddingInlineStart: 6 + Math.min(row.depth, 5) * 10 }}>
                    <bdi className="mono">{row.name}</bdi>
                    <span>{row.kind.replaceAll('_', ' ')} · {row.line}:{row.column}</span>
                  </div>
                ))}
              </div>
            )}
          </>
        ) : (
          <>
            <div>Loading sends this file to its configured local language server. It may start a process and read this project.</div>
            {panel.error && <div role="alert">{panel.error}</div>}
            <button type="button" className="button" ref={confirm} onClick={() => { void load(); }}
              onKeyDown={e => { if (e.repeat && (e.key === 'Enter' || e.key === ' ')) e.preventDefault(); }}>
              Load file symbols
            </button>
          </>
        )}
      </div>
    ),
  };
}
