import { useEffect, useRef, useState } from 'react';
import { Search, X } from 'lucide-react';
import { focusFilterField } from '../lib/filterField';
import type { McpServerSetting } from '../contract';

interface Props {
  servers: readonly McpServerSetting[];
  loading: boolean;
  failed: boolean;
  locked: boolean;
  onToggle: (name: string, enabled: boolean) => Promise<string | null>;
  onManage: () => void;
  onDismiss: () => void;
}

/** Show only the name and status. Command arguments and URLs can contain secrets. */
export function McpPicker({ servers, loading, failed, locked, onToggle, onManage, onDismiss }: Props) {
  const input = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState('');
  const [pending, setPending] = useState<string | null>(null);
  const [error, setError] = useState(false);
  const rows = servers.filter((server) => server.name.toLowerCase().includes(query.trim().toLowerCase()));
  const blocked = locked || loading || pending !== null || failed;
  useEffect(() => { input.current?.focus(); }, []);

  async function toggle(server: McpServerSetting) {
    if (blocked) return;
    setError(false);
    setPending(server.name);
    try {
      setError((await onToggle(server.name, !server.enabled)) !== null);
    } catch {
      setError(true);
    } finally {
      setPending(null);
    }
  }

  return (
    <div className="palette-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget) onDismiss();
    }}>
      <div className="palette-panel mcp-picker" role="dialog" aria-modal="true" aria-label="MCP servers"
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          const controls = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('input,button:not(:disabled)'));
          if (event.key === 'Tab') {
            event.preventDefault();
            const i = controls.indexOf(event.target as HTMLElement);
            controls[(i + (event.shiftKey ? -1 : 1) + controls.length) % controls.length]?.focus();
          } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
            event.preventDefault();
            const switches = controls.filter((el) => el.getAttribute('role') === 'switch');
            const i = switches.indexOf(event.target as HTMLElement);
            const step = event.key === 'ArrowDown' ? 1 : -1;
            const next = i < 0 ? (step > 0 ? 0 : switches.length - 1) : i + step;
            (switches[next] ?? input.current)?.focus();
          }
        }}>
        <div className="palette-search" onMouseDown={focusFilterField}>
          <Search className="palette-search-icon" size={16} aria-hidden="true" />
          <input ref={input} className="palette-search-input" aria-label="Filter MCP servers"
            placeholder="Filter MCP servers…" value={query} onChange={(e) => setQuery(e.target.value)} />
          <button type="button" className="palette-clear" aria-label="Close MCP servers" onClick={onDismiss}>
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <div className="palette-list">
          {loading || failed || !rows.length ? (
            <div className="palette-empty" role="status">
              {loading ? 'Loading servers…' : failed ? 'Could not load servers.' :
                servers.length ? 'No matching servers.' : 'No MCP servers configured.'}
            </div>
          ) : rows.map((server) => (
            <button key={server.name} role="switch" type="button"
              className="palette-row" aria-label={server.name} aria-checked={server.enabled}
              aria-disabled={blocked || server.auth === 'pending'}
              onClick={() => { if (server.auth !== 'pending') void toggle(server); }}>
              <span className="palette-row-label">{server.name}</span>
              <span className="palette-row-meta">
                {server.name === pending ? 'Applying…' : !server.enabled ? 'Disabled' :
                  server.auth === 'pending' ? 'Signing in…' : server.connected
                    ? 'Enabled · ' + server.tool_count + (server.tool_count === 1 ? ' tool' : ' tools')
                    : 'Enabled · Disconnected'}
              </span>
            </button>
          ))}
        </div>
        <div className="mcp-picker-footer">
          <span role="status">{error ? 'Change failed. Try again in Settings.' :
            locked ? 'Finish active turns before changing servers.' : 'Changes apply to all projects.'}</span>
          <button className="button button-quiet" type="button" disabled={pending !== null}
            onClick={onManage}>MCP settings</button>
        </div>
      </div>
    </div>
  );
}
