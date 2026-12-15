// Settings depth panels (T6.3): global Permissions editor (7 actions, Allow /
// Ask / Deny), read-only global MCP server list and the keyboard-shortcuts
// reference. They sit inside the tabbed SettingsView and keep the template's
// clean Codex Dark card language.
import { useEffect, useRef, useState } from 'react';
import { Check, Copy, Keyboard, Plug, RefreshCw } from 'lucide-react';
import type { McpServerSetting, PermissionEffect, SettingsOverview } from '../contract';
import { copyToClipboard } from '../lib/clipboard';
import {
  PERMISSION_ACTION_META,
  PERMISSION_EFFECT_META,
  mcpTransportLabel,
  permissionEffectMeta,
  permissionPatternNote,
  shortcutGroups,
} from '../lib/settings';
import type { ShellPhase } from './Sidebar';
import { Badge, SectionTitle, Spinner } from './ui';

function ConfigPathRow({ path }: { path: string }) {
  const [copied, setCopied] = useState(false);
  const timer = useRef<number | null>(null);
  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    },
    [],
  );
  async function copy() {
    const ok = await copyToClipboard(path);
    if (!ok) return;
    setCopied(true);
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setCopied(false), 1800);
  }
  return (
    <div className="settings-config-row">
      <div className="settings-config-copy">
        <div className="settings-card-title">Global config file</div>
        <div className="settings-config-path mono" title={path}>
          {path}
        </div>
      </div>
      <button
        type="button"
        className="button settings-copy-path"
        onClick={() => void copy()}
        aria-label="Copy config path"
        title="Copy the global config path"
      >
        {copied ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
        <span aria-live="polite">{copied ? 'Copied' : 'Copy path'}</span>
      </button>
    </div>
  );
}

function RetryRow({ error, onRetry }: { error: string; onRetry: () => void }) {
  return (
    <div className="error-banner settings-error-row" role="alert">
      <span>{error}</span>
      <button type="button" className="button button-quiet settings-retry" onClick={onRetry}>
        <RefreshCw size={13} aria-hidden="true" />
        Retry
      </button>
    </div>
  );
}

function UnavailablePanel({ phase }: { phase: ShellPhase }) {
  return (
    <div className="card settings-unavailable">
      <div className="card-body stack-sm">
        <div className="settings-card-title">
          {phase === 'loading' ? 'The runtime is starting…' : 'Connect a provider first'}
        </div>
        <p className="muted settings-card-description">
          {phase === 'loading'
            ? 'This page becomes available as soon as the local runtime is ready.'
            : 'Finish guided setup to load the permission engine and configuration.'}
        </p>
      </div>
    </div>
  );
}

