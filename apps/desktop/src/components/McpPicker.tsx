import { useLayoutEffect, useRef, useState } from 'react';
import { Copy, Search, X } from 'lucide-react';
import type { McpServerSetting } from '../contract';
import { copyToClipboard } from '../lib/clipboard';
import { focusFilterField } from '../lib/filterField';
import { mcpAuthLabel, mcpOAuthSignInAvailable } from '../lib/settings';

export type McpPickerAction = 'toggle' | 'signIn' | 'retry' | 'signOut';

interface Props {
  servers: readonly McpServerSetting[];
  loading: boolean;
  failed: boolean;
  locked: boolean;
  current: () => boolean;
  onAction: (server: McpServerSetting, action: McpPickerAction) => Promise<string | null>;
  onManage: () => void;
  onDismiss: () => void;
}

// Never put host diagnostics, command lines, headers, OAuth metadata or
// endpoints in the DOM or clipboard. The same allowlist applies to both.
function safeName(name: string) {
  return /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(name) &&
    !/^(?:sk[-_]|gh[pousr]_|github_pat_|xox[baprs]-|AIza|AKIA|ASIA)/i.test(name);
}

function connection(server: McpServerSetting) {
  if (!server.enabled) return 'Disabled';
  const auth = mcpAuthLabel(server.auth);
  if (auth && server.auth !== 'authorized') return auth;
  if (!server.connected) return 'Enabled · Disconnected';
  const count = server.tool_count;
  return Number.isSafeInteger(count) && count >= 0
    ? 'Enabled · ' + count + (count === 1 ? ' tool' : ' tools')
    : 'Enabled · Connected';
}

function statusText(server: McpServerSetting) {
  const transport = server.transport === 'http' ? 'HTTP' : server.transport === 'stdio' ? 'stdio' : '';
  return ['MCP server ' + server.name, transport, connection(server),
    server.auth === 'authorized' ? 'Authorized' : ''].filter(Boolean).join(' · ');
}

