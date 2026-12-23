import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKey, type RefObject } from 'react';
import { LocateFixed, X } from 'lucide-react';
import {
  cancelWorkspaceFileSymbols, openWorkspaceDefinition, workspaceFileDefinitions,
  type DefinitionLocation, type FileDefinitions, type FileSearchRequest, type OpenedDefinition, type PermissionRequest,
} from '../contract';
import { definitionApproval, definitionPath, definitionPoint, definitionRows, selectedPoint, verifiedDefinition } from '../lib/fileDefinition';
import { definitionError } from '../lib/fileOutline';
import { splitFileLines } from '../lib/files';
import { searchConsumerId } from '../lib/searchConsumer';
import { getContextMenuRequest } from './ContextMenu';
import { intactLookup, type LookupOwner } from './FileOutline';

type Panel = {
  owner: LookupOwner;
  current: () => boolean;
  lines: string[];
  value: string;
  busy?: 'find' | 'open';
  result?: FileDefinitions;
  error?: string;
};
type Completion = { request: FileSearchRequest } & (
  { error: string } | { result: FileDefinitions } | { opened: OpenedDefinition }
);

function guardActivation(event: ReactKey<HTMLButtonElement>) {
  const modified = event.nativeEvent.isComposing || event.keyCode === 229 ||
    event.metaKey || event.ctrlKey || event.altKey || event.shiftKey;
  if ((modified || event.repeat) && (event.key === ' ' || event.key === 'Enter')) event.preventDefault();
  return modified;
}

/** An explicit lookup, never triggered by selecting text or opening a tab.
 * The host rechecks the user's chosen result before sending any file text. */
