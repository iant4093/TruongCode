import {
  useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState,
  type KeyboardEvent, type Ref, type RefObject,
} from 'react';
import { Check, ChevronDown, ChevronUp, Copy, Search, X } from 'lucide-react';
import type { ToolStepView } from '../lib/ledger';
import {
  ariaKeyshortcuts, fixedShortcutLabel, formatChord, matchesFixedFindNext, matchesFixedFindPrevious,
  resolveKeymapAction, type EffectiveKeymap,
} from '../lib/keymap';
import { stepFindIndex } from '../lib/find';
import {
  inspectorSource, indexInspector, revealInspectorHit, visibleInspectorOutput, type InspectorPane,
} from '../lib/inspectorText';

export interface InspectorFindHandle {
  focus(anchor: HTMLElement): void;
  step?: (direction: 1 | -1) => void;
}

export interface InspectorTextActions {
  scope: string;
  workspace: string;
  keymap: EffectiveKeymap;
  find: Ref<InspectorFindHandle>;
  current(tool: ToolStepView): boolean;
}

interface Props {
  actions: InspectorTextActions;
  tool: ToolStepView;
  pane: InspectorPane;
  body: RefObject<HTMLDivElement | null>;
  keys: Ref<(event: KeyboardEvent) => void>;
}

const MAX_QUERY = 256;
type Source = NonNullable<ReturnType<typeof inspectorSource>>;
type SearchState = {
  index: NonNullable<ReturnType<typeof indexInspector>>;
  query: string;
  current: number;
};

export function InspectorFind(props: Props) {
  const { actions, tool, pane } = props;
  const source = useMemo(() => inspectorSource(tool, pane, actions.workspace), [tool, pane, actions.workspace]);
  // A refresh can substitute new text without changing a tool's identifiers.
  // Retire the old index, button, pending gesture and status together.
  const [seen, setSeen] = useState({ text: source?.text, revision: 0 });
  if (seen.text !== source?.text) setSeen({ text: source?.text, revision: seen.revision + 1 });
  if (!source) return null;
  const identity = [actions.scope, tool.messageId, tool.resultId, tool.callId, tool.name,
    tool.status, tool.truncated, pane, source.copy, seen.revision];
  return <InspectorControls key={JSON.stringify(identity)} {...props} source={source} />;
}