export function McpPicker({ servers, loading, failed, locked, current, onAction, onManage, onDismiss }: Props) {
  const dialog = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const lastControl = useRef<{ control: HTMLElement; name?: string } | null>(null);
  const inFlight = useRef(false);
  const [query, setQuery] = useState('');
  const [pending, setPending] = useState<McpServerSetting | null>(null);
  const [review, setReview] = useState<McpServerSetting | null>(null);
  const [notice, setNotice] = useState('');
  const names = new Map<string, number>();
  for (const { name } of servers) names.set(name, (names.get(name) ?? 0) + 1);
  const rows = servers.filter((server) => safeName(server.name)
    ? server.name.toLowerCase().includes(query.trim().toLowerCase()) : !query.trim());
  const blocked = locked || loading || pending !== null || failed;
  const signingIn = servers.some((server) => server.auth === 'pending');
  const confirmedRow = !blocked && !signingIn && review && rows.includes(review) ? review : null;

  useLayoutEffect(() => { input.current?.focus(); }, []);
  useLayoutEffect(() => {
    if (review && !confirmedRow) setReview(null);
    if (confirmedRow) cancel.current?.focus();
  }, [confirmedRow, review]);
  useLayoutEffect(() => {
    // An auth event can replace the focused action or remove its whole row.
    // Keep the filter and its caret intact; don't steal another dialog's focus.
    const previous = lastControl.current;
    if (!previous || previous.control.isConnected || document.activeElement !== document.body || document.hidden) return;
    const fallback = Array.from(dialog.current?.querySelectorAll<HTMLElement>('[role=switch]') ?? [])
      .find(el => el.getAttribute('aria-label') === previous.name);
    (fallback ?? input.current)?.focus();
  });

  function valid(server: McpServerSetting) {
    return !blocked && !document.hidden && !!dialog.current?.isConnected && current() &&
      safeName(server.name) && rows.includes(server) && names.get(server.name) === 1;
  }

  async function perform(server: McpServerSetting, action: McpPickerAction | 'copy', button: HTMLButtonElement) {
    if (inFlight.current || !valid(server) || !button.isConnected ||
        (confirmedRow && (action !== 'signOut' || server !== confirmedRow)) ||
        (signingIn && action !== 'copy')) return;
    if (action === 'signOut' && !confirmedRow) {
      setNotice('');
      setReview(server);
      return;
    }
    inFlight.current = true;
    setNotice('');
    try {
      if (action === 'copy') {
        button.focus({ preventScroll: true });
        const live = (fallback?: HTMLTextAreaElement) => valid(server) && button.isConnected &&
          document.activeElement === (fallback ?? button);
        const copied = await copyToClipboard(statusText(server), live, button);
        if (live()) setNotice(copied ? 'Server status copied.' : 'Could not copy server status.');
      } else {
        setPending(server);
        setReview(null);
        const error = await onAction(server, action);
        if (error !== null && dialog.current?.isConnected) setNotice(error === 'changed'
          ? 'The server changed. Review it and try again.' : 'Change failed. Review this server in Settings.');
      }
    } catch {
      if (dialog.current?.isConnected) setNotice('Could not complete the action.');
    } finally {
      inFlight.current = false;
      setPending(null);
    }
  }

  return (
    <div className="palette-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget) onDismiss();
    }}>
      <div className="palette-panel mcp-picker" ref={dialog} role="dialog" aria-modal="true" aria-label="MCP servers"
        onFocus={(event) => {
          const name = event.target.closest<HTMLElement>('.mcp-picker-row')?.dataset.server;
          lastControl.current = { control: event.target, name };
        }}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing || event.keyCode === 229) return;
          const target = event.target as HTMLElement;
          const modified = event.ctrlKey || event.metaKey || event.altKey;
          if ((event.key === 'Enter' || event.key === ' ') && target.tagName === 'BUTTON' &&
              (event.repeat || modified || event.shiftKey)) event.preventDefault();
          if (modified) return;
          const controls = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('input,button:not(:disabled)'));
          if (event.key === 'Escape' && confirmedRow) {
            event.preventDefault();
            if (!event.repeat) setReview(null);
          } else if (event.key === 'Tab') {
            event.preventDefault();
            const choices = confirmedRow ? controls.filter(el => el.closest('.mcp-picker-confirm')) : controls;
            const i = choices.indexOf(target);
            choices[(i + (event.shiftKey ? -1 : 1) + choices.length) % choices.length]?.focus();
          } else if (!event.shiftKey && !confirmedRow && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
            event.preventDefault();
            const switches = controls.filter((el) => el.getAttribute('role') === 'switch');
            const i = switches.findIndex(el => el.closest('.mcp-picker-row')?.contains(target));
            const step = event.key === 'ArrowDown' ? 1 : -1;
            const next = i < 0 ? (step > 0 ? 0 : switches.length - 1) : i + step;
            (switches[next] ?? input.current)?.focus();
          }
        }}>
        <div className="palette-search" onMouseDown={focusFilterField}>
          <Search className="palette-search-icon" size={16} aria-hidden="true" />
          <input ref={input} className="palette-search-input" aria-label="Filter MCP servers"
            placeholder="Filter MCP servers…" value={query} onChange={(event) => {
              setQuery(event.target.value);
              setReview(null);
              setNotice('');
            }} />
          <button type="button" className="palette-clear" aria-label="Close MCP servers" onClick={onDismiss}>
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <div className="palette-list" aria-busy={loading}>
          {(!servers.length && loading) || failed || !rows.length ? (
            <div className="palette-empty" role="status">
              {loading ? 'Loading servers…' : failed ? 'Could not load servers.' :
                servers.length ? 'No matching servers.' : 'No MCP servers configured.'}
            </div>
          ) : rows.map((server, index) => {
            const name = server.name;
            if (!safeName(name) || names.get(name) !== 1) {
              return <div key={'invalid:' + index} className="palette-row">Check this server name in Settings.</div>;
            }
            const disabled = blocked || signingIn || !!confirmedRow;
            const remote = server.transport === 'http';
            const available = remote && mcpOAuthSignInAvailable(server);
            const signIn = available && server.auth === 'needs_auth';
            const reconnect = available && server.auth === 'authorized' && !server.connected;
            const retry = available && server.auth === 'error';
            const label = signIn ? 'Sign in' : reconnect ? 'Reconnect' : 'Retry';
            return (
              <div key={name} className="mcp-picker-row" data-server={name}>
                <button role="switch" type="button"
                  className="palette-row" aria-label={name} aria-checked={server.enabled}
                  aria-disabled={disabled} title={name}
                  onClick={e => void perform(server, 'toggle', e.currentTarget)}>
                  <span className="palette-row-label">{name}</span>
                  <span className="palette-row-meta">
                    {pending === server ? 'Applying…' : connection(server)}
                  </span>
                </button>
                {confirmedRow === server ? (
                  <div key="confirm" className="mcp-picker-confirm" role="group" aria-label={'Confirm sign out of ' + name}>
                    <span>Sign out of <strong>{name}</strong> and remove its saved credentials for all projects?</span>
                    <button ref={cancel} className="button button-quiet" type="button" onClick={() => setReview(null)}>
                      Cancel
                    </button>
                    <button className="button button-danger" type="button" aria-label={'Confirm sign out of ' + name}
                      onClick={e => void perform(server, 'signOut', e.currentTarget)}>Sign out</button>
                  </div>
                ) : (
                  <div key={'actions:' + server.auth + ':' + server.connected} className="mcp-picker-actions">
                    {(signIn || retry || reconnect) && (
                      <button className="button button-quiet" type="button" aria-disabled={disabled}
                        title={signIn ? 'Sign in through your browser' : 'Retry the connection. Your browser may open.'}
                        aria-label={label + ' · ' + name}
                        onClick={e => void perform(server, signIn ? 'signIn' : 'retry', e.currentTarget)}>
                        {label}
                      </button>
                    )}
                    {remote && server.auth === 'authorized' && (
                      <button className="button button-quiet" type="button" aria-disabled={disabled}
                        aria-label={'Sign out of ' + name}
                        onClick={e => void perform(server, 'signOut', e.currentTarget)}>Sign out</button>
                    )}
                    <button className="button button-quiet" type="button" aria-disabled={blocked || !!confirmedRow}
                      aria-label={'Copy status for ' + name} title="Copy status without connection details"
                      onClick={e => void perform(server, 'copy', e.currentTarget)}><Copy size={13} aria-hidden="true" /></button>
                  </div>
                )}
              </div>
            );
          })}
        </div>
        <div className="mcp-picker-footer">
          <span role="status">{notice || (locked ? 'Finish active turns before changing servers.' :
            signingIn ? 'Finish signing in through your browser.' : loading ? 'Refreshing servers…' :
              'Changes apply to all projects.')}</span>
          <button className="button button-quiet" type="button" disabled={pending !== null || !!confirmedRow}
            onClick={onManage}>MCP settings</button>
        </div>
      </div>
    </div>
  );
}