export function useFileDefinition({
  owner, viewer, current, permission, suspended, onOpen,
}: {
  owner: LookupOwner | null;
  viewer: RefObject<HTMLDivElement | null>;
  current: () => boolean;
  permission?: PermissionRequest | null;
  suspended: boolean;
  onOpen: (opened: OpenedDefinition) => void;
}) {
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const region = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const dismiss = useRef<HTMLButtonElement>(null);
  const consumers = useRef({ find: '', open: '' });
  const sequence = useRef(0);
  const pending = useRef<FileSearchRequest | null>(null);
  const [panel, setPanel] = useState<Panel | null>(null);
  const [completion, setCompletion] = useState<Completion | null>(null);
  const [index, setIndex] = useState(0);
  const eligible = useMemo(() => !!owner && definitionPath(owner.workspace, owner.path), [owner]);
  const open = eligible && !!owner && panel?.owner === owner && intactLookup(owner);
  const active = open && !suspended;
  const point = open && definitionPoint(panel.lines, panel.value);
  const rows = panel?.result?.locations;

  function available() {
    const button = trigger.current;
    return eligible && !!owner && !suspended && intactLookup(owner) && current() &&
      !!button?.isConnected && !button.closest('[inert], [hidden]') && !getContextMenuRequest() &&
      !viewer.current?.querySelector('[data-source-editor]');
  }
  function cancel() {
    const request = pending.current;
    pending.current = null;
    if (request) void cancelWorkspaceFileSymbols(request).catch(() => {});
  }
  function close(restore: boolean) {
    cancel();
    setPanel(null);
    setCompletion(null);
    setIndex(0);
    if (restore && available()) trigger.current?.focus({ preventScroll: true });
  }
  useLayoutEffect(() => cancel, []);
  useLayoutEffect(() => {
    if (!panel) return;
    // Our own read temporarily makes the viewer inert. Even a result
    // delivered before the permission resolves must wait for the same owner.
    if (open && suspended && panel.busy && pending.current &&
        definitionApproval(permission, owner.session, owner.workspace, owner.path)) return;
    if (!open || !available() || !panel.current()) return close(false);
    if (!completion || pending.current !== completion.request) return;
    pending.current = null;
    setCompletion(null);
    if ('opened' in completion) {
      close(false);
      if (document.hasFocus()) onOpen(completion.opened);
      return;
    }
    setIndex(0);
    setPanel({ ...panel, busy: undefined, ...('error' in completion
      ? { error: completion.error, result: undefined } : { result: completion.result, error: undefined }) });
  });
  useLayoutEffect(() => {
    if (!active) return;
    const container = region.current;
    const target = panel.busy ? dismiss.current :
      container?.querySelector<HTMLElement>('[role=option]') ?? input.current;
    if (document.activeElement === document.body || document.activeElement === trigger.current ||
        container?.contains(document.activeElement)) target?.focus({ preventScroll: true });
    const outside = (event: Event) => {
      if (!(event.target instanceof Node) || container?.contains(event.target) ||
          trigger.current?.contains(event.target)) return;
      // App-owned modals are handled by the owner and approval checks.
      if (viewer.current?.contains(event.target)) close(false);
    };
    const leave = () => close(false);
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('focusin', outside, true);
    window.addEventListener('blur', leave);
    return () => {
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('focusin', outside, true);
      window.removeEventListener('blur', leave);
    };
  }, [active, panel?.busy, panel?.result]);

  function toggle() {
    if (open) return close(true);
    if (!owner || !viewer.current || !available()) return;
    const lines = splitFileLines(owner.content);
    const value = selectedPoint(viewer.current, lines);
    trigger.current?.focus({ preventScroll: true });
    setPanel({ owner, current, lines, value });
  }
  async function run(row?: DefinitionLocation) {
    if (!active || !available() || !panel.current() || panel.busy || pending.current ||
        !point || input.current?.value !== panel.value || (row && !rows?.includes(row))) return;
    const action = row ? 'open' : 'find';
    let request: FileSearchRequest;
    try {
      consumers.current[action] ||= searchConsumerId();
      request = { consumer: consumers.current[action], sequence: ++sequence.current };
    } catch {
      setPanel({ ...panel, error: definitionError(null), result: undefined });
      return;
    }
    pending.current = request;
    setPanel({ ...panel, busy: action, result: undefined, error: undefined });
    const { ticket, path, workspace } = owner;
    try {
      if (row) {
        const reply = await openWorkspaceDefinition(ticket, path, workspace, row.id, request);
        if (pending.current !== request) return;
        const opened = verifiedDefinition(reply, owner.file, row, workspace);
        if (!opened) throw new Error();
        setCompletion({ request, opened });
      } else {
        const reply = await workspaceFileDefinitions(ticket, path, workspace, point.line, point.column, request);
        if (pending.current !== request) return;
        const result = definitionRows(reply, workspace, path, panel.lines);
        if (!result) throw new Error();
        setCompletion({ request, result });
      }
    } catch (reason) {
      if (pending.current === request) setCompletion({ request, error: definitionError(reason) });
    }
  }

  return {
    handleKey(event: KeyboardEvent) {
      if (open && event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) close(true);
        return true;
      }
      if (event.key !== 'F12' || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey ||
          event.defaultPrevented || event.isComposing || event.keyCode === 229 || !available()) return false;
      const source = viewer.current?.querySelector('.file-viewer-code');
      const focus = document.activeElement;
      if (event.target instanceof Element && event.target !== focus) return false;
      if (!source || !focus || !(source.contains(focus) ||
          (focus === document.body && source.contains(document.getSelection()?.anchorNode ?? null)))) return false;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) toggle();
      return true;
    },
    button: eligible && (
      <button type="button" className="icon-button file-definition-toggle" ref={trigger}
        aria-label="Go to definition" title="Go to definition (F12)" aria-keyshortcuts="F12" disabled={suspended}
        aria-expanded={open} aria-controls={open ? id : undefined} onClick={toggle}>
        <LocateFixed size={14} aria-hidden="true" />
      </button>
    ),
    panel: active && (
      <div className="file-outline file-definition" role="region" ref={region} id={id} aria-label="Go to definition">
        <div className="file-outline-head">
          <label htmlFor={id + '-point'}>Line and column</label>
          <button type="button" className="icon-button" ref={dismiss} aria-label="Close definition lookup" onClick={() => close(true)}>
            <X size={14} aria-hidden="true" />
          </button>
        </div>
        <div className="file-definition-input">
          <input className="find-input" id={id + '-point'} ref={input} value={panel.value}
            type="text" inputMode="text" maxLength={12} placeholder="12:5" spellCheck={false} autoComplete="off"
            readOnly={!!panel.busy} aria-describedby={id + '-hint'} aria-invalid={!!panel.value && !point}
            onChange={event => {
              if (pending.current) return;
              setIndex(0);
              setPanel({ ...panel, value: event.target.value, result: undefined, error: undefined });
            }} />
          <button type="button" className="button button-primary" disabled={!point || !!panel.busy}
            onKeyDown={guardActivation} onClick={() => void run()}>
            Find definitions
          </button>
        </div>
        <span id={id + '-hint'}>
          Select a name in the source first or enter line:column (one-based, UTF-16). Finding definitions sends
          the displayed source to its configured local language server and may ask to read other project files.
        </span>
        {!!panel.value && !point && <span role="status">Choose a character in this file, for example 12:5.</span>}
        {panel.busy && <span role="status">{panel.busy === 'find' ? 'Finding definitions…' : 'Opening definition…'}</span>}
        {panel.error && <span role="alert">{panel.error}</span>}
        {panel.result && <span role="status">
          {rows?.length ? rows.length + (rows.length === 1 ? ' definition' : ' definitions') : 'No definitions available.'}
          {panel.result.truncated && ' Some results were omitted.'}
        </span>}
        {!!rows?.length && <div role="listbox" aria-label="Definitions">
          {rows.map((row, i) => (
            <button role="option" key={row.id} type="button" tabIndex={index === i ? 0 : -1} aria-selected={index === i}
              onFocus={() => setIndex(i)} onKeyDown={event => {
                if (guardActivation(event)) return;
                const next = event.key === 'ArrowDown' ? (i + 1) % rows.length :
                  event.key === 'ArrowUp' ? (i + rows.length - 1) % rows.length :
                    event.key === 'Home' ? 0 : event.key === 'End' ? rows.length - 1 : undefined;
                if (next === undefined) return;
                event.preventDefault();
                event.currentTarget.parentElement?.querySelectorAll<HTMLElement>('[role=option]')[next]?.focus();
              }} onClick={() => void run(row)}>
              <bdi>{row.path}</bdi> <span>Line {row.line}, column {row.column}</span>
            </button>
          ))}
        </div>}
      </div>
    ),
  };
}