function InspectorControls({ actions, source, tool, body, keys }: Props & { source: Source }) {
  const { isMac, bindings } = actions.keymap;
  const shortcuts = bindings.findInSession;
  const trigger = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const restore = useRef<HTMLElement | null>(null);
  const [search, setSearch] = useState<SearchState | null>(null);
  const [reply, setReply] = useState<'Copied' | 'Copy failed' | null>(null);
  const writing = useRef(false);
  const open = !!search;
  const index = search?.index;
  const query = search?.query ?? '';
  const matches = useMemo(() => index && query ? index.search(query) : null, [index, query]);
  const count = matches?.count ?? 0;
  const label = source.pane === 'diff' ? 'Find in diff lines' : 'Find in tool output';

  function current() {
    return !!body.current?.isConnected && !body.current.closest('[inert], [hidden], [aria-hidden="true"]') &&
      actions.current(tool);
  }

  useLayoutEffect(() => {
    if (open) input.current?.focus();
  }, [open]);

  useLayoutEffect(() => {
    const bar = input.current?.parentElement;
    const range = search && matches?.range(search.current);
    if (bar && range) return revealInspectorHit(range, bar);
  }, [search, matches]);

  useEffect(() => {
    if (!reply) return;
    const timer = window.setTimeout(() => setReply(null), 2000);
    return () => window.clearTimeout(timer);
  }, [reply]);

  function focus(anchor: HTMLElement) {
    if (!current() || !body.current) return;
    if (open) {
      input.current?.focus();
      input.current?.select();
      return;
    }
    const visible = indexInspector(body.current, source);
    if (!visible) return;
    restore.current = anchor;
    setSearch({ query: '', current: 0, index: visible });
  }

  function close() {
    setSearch(null);
    const target = restore.current;
    restore.current = null;
    if (current()) (target?.isConnected && !target.matches(':disabled') ? target : trigger.current)?.focus();
  }

  function step(by: 1 | -1) {
    if (current() && search && count) setSearch({ ...search, current: stepFindIndex(search.current, count, by) });
  }

  useImperativeHandle(actions.find, () => ({ focus, step: open ? step : undefined }));
  useImperativeHandle(keys, () => (event: KeyboardEvent) => {
    if (!open || event.defaultPrevented || !(event.target instanceof HTMLElement) ||
        !event.currentTarget.contains(event.target)) return;
    const editing = event.target === input.current;
    if (event.nativeEvent.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) {
      event.stopPropagation();
      return;
    }
    const plain = !event.ctrlKey && !event.metaKey && !event.altKey;
    const action = resolveKeymapAction(event, actions.keymap);
    if (action === 'findInSession') {
      if (!event.repeat) focus(event.target);
    } else if (plain && event.key === 'Escape' && !event.shiftKey) close();
    else if (matchesFixedFindNext(event, isMac)) step(1);
    else if (matchesFixedFindPrevious(event, isMac)) step(-1);
    else if (plain && (event.key === 'F3' || (editing && event.key === 'Enter'))) step(event.shiftKey ? -1 : 1);
    else if (editing) {
      event.stopPropagation();
      if (action || ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.length === 1 &&
          !/^[acvxyz]$/i.test(event.key))) event.preventDefault();
      return;
    } else return;
    event.preventDefault();
    event.stopPropagation();
  });

  // As for reviewed jobs, keep clipboard access inside this one explicit
  // gesture. Never retry a delayed denial via a hidden textarea.
  async function copy(button: HTMLButtonElement) {
    if (writing.current || !source.copy || !current() || !button.isConnected || !body.current ||
        !inspectorSource(tool, source.pane, actions.workspace)?.copy || tool.output !== source.text ||
        !visibleInspectorOutput(body.current, source.text, button)) return;
    writing.current = true;
    setReply(null);
    let copied = false;
    try {
      await navigator.clipboard.writeText(source.text);
      copied = true;
    } catch {
      // Do not surface clipboard errors or data in notifications.
    } finally {
      writing.current = false;
    }
    if (button.isConnected && current()) setReply(copied ? 'Copied' : 'Copy failed');
  }

  return <>
    <div className="inspector-text-actions">
      {source.copy && <button type="button" className="icon-button" aria-label="Copy tool output"
        title={reply ?? 'Copy tool output to clipboard'} onClick={(event) => void copy(event.currentTarget)}
        onKeyDown={(event) => { if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault(); }}>
        {reply === 'Copied' ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
      </button>}
      <button type="button" className="icon-button" ref={trigger} aria-label={label}
        title={label + (shortcuts[0] ? ' (' + formatChord(shortcuts[0], isMac) + ')' : '')}
        aria-keyshortcuts={ariaKeyshortcuts(shortcuts, isMac)} aria-expanded={open}
        onClick={(event) => open ? close() : focus(event.currentTarget)}>
        <Search size={14} aria-hidden="true" />
      </button>
    </div>
    {reply && <span className="inspector-copy-status muted" role="status">
      {reply === 'Copied' ? 'Output copied.' : 'Copy failed. Select the text to copy it manually.'}
    </span>}
    {search && <div className="find-bar inspector-find-bar" role="search" aria-label={label}>
      <input type="text" ref={input} className="find-input" aria-label={label} placeholder="Find"
        spellCheck={false} autoComplete="off" autoCapitalize="none" autoCorrect="off"
        maxLength={MAX_QUERY} value={query}
        onChange={event => setSearch({ ...search, current: 0, query: event.target.value.slice(0, MAX_QUERY) })} />
      <span className={'find-status' + (query && !count ? ' is-empty' : '')}
        role="status" aria-live="polite" aria-atomic="true">
        {search.index.partial && search.index.empty ? 'Too large to search' :
          !query ? '' : count ? (search.current + 1) + ' of ' + count : 'No matches'}
        {search.index.partial && !search.index.empty && <span title="Some lines were too large to search"> · partial</span>}
      </span>
      <span className="find-actions" onMouseDown={event => {
        if (document.activeElement === input.current) event.preventDefault();
      }}>
        <button type="button" className="find-button" aria-label="Previous match" disabled={!count}
          title={'Previous match (' + fixedShortcutLabel('findPrevious', isMac) + ' / Shift+Enter)'}
          onClick={() => step(-1)}><ChevronUp size={14} aria-hidden="true" /></button>
        <button type="button" className="find-button" aria-label="Next match" disabled={!count}
          title={'Next match (' + fixedShortcutLabel('findNext', isMac) + ' / Enter)'}
          onClick={() => step(1)}><ChevronDown size={14} aria-hidden="true" /></button>
        <button type="button" className="find-button" aria-label="Close tool find" title="Close find (Esc)"
          onClick={close}><X size={14} aria-hidden="true" /></button>
      </span>
    </div>}
  </>;
}
