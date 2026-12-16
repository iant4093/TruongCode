// Settings depth panels (T6.3): global Permissions editor (7 actions, Allow /
// Ask / Deny), global MCP server management (T13: add/edit/enable-disable/
// remove with confirmation) and the keyboard-shortcuts reference. They sit
// inside the tabbed SettingsView and keep the template's clean Codex Dark card
// language.
import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import {
  Check,
  ChevronDown,
  Copy,
  FileJson,
  Keyboard,
  Pencil,
  Plug,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from 'lucide-react';
import type {
  McpImportPreview,
  McpServerInput,
  McpServerSetting,
  PermissionEffect,
  PermissionPatternRule,
  SettingsOverview,
} from '../contract';
import { pickOpencodeMcpFile, previewOpencodeMcpImport } from '../contract';
import { copyToClipboard } from '../lib/clipboard';
import { describeError } from '../lib/format';
import {
  PERMISSION_ACTION_META,
  PERMISSION_EFFECT_META,
  mcpTransportLabel,
  permissionEffectLabel,
  permissionEffectMeta,
  permissionPatternNote,
  permissionRulesLabel,
  shortcutGroups,
  validatePermissionPattern,
} from '../lib/settings';
import type { ShellPhase } from './Sidebar';
import { McpImportFailureModal, McpImportModal } from './McpImportModal';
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
          {phase === 'loading' ? 'Starting…' : 'Connect a provider'}
        </div>
        <p className="muted settings-card-description">
          {phase === 'loading'
            ? 'Available when the runtime is ready.'
            : 'Finish setup to load permissions and config.'}
        </p>
      </div>
    </div>
  );
}

/**
 * Expandable per-action pattern-rule editor (T19): lists the explicit global
 * rules in engine evaluation order with remove buttons, plus an inline add form
 * (pattern + effect). Validation mirrors the host; errors from the host land in
 * the panel-level error banner. The simple Allow/Ask/Deny control above still
 * replaces all rules for the action (with the warning note).
 */
