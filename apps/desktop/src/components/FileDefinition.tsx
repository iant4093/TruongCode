import { useId, useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { LocateFixed, X } from 'lucide-react';
import {
  cancelWorkspaceFileSymbols, openWorkspaceDefinition, workspaceFileDefinitions,
  type DefinitionLocation, type FileDefinitions, type FileSearchRequest, type OpenedDefinition,
  type PermissionRequest, type workspaceFileLocations,
} from '../contract';
import {
  definitionApproval, definitionPath, definitionPoint, definitionRows, lookupKinds, lookupNames, selectedPoint,
  verifiedDefinition, type LookupKind,
} from '../lib/fileDefinition';
import { definitionError } from '../lib/fileOutline';
import { splitFileLines } from '../lib/files';
import { searchConsumerId } from '../lib/searchConsumer';
import { guardSymbolActivation, keepSymbolFocus, plainSymbolClick } from '../lib/symbolActivation';
import { getContextMenuRequest } from './ContextMenu';
import { intactLookup, type LookupOwner } from './FileOutline';

type Panel = {
  owner: LookupOwner;
  kind: LookupKind;
  findLocations?: typeof workspaceFileLocations;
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

/** An explicit lookup, never triggered by selecting text or opening a tab.
 * The host rechecks the user's chosen result before sending any file text. */
export function useFileDefinition({
  owner, viewer, current, permission, suspended, onOpen, findLocations,
}: {
  owner: LookupOwner | null;
  viewer: RefObject<HTMLDivElement | null>;
  current: () => boolean;
  permission?: PermissionRequest | null;
  suspended: boolean;
  onOpen: (opened: OpenedDefinition, origin: { line: number; column: number }) => void;
  findLocations?: typeof workspaceFileLocations;
}) {
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const region = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const find = useRef<HTMLButtonElement>(null);
  const dismiss = useRef<HTMLButtonElement>(null);
  const consumers = useRef({ find: '', open: '' });
  const sequence = useRef(0);
  const pending = useRef<FileSearchRequest | null>(null);
  const [panel, setPanel] = useState<Panel | null>(null);
  const [completion, setCompletion] = useState<Completion | null>(null);
  const [index, setIndex] = useState(0);
  const eligible = useMemo(() => !!owner && definitionPath(owner.workspace, owner.path), [owner]);
  const open = eligible && !!owner && panel?.owner === owner && panel.findLocations === findLocations && intactLookup(owner);
  const active = open && !suspended;
  const point = open && definitionPoint(panel.lines, panel.value);
  const rows = panel?.result?.locations;
  const names = lookupNames(panel?.kind ?? 'definition');

  function available() {
    const button = trigger.current;
    return eligible && !!owner && !suspended && !document.hidden && intactLookup(owner) && current() &&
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
        definitionApproval(permission, owner.session, owner.workspace, owner.path, panel.kind)) return;
    if (!open || !available() || !panel.current()) return close(false);
    if (!completion || pending.current !== completion.request) return;
    pending.current = null;
    setCompletion(null);
    if ('opened' in completion) {
      close(false);
      if (point && document.hasFocus()) onOpen(completion.opened, point);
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
    if (!document.activeElement?.closest('.file-lookup-kinds') &&
        (document.activeElement === document.body || document.activeElement === trigger.current ||
          container?.contains(document.activeElement))) {
      target?.focus({ preventScroll: true });
      if (target && container && container.scrollHeight > container.clientHeight) {
        target.scrollIntoView({ block: 'nearest' });
      }
    }
    const outside = (event: Event) => {
      if (!(event.target instanceof Node) || container?.contains(event.target) ||
          trigger.current?.contains(event.target)) return;
      // App-owned modals are handled by the owner and approval checks.
      if (viewer.current?.contains(event.target)) close(false);
    };
    const leave = () => close(false);
    const visibility = () => { if (document.hidden) leave(); };
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('focusin', outside, true);
    document.addEventListener('visibilitychange', visibility);
    window.addEventListener('blur', leave);
    return () => {
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('focusin', outside, true);
      document.removeEventListener('visibilitychange', visibility);
      window.removeEventListener('blur', leave);
    };
  }, [active, panel?.busy, panel?.result]);

  function toggle(kind: LookupKind = 'definition') {
    if (open) return close(true);
    if (!owner || !viewer.current || !available() || (kind !== 'definition' && !findLocations)) return;
    const lines = splitFileLines(owner.content);
    const value = selectedPoint(viewer.current, lines);
    trigger.current?.focus({ preventScroll: true });
    setPanel({ owner, current, lines, value, kind, findLocations });
  }
  function choose(kind: LookupKind) {
    if (!active || !findLocations || !available() || !panel.current()) return;
    region.current?.querySelector<HTMLElement>('[data-lookup-kind="' + kind + '"]')?.focus({ preventScroll: true });
    if (kind === panel.kind) return;
    // Result IDs are granted for one lookup. A mode change keeps the
    // exact source point but cannot inherit the previous search or grant.
    cancel();
    setCompletion(null);
    setIndex(0);
    setPanel({ ...panel, kind, busy: undefined, result: undefined, error: undefined });
  }
  async function run(row?: DefinitionLocation) {
    if (!active || !available() || !document.hasFocus() || !panel.current() || panel.busy || pending.current ||
        !point || input.current?.value !== panel.value || (row && !rows?.includes(row)) ||
        (panel.kind !== 'definition' && !findLocations)) return;
    const action = row ? 'open' : 'find';
    let request: FileSearchRequest;
    try {
      consumers.current[action] ||= searchConsumerId();
      request = { consumer: consumers.current[action], sequence: ++sequence.current };
    } catch {
      setPanel({ ...panel, error: definitionError(null, panel.kind), result: undefined });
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
        const reply = panel.kind === 'definition'
          ? await workspaceFileDefinitions(ticket, path, workspace, point.line, point.column, request)
          : await findLocations?.(ticket, path, workspace, { kind: panel.kind, ...point }, request);
        if (pending.current !== request) return;
        const result = reply && definitionRows(reply, workspace, path, panel.lines);
        if (!result) throw new Error();
        setCompletion({ request, result });
      }
    } catch (reason) {
      if (pending.current === request) setCompletion({ request, error: definitionError(reason, panel.kind) });
    }
  }

  return {
    handleKey(event: KeyboardEvent) {
      // WebKit can skip buttons in sequential focus navigation. Bridge
      // only this pair so the next Tab still leaves the controls normally.
      if (event.key === 'Tab' && active && point && !panel.busy && !pending.current &&
          !event.metaKey && !event.ctrlKey && !event.altKey && !event.getModifierState('AltGraph') &&
          available() && document.hasFocus() && panel.current()) {
        const from = event.shiftKey ? find.current : input.current;
        const to = event.shiftKey ? input.current : find.current;
        if (from && from === event.target && from === document.activeElement && to?.isConnected &&
            !to.disabled && to.tabIndex >= 0 && !to.closest('[hidden],[inert],[aria-hidden="true"]')) {
          to.focus();
          if (document.activeElement === to) {
            event.preventDefault();
            event.stopPropagation();
            return true;
          }
        }
      }
      if (open && event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) close(true);
        return true;
      }
      if (event.key !== 'F12' || event.metaKey || event.altKey || (event.ctrlKey && event.shiftKey) ||
          (!findLocations && (event.ctrlKey || event.shiftKey)) || event.getModifierState('AltGraph') ||
          event.defaultPrevented || event.isComposing || event.keyCode === 229 || !available()) return false;
      const source = viewer.current?.querySelector('.file-viewer-code');
      const focus = document.activeElement;
      if (event.target instanceof Element && event.target !== focus) return false;
      if (!source || !focus || !(source.contains(focus) ||
          (focus === document.body && source.contains(document.getSelection()?.anchorNode ?? null)))) return false;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) toggle(event.ctrlKey ? 'implementation' : event.shiftKey ? 'references' : 'definition');
      return true;
    },
    button: eligible && (
      <button type="button" className="icon-button file-definition-toggle" ref={trigger}
        aria-label="Go to definition" disabled={suspended}
        aria-description={findLocations ? 'Also find implementations and references.' : undefined}
        title={findLocations ? 'Go to definition (F12), implementations (Ctrl+F12) or references (Shift+F12)' : 'Go to definition (F12)'}
        aria-keyshortcuts={findLocations ? 'F12 Control+F12 Shift+F12' : 'F12'}
        aria-expanded={open} aria-controls={open ? id : undefined}
        onMouseDown={event => { if (!event.button) event.preventDefault(); }}
        onClick={() => toggle()}>
        <LocateFixed size={14} aria-hidden="true" />
      </button>
    ),
    panel: active && (
      <div className="file-outline file-definition" role="region" ref={region} id={id}
        aria-label={findLocations ? 'Find symbol locations' : 'Go to definition'}>
        <div className="file-outline-head">
          {findLocations && <div className="segmented-control file-lookup-kinds" role="group" aria-label="Lookup type">
            {lookupKinds.map(({ kind, name, shortcut, keys }, position) => (
              <button key={kind} className="button" type="button" data-lookup-kind={kind} aria-label={name}
                title={name + ' (' + shortcut + ')'} aria-keyshortcuts={keys}
                aria-pressed={panel.kind === kind} tabIndex={panel.kind === kind ? 0 : -1}
                onClick={() => choose(kind)} onKeyDown={event => {
                  if (guardSymbolActivation(event)) return;
                  const n = lookupKinds.length;
                  const next = event.key === 'ArrowRight' ? (position + 1) % n :
                    event.key === 'ArrowLeft' ? (position + n - 1) % n :
                      event.key === 'Home' ? 0 : event.key === 'End' ? n - 1 : undefined;
                  if (next === undefined) return;
                  event.preventDefault();
                  choose(lookupKinds[next].kind);
                }}>{name}<kbd aria-hidden="true">{shortcut}</kbd></button>
            ))}
          </div>}
          <label htmlFor={id + '-point'} className={findLocations ? 'sr-only' : undefined}>Line and column</label>
          <button type="button" className="icon-button" ref={dismiss}
            aria-label={findLocations ? 'Close symbol lookup' : 'Close definition lookup'} onClick={() => close(true)}>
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
          <button type="button" ref={find} className="button button-primary" disabled={!point || !!panel.busy}
            onKeyDown={guardSymbolActivation} onMouseDown={keepSymbolFocus}
            onClick={event => { if (plainSymbolClick(event)) void run(); }}>
            Find {names.plural}
          </button>
        </div>
        <span id={id + '-hint'} className={rows?.length ? 'sr-only' : undefined}>
          Select a name in Source or enter a one-based line and UTF-16 column. Finding {names.plural} sends
          this source to its configured local language server and may ask to read other project files.
        </span>
        {!!panel.value && !point && <span role="status">Choose a character in this file, for example 12:5.</span>}
        {panel.busy && <span role="status">{panel.busy === 'find'
          ? 'Finding ' + names.plural + '…' : 'Opening ' + names.singular + '…'}</span>}
        {panel.error && <span role="alert">{panel.error}</span>}
        {panel.result && <span role="status">
          {rows?.length ? rows.length + ' ' + (rows.length === 1 ? names.singular : names.plural) + '.'
            : 'No ' + names.plural + ' available.'}
          {panel.result.truncated && ' Some results were omitted.'}
        </span>}
        {!!rows?.length && <div role="listbox" aria-label={names.title}>
          {rows.map((row, i) => (
            <button role="option" key={row.id} type="button" tabIndex={index === i ? 0 : -1} aria-selected={index === i}
              onFocus={() => setIndex(i)} onKeyDown={event => {
                if (guardSymbolActivation(event)) return;
                const next = event.key === 'ArrowDown' ? (i + 1) % rows.length :
                  event.key === 'ArrowUp' ? (i + rows.length - 1) % rows.length :
                    event.key === 'Home' ? 0 : event.key === 'End' ? rows.length - 1 : undefined;
                if (next === undefined) return;
                event.preventDefault();
                event.currentTarget.parentElement?.querySelectorAll<HTMLElement>('[role=option]')[next]?.focus();
              }} onClick={event => { if (plainSymbolClick(event)) void run(row); }}>
              <bdi>{row.path}</bdi> <span>Line {row.line}, column {row.column}</span>
            </button>
          ))}
        </div>}
      </div>
    ),
  };
}
