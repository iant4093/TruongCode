// Settings depth panels (T6.3): global Permissions editor (7 actions, Allow /
// Ask / Deny), global MCP server management (T13: add/edit/enable-disable/
// remove with confirmation) and the keyboard-shortcuts reference. They sit
// inside the tabbed SettingsView and keep the template's clean Codex Dark card
// language.
import { useEffect, useRef, useState } from 'react';
import { Check, Copy, Keyboard, Pencil, Plug, Plus, RefreshCw, Trash2 } from 'lucide-react';
import type {
  McpServerInput,
  McpServerSetting,
  PermissionEffect,
  SettingsOverview,
} from '../contract';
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
import { McpDeleteModal, McpServerModal } from './McpServerModal';
import { ToggleSwitch } from './SettingsPages';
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
  busy,
  locked,
  overview,
  loading,
  error,
  onRetry,
  onUpsertServer,
  onDeleteServer,
  onSetServerEnabled,
}: {
  phase: ShellPhase;
  /** True while a turn is running; MCP changes are refused then. */
  busy: boolean;
  /** True while an update install is in flight. */
  locked: boolean;
  overview: SettingsOverview | null;
  loading: boolean;
  error: string | null;
  onRetry: () => void;
  onUpsertServer: (input: McpServerInput) => Promise<string | null>;
  onDeleteServer: (name: string) => Promise<string | null>;
  onSetServerEnabled: (name: string, enabled: boolean) => Promise<string | null>;
}) {
  const servers: McpServerSetting[] = overview?.mcp_servers ?? [];
  const [editing, setEditing] = useState<{ mode: 'add' } | { mode: 'edit'; name: string } | null>(
    null,
  );
  const [deleting, setDeleting] = useState<McpServerSetting | null>(null);
  const [pendingToggle, setPendingToggle] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);

  const mutationBlocked = busy || locked;
  const rowControlsDisabled =
    mutationBlocked || pendingToggle !== null || editing !== null || deleting !== null;
  const editingRow =
    editing?.mode === 'edit'
      ? servers.find((server) => server.name === editing.name) ?? null
      : null;

  // A dialog target that disappeared after a refresh (for example removed in
  // another window) closes instead of editing a stale entry.
  useEffect(() => {
    if (editing?.mode === 'edit' && editingRow === null) setEditing(null);
    if (deleting !== null && !servers.some((server) => server.name === deleting.name)) {
      setDeleting(null);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [overview]);

  function openAdd() {
    if (rowControlsDisabled) return;
    setActionError(null);
    setEditing({ mode: 'add' });
  }

  function openEdit(server: McpServerSetting) {
    if (rowControlsDisabled) return;
    setActionError(null);
    setEditing({ mode: 'edit', name: server.name });
  }

  function openDelete(server: McpServerSetting) {
    if (rowControlsDisabled) return;
    setActionError(null);
    setDeleteError(null);
    setDeleting(server);
  }

  async function handleSave(input: McpServerInput): Promise<string | null> {
    const message = await onUpsertServer(input);
    if (message === null) setEditing(null);
    return message;
  }

  async function toggleServer(server: McpServerSetting) {
    if (rowControlsDisabled) return;
    setPendingToggle(server.name);
    setActionError(null);
    const message = await onSetServerEnabled(server.name, !server.enabled);
    setPendingToggle(null);
    if (message !== null) setActionError(message);
  }

  async function confirmDelete() {
    const target = deleting;
    if (target === null || deleteBusy || mutationBlocked) return;
    setDeleteBusy(true);
    setDeleteError(null);
    const message = await onDeleteServer(target.name);
    setDeleteBusy(false);
    if (message !== null) {
      setDeleteError(message);
      return;
    }
    setDeleting(null);
  }

  return (
    <section aria-labelledby="settings-mcp-title">
      <SectionTitle>
        <span id="settings-mcp-title">MCP servers</span>
      </SectionTitle>
      <p className="settings-panel-intro">
        Model Context Protocol servers connected for this app. Add a local stdio process or a
        Streamable HTTP endpoint, then edit, enable/disable or remove it. Changes save to the{' '}
        <strong>global</strong> config and reconnect MCP servers immediately — no restart, and
        your session, model and mode stay intact.
      </p>
      <p className="settings-note">
        Project <code>opencode.toml</code> MCP entries are ignored for safety and are never listed
        or auto-spawned. Environment variable and request header <em>values</em> are stored only in
        the global config and are never shown after saving; existing keys show a masked placeholder
        so you can leave a secret blank to keep it.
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
          <div className="mcp-toolbar">
            <div className="mcp-toolbar-copy">
              <span className="mcp-count">
                {servers.length} global {servers.length === 1 ? 'server' : 'servers'}
              </span>
              <span className="muted">· changes apply live, no restart</span>
            </div>
            <button
              type="button"
              className="button button-primary mcp-add-server"
              onClick={openAdd}
              disabled={rowControlsDisabled}
              title={busy ? 'Stop the running turn first' : 'Add an MCP server'}
            >
              <Plus size={14} aria-hidden="true" />
              Add server
            </button>
          </div>
          {busy && (
            <p className="settings-busy-note" role="status">
              <Spinner size={13} />
              A turn is running — stop it or wait for it to finish before changing MCP servers.
            </p>
          )}
          {locked && (
            <p className="settings-busy-note" role="status">
              <Spinner size={13} />
              An update is installing — MCP servers are locked until it finishes.
            </p>
          )}
          {actionError !== null && (
            <div className="error-banner settings-error-row" role="alert">
              <span>{actionError}</span>
            </div>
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
                    Add a stdio command or an HTTP endpoint to expose its tools as{' '}
                    <code>&lt;server&gt;_&lt;tool&gt;</code> in this workspace. Project-level MCP
                    entries are ignored.
                  </p>
                  <button
                    type="button"
                    className="button mcp-empty-add"
                    onClick={openAdd}
                    disabled={rowControlsDisabled}
                  >
                    <Plus size={14} aria-hidden="true" />
                    Add server
                  </button>
                </div>
              </div>
            </div>
          ) : (
            <div className="card settings-mcp-card">
              <div className="settings-mcp-list">
                {servers.map((server) => {
                  const pending = pendingToggle === server.name;
                  return (
                    <div
                      key={server.name}
                      className={`mcp-row${pending ? ' is-pending' : ''}`}
                      data-server={server.name}
                      aria-busy={pending || undefined}
                    >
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
                        <div className="mcp-row-keys muted">
                          {server.transport === 'stdio' && server.env_keys.length > 0 && (
                            <span>
                              env: {server.env_keys.join(', ')} (values hidden)
                            </span>
                          )}
                          {server.transport === 'http' && server.header_keys.length > 0 && (
                            <span>
                              headers: {server.header_keys.join(', ')} (values hidden)
                            </span>
                          )}
                        </div>
                      </div>
                      <div className="mcp-row-actions">
                        <button
                          type="button"
                          className="button button-quiet mcp-row-action"
                          onClick={() => openEdit(server)}
                          disabled={rowControlsDisabled}
                          aria-label={`Edit ${server.name}`}
                          title={`Edit ${server.name}`}
                        >
                          <Pencil size={13} aria-hidden="true" />
                          Edit
                        </button>
                        <button
                          type="button"
                          className="button button-quiet button-danger-quiet mcp-row-action"
                          onClick={() => openDelete(server)}
                          disabled={rowControlsDisabled}
                          aria-label={`Remove ${server.name}`}
                          title={`Remove ${server.name}`}
                        >
                          <Trash2 size={13} aria-hidden="true" />
                          Remove
                        </button>
                        <div
                          className="mcp-row-toggle"
                          title={
                            pending
                              ? 'Applying…'
                              : server.enabled
                                ? 'Disable for this workspace'
                                : 'Enable for this workspace'
                          }
                        >
                          {pending && <Spinner size={12} />}
                          <span className="muted mcp-row-toggle-label">
                            {server.enabled ? 'On' : 'Off'}
                          </span>
                          <ToggleSwitch
                            checked={server.enabled}
                            onChange={() => void toggleServer(server)}
                            label={`${server.name} enabled`}
                            disabled={rowControlsDisabled}
                          />
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
          <p className="settings-footnote">
            {servers.length} global {servers.length === 1 ? 'server' : 'servers'} · stored in the
            global config only; environment variable and header values are never sent back to the
            app after saving. Adding or changing a server reconnects MCP tools live.
          </p>
          {editing !== null && (editing.mode === 'add' || editingRow !== null) && (
            <McpServerModal
              key={editing.mode === 'edit' ? `edit:${editing.name}` : 'add'}
              server={editing.mode === 'edit' ? editingRow : null}
              existing={servers}
              disabled={mutationBlocked}
              onCancel={() => setEditing(null)}
              onSave={handleSave}
            />
          )}
          {deleting !== null && (
            <McpDeleteModal
              server={deleting}
              busy={deleteBusy}
              error={deleteError}
              onCancel={() => {
                if (!deleteBusy) {
                  setDeleting(null);
                  setDeleteError(null);
                }
              }}
              onConfirm={() => void confirmDelete()}
            />
          )}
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
