import { ArrowLeft, GitBranch, RefreshCw } from 'lucide-react';
import { useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import type { WorktreeInfo } from '../contract';
import { focusFilterField } from '../lib/filterField';
import type { EffectiveKeymap } from '../lib/keymap';
import { optionInView } from '../lib/optionVisibility';
import { paletteMove } from '../lib/palette';
import { matchingWorktrees, paletteWorktrees, type CheckoutResult, type PaletteCheckouts } from '../lib/paletteWorktrees';
import { worktreeBadges, worktreeBranchLabel } from '../lib/worktrees';

const listId = 'palette-worktrees';
const available = (row: WorktreeInfo) => !row.is_current && !row.prunable;
const lost = 'Project changed or unavailable. Go back and choose the current project.';

export function PaletteWorktrees({ workspace, access, initial, mac, keymap, back, dismiss }: {
  workspace: string;
  access?: PaletteCheckouts;
  initial: Promise<CheckoutResult>;
  mac: boolean;
  keymap?: EffectiveKeymap;
  back: (backspace: boolean) => void;
  dismiss: () => void;
}) {
  const input = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState('');
  const [result, setResult] = useState<CheckoutResult>();
  const [active, select] = useState<WorktreeInfo>();
  const [checking, setChecking] = useState(false);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const epoch = useRef(0);
  const running = useRef(false);
  const composing = useRef(false);
  const data = access && result && 'data' in result ? result.data : undefined;
  const error = !access ? lost : result && 'error' in result ? result.error : null;
  const rows = matchingWorktrees(data?.rows ?? [], query);
  const choices = rows.filter(available);
  const id = (row: WorktreeInfo) => listId + '-' + rows.indexOf(row);
  const visible = (row: WorktreeInfo, selected = false) => optionInView(document.getElementById(id(row)), selected);
  const selected = active && choices.includes(active) ? active : undefined;

  function current() {
    const field = input.current;
    return !!field?.isConnected && !document.hidden && !field.closest('[hidden],[inert],[aria-hidden="true"]');
  }

  function load(request: Promise<CheckoutResult>) {
    const ticket = ++epoch.current;
    select(undefined);
    setResult(undefined);
    running.current = true;
    void request.then(value => {
      if (ticket !== epoch.current) return;
      running.current = false;
      setResult(current() ? value : { error: lost });
    });
  }

  const enabled = !!access;
  useLayoutEffect(() => {
    input.current?.focus();
    function retire(message: string) {
      ++epoch.current;
      running.current = false;
      setQuery('');
      select(undefined);
      setChecking(false);
      setResult({ error: message });
    }
    function hidden() {
      if (document.hidden) retire('Worktrees hidden. Refresh to choose a checkout.');
    }
    // The request starts only on the user's action. Never re-use its
    // result when a once-blocked project becomes available again.
    if (!enabled) retire(lost);
    else if (!epoch.current || running.current) load(initial);
    document.addEventListener('visibilitychange', hidden);
    return () => {
      ++epoch.current;
      document.removeEventListener('visibilitychange', hidden);
    };
  }, [initial, enabled]);

  useLayoutEffect(() => {
    if (selected) document.getElementById(id(selected))?.scrollIntoView({ block: 'nearest' });
  }, [selected]);

  function leave(backspace = false) {
    ++epoch.current;
    back(backspace);
  }

  async function open(row: WorktreeInfo) {
    const field = input.current;
    if (!field || !access || !data || composing.current || running.current || !current() ||
        field.value !== query || !choices.includes(row) || !visible(row)) return;
    field.focus();
    const ticket = ++epoch.current;
    running.current = true;
    select(row);
    setChecking(true);
    const verified = await paletteWorktrees(workspace, access.list, { data, row });
    if (ticket !== epoch.current) return;
    if ('data' in verified && current() && field === document.activeElement &&
        field.value === query && visible(row, true) && data.reviewId && access.open(row.path, data.reviewId)) return;
    running.current = false;
    setChecking(false);
    select(undefined);
    setResult('error' in verified ? verified : { error: 'Open cancelled. Refresh to choose a checkout.' });
  }

  function keys(event: KeyboardEvent<HTMLDivElement>) {
    if (event.defaultPrevented) return;
    if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) {
      event.stopPropagation();
      return;
    }
    const plain = !event.ctrlKey && !event.altKey && !event.metaKey && !event.getModifierState('AltGraph');
    const field = event.target === input.current;
    if (plain && !event.shiftKey && (event.key === 'Escape' || (field && event.key === 'Backspace' && !query))) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) leave(event.key === 'Backspace');
    } else if (plain && event.key === 'Tab') {
      event.preventDefault();
      const controls = [...event.currentTarget.querySelectorAll<HTMLElement>('button:enabled,input')];
      const index = controls.indexOf(document.activeElement as HTMLElement);
      controls[(index + controls.length + (event.shiftKey ? -1 : 1)) % controls.length]?.focus();
    } else if (event.key === 'Enter') {
      if (field || event.repeat || !plain || event.shiftKey) event.preventDefault();
      if (field && plain && !event.shiftKey && !event.repeat && selected && visible(selected, true)) void open(selected);
    } else if (field && choices.length && !checking) {
      const move = paletteMove(event, mac, keymap, input.current);
      if (!move || move.endsWith('-section')) return;
      event.preventDefault();
      event.stopPropagation();
      const ascending = move === 'next' || move === 'first';
      const order = ascending ? choices : choices.slice().reverse();
      if (move === 'first' || move === 'last') select(order[0]);
      else if (selected && visible(selected, true)) select(order[(order.indexOf(selected) + 1) % order.length]);
      else select(order.find(row => visible(row)) ?? order[0]);
    }
  }

  const status = error ?? (!data ? 'Loading worktrees…' : checking ? 'Verifying checkout…' :
    !rows.length ? 'No matching worktrees.' : !choices.length ? 'No other available checkouts.' : '');
  return (
    <div className="palette-backdrop" onMouseDown={event => {
      if (event.target === event.currentTarget) { ++epoch.current; dismiss(); }
    }}>
      <div className="palette-panel palette-worktrees" role="dialog" aria-modal="true"
        aria-label="Worktrees" onKeyDown={keys}>
        <div className="palette-search" onMouseDown={focusFilterField}>
          <button type="button" className="palette-project-action" aria-label="Back to projects"
            title="Back to projects (Esc)" onMouseDown={e => e.preventDefault()} onClick={() => leave()}>
            <ArrowLeft size={15} aria-hidden="true" /> Back
          </button>
          <input ref={input} className="palette-search-input" type="text" role="combobox" aria-expanded="true"
            aria-controls={listId} aria-autocomplete="list" aria-activedescendant={selected && id(selected)}
            placeholder="Find a branch, folder or commit" aria-label="Search worktrees"
            aria-description="Use the arrows to choose a checkout and Enter to open it. Escape returns to projects."
            autoComplete="off" spellCheck={false} value={query} readOnly={checking || !access}
            onCompositionStart={() => { composing.current = true; }}
            onCompositionEnd={() => { composing.current = false; }}
            onChange={event => {
              setQuery(event.currentTarget.value);
              select(undefined);
              document.getElementById(listId)?.scrollTo?.(0, 0);
            }} />
          {access && <button type="button" className="palette-project-action" aria-label="Refresh worktrees"
            title="Refresh worktrees" disabled={!result || checking}
            onMouseDown={e => e.preventDefault()} onClick={() => {
              if (!current() || running.current || composing.current) return;
              input.current?.focus();
              load(paletteWorktrees(workspace, access.list));
            }}><RefreshCw size={14} aria-hidden="true" /></button>}
        </div>
        {access && <div className="palette-project-path" title={workspace}>Worktrees · {workspace}</div>}
        <div id={listId} className="palette-list" role="listbox" aria-label="Worktrees" aria-busy={!result || checking}
          onWheelCapture={e => { pointer.current = { x: e.clientX, y: e.clientY }; }}
          onScroll={() => { if (selected && !visible(selected, true)) select(undefined); }}>
          {rows.map(row => {
            const branch = worktreeBranchLabel(row) + (row.detached && row.head ? ' · ' + row.head.slice(0, 9) : '');
            const badges = worktreeBadges(row).join(' · ');
            const label = [branch, row.path, badges].filter(Boolean).join(' · ');
            return <div key={row.path} id={id(row)} role="option" title={label} aria-label={label}
              aria-selected={row === selected} aria-disabled={!available(row)}
              className={'palette-row' + (row === selected ? ' is-active' : !available(row) ? ' is-disabled' : '')}
              onMouseDown={event => event.preventDefault()}
              onMouseMove={({ clientX: x, clientY: y }) => {
                if (pointer.current?.x === x && pointer.current.y === y) return;
                pointer.current = { x, y };
                if (!running.current && available(row)) select(row);
              }}
              onClick={e => {
                if (e.button === 0 && e.detail <= 1 && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey) void open(row);
              }}>
              <GitBranch size={14} aria-hidden="true" />
              <span className="palette-worktree-info">
                <span className="palette-row-label">{branch}</span>
                <span className="palette-worktree-path">{row.path}</span>
              </span>
              {!!badges && <span className="palette-row-meta">{badges}</span>}
            </div>;
          })}
        </div>
        <div className="palette-footer palette-steps" role="status">
          {status || <><span>↑↓ Choose</span><span>↵ Open checkout</span><span>Esc Back</span></>}
        </div>
      </div>
    </div>
  );
}