export function PermissionsPanel({
  phase,
  busy,
  locked,
  overview,
  loading,
  error,
  pendingAction,
  actionError,
  onRetry,
  onSetPermission,
}: {
  phase: ShellPhase;
  /** True while a turn is running; permission changes are refused then. */
  busy: boolean;
  /** True while an update install is in flight. */
  locked: boolean;
  overview: SettingsOverview | null;
  loading: boolean;
  error: string | null;
  pendingAction: string | null;
  actionError: string | null;
  onRetry: () => void;
  onSetPermission: (action: string, effect: PermissionEffect) => void;
}) {
  const rows = overview?.permissions ?? [];
  const disabled = busy || locked || pendingAction !== null;

  return (
    <section aria-labelledby="settings-permissions-title">
      <SectionTitle>
        <span id="settings-permissions-title">Permissions</span>
      </SectionTitle>
      <p className="settings-panel-intro">
        Choose what TruongCode may do without asking. Changes save to the global config and apply
        to the active workspace immediately — no restart, and your session and transcript stay
        intact.
      </p>
      <div className="settings-permission-legend" aria-label="Permission effect legend">
        {PERMISSION_EFFECT_META.map((meta) => (
          <span key={meta.effect} className={`settings-permission-legend-item is-${meta.effect}`}>
            <span className="settings-permission-legend-dot" aria-hidden="true" />
            <strong>{meta.label}</strong>
            <span className="muted">— {meta.hint}</span>
          </span>
        ))}
      </div>
      <p className="settings-note">
        Project <code>opencode.toml</code> can only narrow these rules (it can add Ask/Deny
        restrictions, never wider access); MCP servers are global-only. Global <strong>Deny</strong>{' '}
        rules are absolute. Changing an action replaces that action&rsquo;s existing global rules
        (including pattern rules) with a single rule.
      </p>

      {phase !== 'ready' ? (
        <UnavailablePanel phase={phase} />
      ) : loading && overview === null ? (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading permissions…</span>
        </div>
      ) : error !== null && overview === null ? (
        <RetryRow error={`Could not load permissions: ${error}`} onRetry={onRetry} />
      ) : overview === null ? (
        <RetryRow error="Permissions are not available yet." onRetry={onRetry} />
      ) : (
        <>
          <ConfigPathRow path={overview.config_path} />
          {error !== null && (
            <RetryRow error={`Could not refresh permissions: ${error}`} onRetry={onRetry} />
          )}
          {actionError !== null && (
            <div className="error-banner settings-error-row" role="alert">
              <span>{actionError}</span>
            </div>
          )}
          {busy && (
            <p className="settings-busy-note" role="status">
              <Spinner size={13} />
              A turn is running — stop it or wait for it to finish before changing permissions.
            </p>
          )}
          {locked && (
            <p className="settings-busy-note" role="status">
              <Spinner size={13} />
              An update is installing — permissions are locked until it finishes.
            </p>
          )}
          <div className="card settings-permission-card">
            <div className="settings-permission-list">
              {PERMISSION_ACTION_META.map((meta) => {
                const setting = rows.find((row) => row.action === meta.action);
                const current = (setting?.effect ?? 'ask') as PermissionEffect;
                const currentMeta = permissionEffectMeta(current);
                const patternNote = setting ? permissionPatternNote(setting) : null;
                const pending = pendingAction === meta.action;
                const rowDisabled = disabled || rows.length === 0;
                return (
                  <div
                    key={meta.action}
                    className={`settings-permission-row${pending ? ' is-pending' : ''}`}
                    aria-busy={pending || undefined}
                    data-action={meta.action}
                  >
                    <div className="settings-permission-copy">
                      <div className="settings-settings-permission-label-row">
                        <span className="settings-permission-label">{meta.label}</span>
                        <code className="settings-permission-key">{meta.action}</code>
                        <span className="settings-permission-current" title={currentMeta.hint}>
                          {currentMeta.label} — {currentMeta.hint}
                        </span>
                      </div>
                      <div className="muted settings-permission-description">{meta.description}</div>
                      {patternNote !== null && (
                        <div className="settings-permission-pattern-note">{patternNote}</div>
                      )}
                    </div>
                    <div
                      className={`settings-settings-permission-choices is-${current}`}
                      role="radiogroup"
                      aria-label={`${meta.label} permission`}
                      aria-busy={pending || undefined}
                    >
                      {PERMISSION_EFFECT_META.map((option) => {
                        const selected = current === option.effect;
                        return (
                          <button
                            key={option.effect}
                            type="button"
                            role="radio"
                            aria-checked={selected}
                            aria-label={`${option.label} — ${option.hint}`}
                            title={option.hint}
                            className={`settings-permission-choice is-${option.effect}${
                              selected ? ' is-active' : ''
                            }`}
                            disabled={rowDisabled}
                            onClick={() => {
                              if (!rowDisabled && !selected) onSetPermission(meta.action, option.effect);
                            }}
                          >
                            {pending && selected && <Spinner size={12} />}
                            {option.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
          <p className="settings-footnote">
            Unsaved changes are not queued: each click saves immediately. Other actions, pattern
            rules for other actions, <code>default_model</code>, <code>reasoning_effort</code> and
            MCP configuration are preserved.
          </p>
        </>
      )}
    </section>
  );
}

export function McpPanel({
  phase,
  overview,
  loading,
  error,
  onRetry,
}: {
  phase: ShellPhase;
  overview: SettingsOverview | null;
  loading: boolean;
  error: string | null;
  onRetry: () => void;
}) {
  const servers: McpServerSetting[] = overview?.mcp_servers ?? [];
  return (
    <section aria-labelledby="settings-mcp-title">
      <SectionTitle>
        <span id="settings-mcp-title">MCP servers</span>
      </SectionTitle>
      <p className="settings-panel-intro">
        Model Context Protocol servers connected for this app. This list is read-only and shows the{' '}
        <strong>global</strong> servers from your config; add, change or remove servers by editing
        the global config file.
      </p>
      <p className="settings-note">
        Project <code>opencode.toml</code> MCP entries are ignored for safety and are never listed
        or auto-spawned. Environment variables and request headers are never shown here.
      </p>
      {phase !== 'ready' ? (
        <UnavailablePanel phase={phase} />
      ) : loading && overview === null ? (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading MCP servers…</span>
        </div>
      ) : error !== null && overview === null ? (
        <RetryRow error={`Could not load MCP servers: ${error}`} onRetry={onRetry} />
      ) : overview === null ? (
        <RetryRow error="MCP servers are not available yet." onRetry={onRetry} />
      ) : (
        <>
          <ConfigPathRow path={overview.config_path} />
          {error !== null && (
            <RetryRow error={`Could not refresh MCP servers: ${error}`} onRetry={onRetry} />
          )}
          {servers.length === 0 ? (
            <div className="card settings-mcp-empty">
              <div className="card-body settings-mcp-empty-body">
                <span className="settings-empty-icon" aria-hidden="true">
                  <Plug size={18} />
                </span>
                <div>
                  <div className="settings-card-title">No global MCP servers configured</div>
                  <p className="muted settings-card-description">
                    Add <code>[mcp.servers.&lt;name&gt;]</code> entries to the global config file,
                    then choose Refresh (or reopen Settings) to see them here. Project-level MCP
                    entries are ignored.
                  </p>
                </div>
              </div>
            </div>
          ) : (
            <div className="card settings-mcp-card">
              <div className="settings-mcp-list">
                {servers.map((server) => (
                  <div key={server.name} className="mcp-row" data-server={server.name}>
                    <span className="mcp-row-icon" aria-hidden="true">
                      <Plug size={15} />
                    </span>
                    <div className="mcp-row-copy">
                      <div className="mcp-row-title">
                        <span className="mcp-row-name">{server.name}</span>
                        <Badge>{mcpTransportLabel(server.transport)}</Badge>
                        <Badge tone={server.enabled ? 'ok' : 'muted'}>
                          {server.enabled ? 'Enabled' : 'Disabled'}
                        </Badge>
                      </div>
                      <div className="mcp-row-summary mono" title={server.summary}>
                        {server.summary}
                      </div>
                    </div>
                  </div>
                ))}
              </div>
            </div>
          )}
          <p className="settings-footnote">
            {servers.length} global {servers.length === 1 ? 'server' : 'servers'} · read-only view;
            environment variables and headers are never shown. Reopen Settings after editing the
            config file.
          </p>
        </>
      )}
    </section>
  );
}

export function ShortcutsPanel() {
  const isMac =
    typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent || navigator.platform || '');
  const groups = shortcutGroups(isMac);
  return (
    <section aria-labelledby="settings-shortcuts-title">
      <SectionTitle>
        <span id="settings-shortcuts-title">Keyboard shortcuts</span>
      </SectionTitle>
      <p className="settings-panel-intro">
        Read-only reference for the shortcuts this build implements. Shortcuts are fixed in this
        build — remapping them is not available yet.
      </p>
      <div className="shortcut-groups">
        {groups.map((group) => (
          <div key={group.id} className="card shortcut-group" aria-labelledby={`shortcut-${group.id}`}>
            <div className="card-body">
              <div className="shortcut-group-title" id={`shortcut-${group.id}`}>
                <Keyboard size={14} aria-hidden="true" />
                {group.title}
              </div>
              <dl className="shortcut-list">
                {group.rows.map((row, index) => (
                  <div key={`${group.id}-${index}`} className="shortcut-row">
                    <dt className="shortcut-keys">
                      {row.keys.map((chord, chordIndex) => (
                        <span key={chord} className="shortcut-chord">
                          {chordIndex > 0 && (
                            <span className="shortcut-or" aria-label="or">
                              or
                            </span>
                          )}
                          <kbd className="shortcut-key">{chord}</kbd>
                        </span>
                      ))}
                    </dt>
                    <dd className="shortcut-description">{row.description}</dd>
                  </div>
                ))}
              </dl>
              {group.note && <p className="shortcut-note">{group.note}</p>}
            </div>
          </div>
        ))}
      </div>
      <p className="settings-footnote">
        On macOS the glyphs read ⌘ Command, ⇧ Shift, ⌥ Option and ⌃ Control; on Windows/Linux the
        same shortcuts use Ctrl, Shift, Alt and Ctrl.
      </p>
    </section>
  );
}