function PermissionRuleEditor({
  action,
  label,
  rules,
  disabled,
  pending,
  onAdd,
  onRemove,
}: {
  action: string;
  label: string;
  rules: PermissionPatternRule[];
  disabled: boolean;
  pending: boolean;
  onAdd: (action: string, pattern: string, effect: PermissionEffect) => Promise<boolean>;
  onRemove: (action: string, pattern: string, effect: PermissionEffect) => Promise<boolean>;
}) {
  const [pattern, setPattern] = useState('');
  const [effect, setEffect] = useState<PermissionEffect>('allow');
  const [patternError, setPatternError] = useState<string | null>(null);
  const [removing, setRemoving] = useState<string | null>(null);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (disabled) return;
    const error = validatePermissionPattern(pattern);
    if (error !== null) {
      setPatternError(error);
      return;
    }
    setPatternError(null);
    const ok = await onAdd(action, pattern.trim(), effect);
    if (ok) setPattern('');
  }

  async function remove(rule: PermissionPatternRule, key: string) {
    if (disabled) return;
    setRemoving(key);
    await onRemove(action, rule.pattern, rule.effect);
    setRemoving(null);
  }

  return (
    <div className="settings-permission-rules-panel" id={`permission-rules-${action}`}>
      {rules.length > 0 ? (
        <ul className="settings-permission-rule-list" aria-label={`${label} pattern rules`}>
          {rules.map((rule) => {
            const key = `${rule.pattern}\u0000${rule.effect}`;
            return (
              <li key={key} className="settings-permission-rule" data-pattern={rule.pattern}>
                <code className="settings-permission-rule-pattern">{rule.pattern}</code>
                <span className="settings-permission-rule-arrow" aria-hidden="true">
                  →
                </span>
                <span className={`settings-permission-rule-effect is-${rule.effect}`}>
                  {permissionEffectLabel(rule.effect)}
                </span>
                <button
                  type="button"
                  className="icon-button settings-permission-rule-remove"
                  aria-label={`Remove pattern rule ${rule.pattern} (${permissionEffectLabel(rule.effect)})`}
                  title="Remove pattern rule"
                  disabled={disabled || removing !== null}
                  onClick={() => void remove(rule, key)}
                >
                  {pending && removing === key ? (
                    <Spinner size={11} />
                  ) : (
                    <X size={13} aria-hidden="true" />
                  )}
                </button>
              </li>
            );
          })}
        </ul>
      ) : (
        <p className="muted settings-permission-rules-empty">
          No pattern rules. Add one for a specific command, path or URL.
        </p>
      )}
      <form className="settings-permission-rule-form" onSubmit={(event) => void submit(event)}>
        <input
          type="text"
          className="text-input settings-permission-pattern-input"
          placeholder="Pattern — e.g. git * or src/**"
          aria-label={`Pattern for ${label}`}
          value={pattern}
          onChange={(event) => {
            setPattern(event.target.value);
            if (patternError !== null) setPatternError(null);
          }}
          disabled={disabled}
          autoComplete="off"
          spellCheck={false}
        />
        <select
          className="text-input settings-permission-effect-select"
          aria-label={`Effect for the new ${label} rule`}
          value={effect}
          onChange={(event) => setEffect(event.target.value as PermissionEffect)}
          disabled={disabled}
        >
          {PERMISSION_EFFECT_META.map((option) => (
            <option key={option.effect} value={option.effect}>
              {option.label}
            </option>
          ))}
        </select>
        <button type="submit" className="button settings-permission-rule-add" disabled={disabled}>
          {pending ? <Spinner size={12} /> : <Plus size={13} aria-hidden="true" />}
          Add rule
        </button>
      </form>
      {patternError !== null && (
        <div className="settings-permission-rule-error" role="alert">
          {patternError}
        </div>
      )}
      <p className="muted settings-permission-rules-hint">
        Evaluated in order; last match wins. Global Deny always wins.
      </p>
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
  onAddPermissionRule,
  onRemovePermissionRule,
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
  onAddPermissionRule: (
    action: string,
    pattern: string,
    effect: PermissionEffect,
  ) => Promise<boolean>;
  onRemovePermissionRule: (
    action: string,
    pattern: string,
    effect: PermissionEffect,
  ) => Promise<boolean>;
}) {
  const rows = overview?.permissions ?? [];
  const disabled = busy || locked || pendingAction !== null;
  // First action that already carries pattern rules opens by default so the
  // rules are visible without a click; the user can collapse or open any other
  // action. `undefined` = not initialized yet, `null` = all collapsed.
  const [expandedAction, setExpandedAction] = useState<string | null | undefined>(undefined);
  useEffect(() => {
    if (expandedAction !== undefined || overview === null) return;
    setExpandedAction(overview.permissions.find((row) => row.rules.length > 0)?.action ?? null);
  }, [overview, expandedAction]);

  return (
    <section aria-labelledby="settings-permissions-title">
      <SectionTitle>
        <span id="settings-permissions-title">Permissions</span>
      </SectionTitle>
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
        Project rules only narrow. Global <strong>Deny</strong> is absolute. Allow / Ask / Deny
        replaces pattern rules; use <strong>Pattern rules</strong> for exceptions.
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
              Turn running — wait to change permissions.
            </p>
          )}
          {locked && (
            <p className="settings-busy-note" role="status">
              <Spinner size={13} />
              Update installing — locked.
            </p>
          )}
          <div className="card settings-permission-card">
            <div className="settings-permission-list">
              {PERMISSION_ACTION_META.map((meta) => {
                const setting = rows.find((row) => row.action === meta.action);
                const current = (setting?.effect ?? 'ask') as PermissionEffect;
                const currentMeta = permissionEffectMeta(current);
                const patternNote = setting ? permissionPatternNote(setting) : null;
                const rules = setting?.rules ?? [];
                const rulesLabel = setting ? permissionRulesLabel(setting) : 'Pattern rules';
                const hasPatternRules = setting?.has_pattern_rules ?? false;
                const expanded = expandedAction === meta.action;
                const pending = pendingAction === meta.action;
                const rowDisabled = disabled || rows.length === 0;
                return (
                  <div
                    key={meta.action}
                    className={`settings-permission-row${pending ? ' is-pending' : ''}${
                      expanded ? ' is-expanded' : ''
                    }`}
                    aria-busy={pending || undefined}
                    data-action={meta.action}
                  >
                    <div className="settings-permission-line">
                      <div className="settings-permission-copy">
                        <div className="settings-settings-permission-label-row">
                          <span className="settings-permission-label">{meta.label}</span>
                          <code className="settings-permission-key">{meta.action}</code>
                          <span className="settings-permission-current" title={currentMeta.hint}>
                            {currentMeta.label} — {currentMeta.hint}
                          </span>
                        </div>
                        <div className="muted settings-permission-description">
                          {meta.description}
                        </div>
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
                              title={
                                selected && hasPatternRules
                                  ? `Replace all pattern rules with ${option.label}`
                                  : option.hint
                              }
                              className={`settings-permission-choice is-${option.effect}${
                                selected ? ' is-active' : ''
                              }`}
                              disabled={rowDisabled}
                              onClick={() => {
                                if (rowDisabled) return;
                                // Clicking the active choice normally is a no-op; with
                                // pattern rules it replaces them with one catch-all rule.
                                if (!selected || hasPatternRules) {
                                  onSetPermission(meta.action, option.effect);
                                }
                              }}
                            >
                              {pending && selected && <Spinner size={12} />}
                              {option.label}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                    <div className="settings-permission-rules">
                      <button
                        type="button"
                        className="settings-permission-rules-toggle"
                        aria-expanded={expanded}
                        aria-controls={`permission-rules-${meta.action}`}
                        onClick={() => setExpandedAction(expanded ? null : meta.action)}
                      >
                        <ChevronDown
                          size={13}
                          aria-hidden="true"
                          className={`settings-permission-rules-chevron${
                            expanded ? ' is-open' : ''
                          }`}
                        />
                        {rulesLabel}
                      </button>
                      {expanded && (
                        <PermissionRuleEditor
                          action={meta.action}
                          label={meta.label}
                          rules={rules}
                          disabled={rowDisabled}
                          pending={pending}
                          onAdd={onAddPermissionRule}
                          onRemove={onRemovePermissionRule}
                        />
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
          <p className="settings-footnote">
            Each click saves immediately. Adding a pattern keeps the current effect as the
            catch-all.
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
  onApplyImport,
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
  /** Apply a reviewed OpenCode import selection; resolves with the host error or null. */
  onApplyImport: (path: string, names: string[]) => Promise<string | null>;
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
  const [importPreview, setImportPreview] = useState<McpImportPreview | null>(null);
  const [importFailure, setImportFailure] = useState<{
    fileLabel: string;
    message: string;
  } | null>(null);
  const [importPicking, setImportPicking] = useState(false);
  const importButtonRef = useRef<HTMLButtonElement>(null);

  const importOpen = importPreview !== null || importFailure !== null;
  const mutationBlocked = busy || locked;
  const rowControlsDisabled =
    mutationBlocked ||
    pendingToggle !== null ||
    editing !== null ||
    deleting !== null ||
    importPicking ||
    importOpen;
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

  function closeImport() {
    setImportPreview(null);
    setImportFailure(null);
    queueMicrotask(() => importButtonRef.current?.focus());
  }

  async function openImport() {
    if (rowControlsDisabled) return;
    setActionError(null);
    setImportPicking(true);
    let picked: string | null;
    try {
      picked = await pickOpencodeMcpFile();
    } catch (reason) {
      setImportPicking(false);
      setImportFailure({
        fileLabel: 'File picker',
        message: `Could not open the file picker: ${describeError(reason)}`,
      });
      return;
    }
    if (picked === null) {
      setImportPicking(false);
      return;
    }
    const fileLabel = picked.split(/[\\/]/).filter(Boolean).pop() ?? picked;
    try {
      const preview = await previewOpencodeMcpImport(picked);
      setImportPicking(false);
      setImportPreview(preview);
    } catch (reason) {
      setImportPicking(false);
      setImportFailure({ fileLabel, message: describeError(reason) });
    }
  }

  async function applyImport(names: string[]): Promise<string | null> {
    const target = importPreview;
    if (target === null) return 'Choose an OpenCode config file to import.';
    const message = await onApplyImport(target.path, names);
    if (message === null) closeImport();
    return message;
  }

  return (
    <section aria-labelledby="settings-mcp-title">
      <SectionTitle>
        <span id="settings-mcp-title">MCP servers</span>
      </SectionTitle>
      <p className="settings-note">
        Global servers only. Project MCP entries are ignored. Secret values stay in the global
        config and are never shown again.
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
              <span className="muted">· apply live</span>
            </div>
            <div className="mcp-toolbar-actions">
              <button
                ref={importButtonRef}
                type="button"
                className="button mcp-import-server"
                onClick={() => void openImport()}
                disabled={rowControlsDisabled}
                title={
                  busy
                    ? 'Stop the running turn first'
                    : 'Import servers from an opencode.json or opencode.jsonc file'
                }
              >
                {importPicking ? (
                  <Spinner size={14} />
                ) : (
                  <FileJson size={14} aria-hidden="true" />
                )}
                {importPicking ? 'Opening…' : 'Import opencode.json…'}
              </button>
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
          </div>
          {busy && (
            <p className="settings-busy-note" role="status">
              <Spinner size={13} />
              Turn running — wait to change MCP servers.
            </p>
          )}
          {locked && (
            <p className="settings-busy-note" role="status">
              <Spinner size={13} />
              Update installing — locked.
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
                  <div className="settings-card-title">No MCP servers</div>
                  <p className="muted settings-card-description">
                    Add a stdio command or HTTP endpoint. Tools appear as{' '}
                    <code>&lt;server&gt;_&lt;tool&gt;</code>.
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
                  <button
                    type="button"
                    className="button mcp-empty-add mcp-import-server"
                    onClick={() => void openImport()}
                    disabled={rowControlsDisabled}
                  >
                    {importPicking ? (
                      <Spinner size={14} />
                    ) : (
                      <FileJson size={14} aria-hidden="true" />
                    )}
                    {importPicking ? 'Opening…' : 'Import opencode.json…'}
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
          {importPreview !== null && (
            <McpImportModal
              key={importPreview.path}
              preview={importPreview}
              disabled={mutationBlocked}
              onCancel={closeImport}
              onImport={applyImport}
            />
          )}
          {importFailure !== null && (
            <McpImportFailureModal
              fileLabel={importFailure.fileLabel}
              message={importFailure.message}
              onClose={closeImport}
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
    </section>
  );
}
