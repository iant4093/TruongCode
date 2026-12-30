// Settings depth panels (T6.3): global Permissions editor (9 actions, Allow /
// Ask / Deny), global MCP server management (T13: add/edit/enable-disable/
// remove with confirmation) and the keyboard-shortcuts reference. They sit
// inside the tabbed SettingsView and keep the template's clean Codex Dark card
// language.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import {
  Check,
  ChevronDown,
  Copy,
  FileJson,
  Keyboard,
  KeyRound,
  LogIn,
  LogOut,
  Pencil,
  Plug,
  Plus,
  RefreshCw,
  RotateCcw,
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
import { cancelOpencodeMcpImport, pickOpencodeMcpFile, previewOpencodeMcpImport } from '../contract';
import { copyToClipboard } from '../lib/clipboard';
import type { ProjectApprovalControls } from '../lib/projectApprovals';
import { ApprovalReviewCard } from './ApprovalReviewCard';
import { PermissionReplaceDialog, type PermissionReplacement } from './PermissionReplaceDialog';
import { describeError } from '../lib/format';
import {
  MAX_CHORDS_PER_ACTION,
  MAX_SEQUENCE_STROKES,
  canBindSequence,
  formatChord,
  validSequenceStroke,
  applyKeymapChord,
  chordFromEvent,
  customizedActionCount,
  detectMacPlatform,
  effectiveKeymap,
  keymapResetConflict,
  removeKeymapChord,
  resetKeymapAction,
  sanitizeKeymapOverrides,
  setKeymapActionChord,
  shortcutGroups,
  unbindKeymapAction,
  type KeymapActionId,
  type KeymapOverrides,
  type KeymapRow,
} from '../lib/keymap';
import type { SaveShortcuts, UiPreferences } from '../lib/preferences';
import { confirmShortcutMove, previewShortcutMove, type ShortcutMove } from '../lib/keymapTransfer';
import { emitToast } from '../lib/toastBus';
import {
  PERMISSION_ACTION_META,
  PERMISSION_EFFECT_META,
  currentMcpDiscovery,
  mcpDiscoveryReview,
  type McpDiscoveryReview,
  mcpAuthLabel,
  mcpOAuthSignInAvailable,
  mcpProtocolOption,
  mcpTransportLabel,
  permissionEffectLabel,
  permissionEffectMeta,
  permissionPatternNote,
  permissionRevision,
  permissionRulesLabel,
  reviewedPermission,
  validatePermissionPattern,
} from '../lib/settings';
import type { ShellPhase } from './Sidebar';
import { mcpTimeoutSummary } from '../lib/mcpTimeouts';
import { McpImportFailureModal, McpImportModal } from './McpImportModal';
import { McpDeleteModal, McpServerModal } from './McpServerModal';
import { McpSkillsReview } from './McpSkillsReview';
import { ToggleSwitch } from './SettingsPages';
import { ShortcutsFilter } from './ShortcutsFilter';
import { ComposerShortcuts } from './ComposerShortcuts';
import { filterShortcutGroups, type ShortcutFilter } from '../lib/keymapSearch';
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

function RetryRow({ error, onRetry, label = 'Retry' }: { error: string; onRetry: () => void; label?: string }) {
  return (
    <div className="error-banner settings-error-row" role="alert">
      <span>{error}</span>
      <button type="button" tabIndex={0} className="button button-quiet settings-retry" onClick={onRetry}>
        <RefreshCw size={13} aria-hidden="true" />
        {label}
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
 * (pattern + effect). A separate confirmation guards full-table replacements.
 * Keep patterns out of the panel-level error banner and global notices.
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
          {rules.map((rule, index) => {
            const key = `${index}\u0000${rule.pattern}\u0000${rule.effect}`;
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
                  tabIndex={0}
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
          tabIndex={0}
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
        <button type="submit" tabIndex={0} className="button settings-permission-rule-add" disabled={disabled}>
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
  permissionLocked = false,
  requirePermissionRevision = false,
  projectApprovals,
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
  permissionLocked?: boolean;
  requirePermissionRevision?: boolean;
  projectApprovals?: ProjectApprovalControls;
  pendingAction: string | null;
  actionError: string | null;
  onRetry: () => void;
  onSetPermission: (action: string, effect: PermissionEffect, replaceRevision?: string) => void;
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
  const revision = permissionRevision(overview, requirePermissionRevision);
  const invalid = !!overview && (!revision || !Array.isArray(overview.permissions) ||
    overview.permissions.length > PERMISSION_ACTION_META.length ||
    overview.permissions.some((row) => !row || !reviewedPermission(overview, row.action)));
  const disabled = busy || locked || loading || permissionLocked || invalid ||
    error !== null || actionError !== null || pendingAction !== null;
  const [replacement, setReplacement] = useState<PermissionReplacement | null>(null);
  const origin = useRef<HTMLButtonElement | null>(null);
  const panel = useRef<HTMLElement>(null);
  const reviewing = !disabled && replacement && replacement.revision === revision ? replacement : null;

  useLayoutEffect(() => { setReplacement(null); }, [overview, disabled]);
  useLayoutEffect(() => {
    if (!origin.current || reviewing || pendingAction) return;
    const target = origin.current;
    origin.current = null;
    // After pointer dismissal, focus can fall back to this Settings panel.
    // Never move it away from a control the user has since focused.
    const active = document.activeElement;
    if (!target.isConnected || (active !== document.body && active !== panel.current?.parentElement) ||
        document.querySelector('[aria-modal="true"]')) return;
    if (target.disabled) panel.current?.querySelector<HTMLButtonElement>('.settings-retry')?.focus();
    else target.focus();
  }, [reviewing, pendingAction]);

  // Keep the first-open behaviour on legacy hosts. A reviewed replacement
  // shows only counts and effects until the user asks to see patterns.
  const [expandedAction, setExpandedAction] = useState<string | null | undefined>(undefined);
  const visibleAction = expandedAction === undefined && revision === 'legacy' && !invalid
    ? overview?.permissions.find((row) => row.rules.length > 0)?.action : expandedAction;

  return (
    <section ref={panel} aria-labelledby="settings-permissions-title">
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
        These global rules apply to every project. Project rules can restrict them further.
        Global <strong>Deny</strong> always wins. Use <strong>Pattern rules</strong> for exceptions.
      </p>

      {phase !== 'ready' ? (
        <UnavailablePanel phase={phase} />
      ) : loading && overview === null ? (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading permissions…</span>
        </div>
      ) : error !== null && overview === null ? (
        <RetryRow error="Could not load permissions." onRetry={onRetry} />
      ) : overview === null ? (
        <RetryRow error="Permissions are not available yet." onRetry={onRetry} />
      ) : (
        <>
          <ConfigPathRow path={overview.config_path} />
          {!loading && (error !== null || actionError !== null || invalid) && (
            <RetryRow label="Refresh permissions"
              error={actionError ?? 'Could not verify the current permissions.'} onRetry={onRetry} />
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
          {projectApprovals && (
            <ApprovalReviewCard
              key={projectApprovals.owner}
              controls={projectApprovals}
              overview={overview}
            />
          )}
          <div className="card settings-permission-card">
            <div className="settings-permission-list">
              {PERMISSION_ACTION_META.map((meta) => {
                const setting = reviewedPermission(overview, meta.action);
                const current = (setting?.effect ?? 'ask') as PermissionEffect;
                const currentMeta = permissionEffectMeta(current);
                const patternNote = setting ? permissionPatternNote(setting) : null;
                const rules = setting?.rules ?? [];
                const rulesLabel = setting ? permissionRulesLabel(setting) : 'Pattern rules';
                const hasPatternRules = setting?.has_pattern_rules ?? false;
                const expanded = visibleAction === meta.action;
                const pending = pendingAction === meta.action;
                const rowDisabled = disabled || !setting;
                const legacyTable = hasPatternRules && revision === 'legacy';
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
                        <div className="settings-permission-label-row">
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
                          <div className="settings-permission-pattern-note" id={'pattern-note-' + meta.action}>
                            {patternNote} {legacyTable ? 'Update the desktop app to replace these rules.' : 'Requires confirmation.'}
                          </div>
                        )}
                      </div>
                      <div
                        className={`settings-permission-choices is-${current}`}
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
                              tabIndex={0}
                              aria-haspopup={hasPatternRules ? 'dialog' : undefined}
                              aria-describedby={hasPatternRules ? 'pattern-note-' + meta.action : undefined}
                              title={hasPatternRules ? 'Review replacing pattern rules with ' + option.label : option.hint}
                              className={`settings-permission-choice is-${option.effect}${
                                selected ? ' is-active' : ''
                              }`}
                              disabled={rowDisabled || legacyTable}
                              onKeyDown={(event) => {
                                if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
                              }}
                              onClick={(event) => {
                                if (rowDisabled || legacyTable || reviewing || !revision || event.detail > 1) return;
                                if (!hasPatternRules) {
                                  if (!selected) onSetPermission(meta.action, option.effect);
                                  return;
                                }
                                origin.current = event.currentTarget;
                                setReplacement({
                                  action: meta.action, effect: option.effect, revision, count: rules.length,
                                  effects: PERMISSION_EFFECT_META.map(({ effect, label }) =>
                                    rules.filter((rule) => rule.effect === effect).length + ' ' + label,
                                  ).join(' · '),
                                });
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
                        tabIndex={0}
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
            Simple rules save immediately. Replacing pattern rules always requires confirmation.
          </p>
          {reviewing && (
            <PermissionReplaceDialog review={reviewing} onCancel={() => setReplacement(null)}
              onConfirm={() => {
                setReplacement(null);
                onSetPermission(reviewing.action, reviewing.effect, reviewing.revision);
              }} />
          )}
        </>
      )}
    </section>
  );
}

export function McpPanel({
  workspacePath,
  sessionId,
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
  onSetServerSkills,
  onApplyImport,
  onStartMcpOAuth,
  onSignOutMcp,
  onRetryMcpAuth,
}: {
  workspacePath: string;
  sessionId: string | null;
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
  onSetServerSkills?: (review: McpDiscoveryReview) => Promise<boolean>;
  /** Apply a reviewed OpenCode import selection; resolves with the host error or null. */
  onApplyImport: (reviewId: string, names: string[]) => Promise<string | null>;
  /** T67: start the browser OAuth sign-in; resolves with the host error or null. */
  onStartMcpOAuth: (server: string) => Promise<string | null>;
  /** T67: sign out (delete stored tokens); resolves with the host error or null. */
  onSignOutMcp: (server: string) => Promise<string | null>;
  /** T67: retry a failed sign-in / reconnect an authorized server. */
  onRetryMcpAuth: (server: string) => Promise<string | null>;
}) {
  const servers: McpServerSetting[] = overview?.mcp_servers ?? [];
  const [editing, setEditing] = useState<{ mode: 'add' } | { mode: 'edit'; name: string } | null>(
    null,
  );
  const [deleting, setDeleting] = useState<McpServerSetting | null>(null);
  const [discovery, setDiscovery] = useState<McpDiscoveryReview | null>(null);
  const discoveryTrigger = useRef<HTMLButtonElement | null>(null);
  const discoveryRequest = useRef<McpDiscoveryReview | null>(null);
  const [discoveryPending, setDiscoveryPending] = useState(false);
  const [pendingToggle, setPendingToggle] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  // T67 OAuth actions: local pending flag for the IPC call + inline action errors
  // (flow errors arrive through the overview's `auth`/`auth_message`).
  const [pendingAuth, setPendingAuth] = useState<string | null>(null);
  const [authErrors, setAuthErrors] = useState<Record<string, string>>({});
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [importPreview, setImportPreview] = useState<McpImportPreview | null>(null);
  const [importFailure, setImportFailure] = useState<{
    fileLabel: string;
    message: string;
  } | null>(null);
  const [importPicking, setImportPicking] = useState(false);
  const importButtonRef = useRef<HTMLButtonElement>(null);
  const pendingImport = useRef<{ reviewId?: string } | null>(null);

  // A native picker or preview can resolve after leaving Settings. Never
  // transfer that review into a new chat or cancel a newer review by mistake.
  function releaseImport() {
    const id = pendingImport.current?.reviewId;
    pendingImport.current = null;
    if (id) void cancelOpencodeMcpImport(id).catch(() => {});
  }
  useLayoutEffect(() => releaseImport, []);

  const importOpen = importPreview !== null || importFailure !== null;
  const mutationBlocked = busy || locked;
  const rowControlsDisabled =
    mutationBlocked ||
    discovery !== null ||
    pendingToggle !== null ||
    editing !== null ||
    deleting !== null ||
    importPicking ||
    importOpen;
  const editingRow =
    editing?.mode === 'edit'
      ? servers.find((server) => server.name === editing.name) ?? null
      : null;
  // One browser sign-in at a time; other dialogs/toggles block auth actions too.
  const anyAuthPending = pendingAuth !== null || servers.some((server) => server.auth === 'pending');
  const authActionBlocked =
    mutationBlocked ||
    discovery !== null ||
    anyAuthPending ||
    editing !== null ||
    deleting !== null ||
    importPicking ||
    importOpen;

  const discoveryBlocked = mutationBlocked || loading || !!error || anyAuthPending || phase !== 'ready';
  const discoveryCurrent = !!discovery && !!onSetServerSkills && !discoveryBlocked &&
    currentMcpDiscovery(servers, discovery);
  useLayoutEffect(() => () => { discoveryRequest.current = null; }, []);
  useLayoutEffect(() => {
    if (discovery && !discoveryCurrent && !discoveryPending) {
      setDiscovery(null);
      setActionError('The MCP server changed. Review skill discovery again.');
    }
    if (!discovery && discoveryTrigger.current) {
      const trigger = discoveryTrigger.current;
      discoveryTrigger.current = null;
      if (document.activeElement === document.body) {
        (trigger.isConnected && !trigger.disabled ? trigger : importButtonRef.current)?.focus();
      }
    }
  }, [discovery, discoveryCurrent, discoveryPending]);

  async function confirmDiscovery() {
    if (!discovery || !discoveryCurrent || !onSetServerSkills || discoveryRequest.current) return;
    discoveryRequest.current = discovery;
    setDiscoveryPending(true);
    let saved = false;
    try {
      saved = await onSetServerSkills(discovery);
    } catch {
      // Avoid showing raw host errors that might contain local configuration.
    }
    if (discoveryRequest.current !== discovery) return;
    discoveryRequest.current = null;
    setDiscoveryPending(false);
    setDiscovery(null);
    if (!saved) setActionError('Could not verify skill discovery. Refresh Settings and review the server again.');
  }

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

  // --- T67 OAuth actions -----------------------------------------------------
  function clearAuthError(name: string) {
    setAuthErrors((previous) => {
      if (!(name in previous)) return previous;
      const next = { ...previous };
      delete next[name];
      return next;
    });
  }

  async function startSignIn(server: McpServerSetting) {
    if (authActionBlocked || pendingAuth !== null) return;
    clearAuthError(server.name);
    setPendingAuth(server.name);
    const message = await onStartMcpOAuth(server.name);
    setPendingAuth(null);
    if (message !== null) {
      setAuthErrors((previous) => ({ ...previous, [server.name]: message }));
    }
  }

  async function retryAuth(server: McpServerSetting) {
    if (authActionBlocked || pendingAuth !== null) return;
    clearAuthError(server.name);
    setPendingAuth(server.name);
    const message = await onRetryMcpAuth(server.name);
    setPendingAuth(null);
    if (message !== null) {
      setAuthErrors((previous) => ({ ...previous, [server.name]: message }));
    }
  }

  async function signOut(server: McpServerSetting) {
    if (authActionBlocked || pendingAuth !== null) return;
    clearAuthError(server.name);
    setPendingAuth(server.name);
    const message = await onSignOutMcp(server.name);
    setPendingAuth(null);
    if (message !== null) {
      setAuthErrors((previous) => ({ ...previous, [server.name]: message }));
    }
  }

  function closeImport() {
    releaseImport();
    setImportPreview(null);
    setImportFailure(null);
    queueMicrotask(() => importButtonRef.current?.focus());
  }

  async function openImport() {
    if (rowControlsDisabled || pendingImport.current) return;
    const request: { reviewId?: string } = {};
    pendingImport.current = request;
    setActionError(null);
    setImportPicking(true);
    let picked: string | null;
    try {
      picked = await pickOpencodeMcpFile();
    } catch (reason) {
      if (pendingImport.current !== request) return;
      releaseImport();
      setImportPicking(false);
      setImportFailure({
        fileLabel: 'File picker',
        message: `Could not open the file picker: ${describeError(reason)}`,
      });
      return;
    }
    if (pendingImport.current !== request) return;
    if (picked === null) {
      releaseImport();
      setImportPicking(false);
      return;
    }
    const fileLabel = picked.split(/[\\/]/).filter(Boolean).pop() ?? picked;
    try {
      const preview = await previewOpencodeMcpImport(picked, workspacePath, sessionId);
      if (pendingImport.current !== request) {
        void cancelOpencodeMcpImport(preview.review_id).catch(() => {});
        return;
      }
      request.reviewId = preview.review_id;
      setImportPicking(false);
      setImportPreview(preview);
    } catch (reason) {
      if (pendingImport.current !== request) return;
      releaseImport();
      setImportPicking(false);
      setImportFailure({ fileLabel, message: describeError(reason) });
    }
  }

  async function applyImport(names: string[]): Promise<string | null> {
    const target = importPreview;
    if (target === null || pendingImport.current?.reviewId !== target.review_id) {
      return 'Choose an OpenCode config file to import.';
    }
    const message = await onApplyImport(target.review_id, names);
    if (message === null && pendingImport.current?.reviewId === target.review_id) {
      pendingImport.current = null;
      closeImport();
    }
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
                    <code>&lt;server&gt;_&lt;tool&gt;</code>; connected prompts become{' '}
                    <code>/server:prompt</code> slash commands and resources are readable with
                    the <code>list_mcp_resources</code> / <code>read_mcp_resource</code> tools.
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
                  const timeouts = mcpTimeoutSummary(server.timeout);
                  const skills = onSetServerSkills ? mcpDiscoveryReview(server) : null;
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
                          <span title={mcpProtocolOption(server.protocol).hint}>
                            <Badge>Protocol · {mcpProtocolOption(server.protocol).label}</Badge>
                          </span>
                          <Badge tone={server.enabled ? 'ok' : 'muted'}>
                            {server.enabled ? 'Enabled' : 'Disabled'}
                          </Badge>
                        </div>
                        <div className="mcp-row-summary mono" title={skills?.origin ?? server.summary}>
                          {skills?.origin ?? server.summary}
                        </div>
                        {timeouts && <div className="mcp-hint">{timeouts}</div>}
                        {skills && (
                          <button type="button" className="button button-quiet mcp-discovery-button"
                            aria-haspopup="dialog"
                            aria-label={`Review skill discovery for ${server.name}, currently ${server.skills ? 'on' : 'off'}`}
                            disabled={rowControlsDisabled || discoveryBlocked}
                            onClick={(event) => {
                              if (event.detail > 1 || rowControlsDisabled || discoveryBlocked) return;
                              discoveryTrigger.current = event.currentTarget;
                              setActionError(null);
                              setDiscovery(skills);
                            }}>
                            Skill discovery <Badge tone={server.skills ? 'ok' : 'muted'}>{server.skills ? 'On' : 'Off'}</Badge>
                            <ChevronDown size={12} aria-hidden="true" />
                          </button>
                        )}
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
                        {server.enabled && (
                          <div
                            className="mcp-row-caps muted"
                            data-testid={`mcp-capabilities-${server.name}`}
                          >
                            {server.connected ? (
                              <>
                                <span>
                                  {server.tool_count}{' '}
                                  {server.tool_count === 1 ? 'tool' : 'tools'}
                                </span>
                                <span>
                                  · {server.prompt_count}{' '}
                                  {server.prompt_count === 1 ? 'prompt' : 'prompts'}
                                </span>
                                <span>
                                  · {server.resource_count}{' '}
                                  {server.resource_count === 1 ? 'resource' : 'resources'}
                                  {server.resource_template_count > 0
                                    ? ` (+${server.resource_template_count} templates)`
                                    : ''}
                                </span>
                                {server.has_instructions && <span>· server instructions</span>}
                              </>
                            ) : (
                              <span>Not connected</span>
                            )}
                          </div>
                        )}
                        {server.transport === 'http' &&
                          server.auth !== 'none' &&
                          (server.enabled || server.auth === 'authorized') && (
                          <McpAuthLine
                            server={server}
                            label={mcpAuthLabel(server.auth)}
                            actionError={authErrors[server.name] ?? null}
                            canSignIn={mcpOAuthSignInAvailable(server)}
                            busy={pendingAuth === server.name || server.auth === 'pending'}
                            blocked={authActionBlocked}
                            onSignIn={() => void startSignIn(server)}
                            onRetry={() => void retryAuth(server)}
                            onSignOut={() => void signOut(server)}
                          />
                        )}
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
                                ? server.skills ? 'Disable globally and turn off skill discovery' : 'Disable globally'
                                : 'Enable globally'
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
          {discovery && (discoveryCurrent || discoveryPending) && (
            <McpSkillsReview review={discovery} pending={discoveryPending}
              onCancel={() => { if (!discoveryRequest.current) setDiscovery(null); }}
              onConfirm={() => void confirmDiscovery()} />
          )}
          {editing !== null && (editing.mode === 'add' || editingRow !== null) && (
            <McpServerModal
              key={editing.mode === 'edit' ? `edit:${editing.name}` : 'add'}
              server={editing.mode === 'edit' ? editingRow : null}
              existing={servers}
              timeoutDefaults={overview?.mcp_timeout_defaults}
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
              key={importPreview.review_id}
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

/**
 * T67: OAuth status + actions for one HTTP MCP server row.
 *
 * * `needs_auth` → `Sign-in required` + **Sign in**;
 * * `pending` → spinner + `Signing in…` (finish in the browser);
 * * `authorized` → **Authorized** badge + **Sign out** (+ **Reconnect** when the
 *   server is not connected, for example a sign-in that completed while a turn
 *   was running);
 * * `error` → clean message + **Retry**.
 *
 * Tokens and the client secret never appear here — the host sends only
 * `auth`/`auth_message`.
 */
function McpAuthLine({
  server,
  label,
  actionError,
  canSignIn,
  busy,
  blocked,
  onSignIn,
  onRetry,
  onSignOut,
}: {
  server: McpServerSetting;
  label: string | null;
  actionError: string | null;
  canSignIn: boolean;
  busy: boolean;
  blocked: boolean;
  onSignIn: () => void;
  onRetry: () => void;
  onSignOut: () => void;
}) {
  const message = server.auth === 'error' ? (server.auth_message ?? actionError ?? 'Sign-in failed.') : null;
  const inlineError = server.auth !== 'error' ? actionError : null;
  return (
    <div
      className={`mcp-auth-line is-${server.auth}`}
      data-testid={`mcp-auth-${server.name}`}
      data-auth={server.auth}
    >
      {server.auth === 'authorized' && (
        <Badge tone="ok">
          <KeyRound size={11} aria-hidden="true" /> {label ?? 'Authorized'}
        </Badge>
      )}
      {server.auth === 'pending' && (
        <span className="mcp-auth-pending" role="status">
          <Spinner size={12} />
          {label ?? 'Signing in…'}
          <span className="muted">Finish in your browser.</span>
        </span>
      )}
      {server.auth === 'needs_auth' && <span className="mcp-auth-label">{label ?? 'Sign-in required'}</span>}
      {message !== null && (
        <span className="mcp-auth-error" role="alert">
          {message}
        </span>
      )}
      {inlineError !== null && (
        <span className="mcp-auth-error" role="alert">
          {inlineError}
        </span>
      )}
      {server.auth === 'needs_auth' && (
        <button
          type="button"
          className="button button-quiet mcp-auth-action"
          onClick={onSignIn}
          disabled={blocked || !canSignIn}
          title={canSignIn ? `Sign in to ${server.name}` : 'OAuth is disabled for this server'}
        >
          {busy ? <Spinner size={12} /> : <LogIn size={13} aria-hidden="true" />}
          Sign in
        </button>
      )}
      {server.auth === 'error' && (
        <button
          type="button"
          className="button button-quiet mcp-auth-action"
          onClick={onRetry}
          disabled={blocked || !canSignIn}
          title={`Retry the sign-in for ${server.name}`}
        >
          {busy ? <Spinner size={12} /> : <RotateCcw size={13} aria-hidden="true" />}
          Retry
        </button>
      )}
      {server.auth === 'authorized' && (
        <>
          {!server.connected && server.enabled && (
            <button
              type="button"
              className="button button-quiet mcp-auth-action"
              onClick={onRetry}
              disabled={blocked}
              title={`Reconnect ${server.name} with the stored token`}
            >
              {busy ? <Spinner size={12} /> : <RefreshCw size={13} aria-hidden="true" />}
              Reconnect
            </button>
          )}
          <button
            type="button"
            className="button button-quiet mcp-auth-action mcp-auth-signout"
            onClick={onSignOut}
            disabled={blocked}
            title={`Sign out of ${server.name} and delete its stored tokens`}
          >
            {busy ? <Spinner size={12} /> : <LogOut size={13} aria-hidden="true" />}
            Sign out
          </button>
        </>
      )}
    </div>
  );
}

type ShortcutActionRow = Extract<KeymapRow, { kind: 'action' }>;
type ShortcutFixedRow = Extract<KeymapRow, { kind: 'fixed' }>;

interface ShortcutRecording {
  expected: KeymapOverrides;
  actionId: KeymapActionId;
  /** `replace` re-records an existing chord; `add` appends another chord. */
  mode: 'replace' | 'add';
  /** Slot being replaced in `replace` mode (`null` when adding). */
  index: number | null;
  /**
   * Edit on a multi-chord action replaces *all* of its chords with the one
   * recorded chord; a keycap click replaces just that slot.
   */
  replaceAll: boolean;
  /** Only an explicitly chosen sequence waits for more keys and a Save. */
  strokes?: string[];
}

function afterPaint(callback: () => void): void {
  if (typeof window !== 'undefined' && typeof window.requestAnimationFrame === 'function') {
    window.requestAnimationFrame(() => callback());
  } else if (typeof window !== 'undefined') {
    window.setTimeout(callback, 0);
  }
}

/**
 * T39/T50 Settings → Shortcuts: a real editable keymap editor for the
 * shortcuts App's global keydown handler actually resolves. Edit/click a
 * keycap to record a replacement, Add adds another chord (up to 4), each
 * keycap has a small × remove control that deletes just that chord (removing
 * the last one unbinds the action), Unbind clears the action, Reset restores
 * its platform default, Reset all clears every override. Recording captures
 * the next chord on window (capture phase, so the shell handler never sees
 * it); Esc cancels, Backspace/Delete unbinds. Invalid/reserved/conflicting
 * chords never update settings on capture. Safe conflicts can be moved by
 * explicit confirmation. Fixed rows have no edit controls. Changes
 * persist immediately through the existing validated UI preferences
 * (`keymapOverrides`).
 */
export function ShortcutsPanel({
  preferences,
  onChangePreferences,
}: {
  preferences: Pick<UiPreferences, 'keymapOverrides'>;
  onChangePreferences: SaveShortcuts;
}) {
  const isMac = detectMacPlatform();
  const overrides: KeymapOverrides = preferences.keymapOverrides ?? {};
  const filterField = useRef<HTMLInputElement>(null);
  const [filter, setFilter] = useState<ShortcutFilter>({ text: '' });
  const allGroups = useMemo(() => shortcutGroups(isMac, overrides), [isMac, overrides]);
  const groups = useMemo(() => filterShortcutGroups(allGroups, filter, isMac), [allGroups, filter, isMac]);
  const sequences = useMemo(() => allGroups.flatMap(group => group.rows.flatMap(row =>
    row.kind === 'action' ? row.bindings.filter(key => key.includes(' ')) : [])), [allGroups]);
  const matches = groups.reduce((total, group) => total + group.rows.length, 0);
  const customCount = useMemo(() => customizedActionCount(overrides, isMac), [isMac, overrides]);
  const [recording, setRecording] = useState<ShortcutRecording | null>(null);
  const [error, setError] = useState<{
    actionId: KeymapActionId;
    message: string;
    move?: ShortcutMove;
  } | null>(null);
  const move = error?.move;
  const rowRefs = useRef(new Map<KeymapActionId, HTMLDivElement>());
  // Always read the latest persisted overrides inside the capture listener so
  // a quick second recording never validates against a stale map.
  const overridesRef = useRef(overrides);
  overridesRef.current = overrides;

  function restoreRowFocus(callback: () => void): void {
    const prior = document.activeElement;
    afterPaint(() => {
      // Never take focus back from a newer interaction or recorder.
      const current = document.activeElement;
      if (current && current !== document.body &&
          (current !== prior || current.closest('.shortcut-row.is-recording'))) return;
      callback();
    });
  }

  function focusRowControl(actionId: KeymapActionId, selector: string): void {
    restoreRowFocus(() => {
      const row = rowRefs.current.get(actionId);
      // Recording or unbinding a key may remove this row from a filtered list.
      const target = row?.querySelector<HTMLButtonElement>(selector) ?? filterField.current;
      target?.focus();
    });
  }

  function reportFailure(actionId: KeymapActionId | null, stale: boolean) {
    const message = stale
      ? 'Shortcuts changed. Review the current bindings before trying again.'
      : 'Could not save shortcuts. Your bindings are unchanged.';
    setRecording(null);
    setError(actionId === null ? null : { actionId, message });
    emitToast('error', message);
  }

  function save(actionId: KeymapActionId | null, next: KeymapOverrides, expected = overridesRef.current) {
    try {
      const failure = onChangePreferences({ keymapOverrides: next }, expected);
      if (!failure) return true;
      reportFailure(actionId, failure === 'stale');
    } catch {
      reportFailure(actionId, false);
    }
    return false;
  }

  function moveShortcut(offer: ShortcutMove) {
    if (!recording || move !== offer || recording.actionId !== offer.target) return;
    const next = confirmShortcutMove(overridesRef.current, offer, isMac);
    if (!next) {
      reportFailure(offer.target, true);
      return;
    }
    if (!save(offer.target, next, recording.expected)) return;
    setRecording(null);
    setError(null);
    emitToast('info', 'Shortcut moved.');
    focusRowControl(offer.target, '[data-shortcut-edit]');
  }

  function startRecording(
    actionId: KeymapActionId,
    mode: 'replace' | 'add',
    index: number | null,
    replaceAll = false,
    sequence = false,
  ): void {
    setError(null);
    const expected = sanitizeKeymapOverrides(overridesRef.current, isMac);
    // Keep the stable row focused before the button is replaced. A pending
    // Settings search reveal must not steal the first key or stop recording.
    rowRefs.current.get(actionId)?.focus({ preventScroll: true });
    setRecording({ actionId, mode, index, replaceAll, expected, strokes: sequence ? [] : undefined });
  }

  function cancelRecording(): void {
    const target = recording?.actionId ?? null;
    setRecording(null);
    setError(null);
    if (target !== null) focusRowControl(target, '[data-shortcut-edit]');
  }

  function unbindAction(actionId: KeymapActionId): void {
    setRecording(null);
    setError(null);
    if (!save(actionId, unbindKeymapAction(overridesRef.current, actionId))) return;
    focusRowControl(actionId, '[data-shortcut-edit]');
  }

  function resetAction(actionId: KeymapActionId): void {
    setRecording(null);
    const conflict = keymapResetConflict(overridesRef.current, actionId, isMac);
    if (conflict) {
      setError({ actionId, message: conflict });
      emitToast('error', conflict);
      return;
    }
    setError(null);
    if (!save(actionId, resetKeymapAction(overridesRef.current, actionId))) return;
    focusRowControl(actionId, '[data-shortcut-edit]');
  }

  /**
   * T50 per-chord delete: drop exactly one chord from the action's effective
   * bindings. Removing the last remaining chord unbinds the action (same
   * override as Unbind); removing one of several leaves the others in place.
   * Focus stays in the row — on the remove control now at the same slot, else
   * the last remaining remove control, else the row's Record/Edit button.
   */
  function removeChord(actionId: KeymapActionId, index: number): void {
    const result = removeKeymapChord(overridesRef.current, actionId, index, isMac);
    if (!result.ok) {
      setError({ actionId, message: result.issue.message });
      emitToast('error', result.issue.message);
      return;
    }
    setRecording(null);
    setError(null);
    if (!save(actionId, result.overrides)) return;
    const remaining = effectiveKeymap(result.overrides, isMac).bindings[actionId];
    restoreRowFocus(() => {
      const row = rowRefs.current.get(actionId);
      if (row === undefined) {
        filterField.current?.focus();
        return;
      }
      if (remaining.length === 0) {
        row.querySelector<HTMLButtonElement>('[data-shortcut-edit]')?.focus();
        return;
      }
      const slot = Math.min(index, remaining.length - 1);
      row
        .querySelector<HTMLButtonElement>(`[data-shortcut-remove="${actionId}:${slot}"]`)
        ?.focus();
    });
  }

  function resetAll(): void {
    setRecording(null);
    setError(null);
    if (!save(null, {})) return;
    emitToast('info', 'Shortcuts reset to their defaults.');
  }

  function finishRecording(capture: ShortcutRecording, chord: string) {
    const { actionId, mode, index, replaceAll, expected } = capture;
    // Edit on a multi-chord action replaces all its chords; a keycap click
    // replaces one slot; Add appends another chord (up to four).
    const result =
      mode === 'replace' && replaceAll
        ? setKeymapActionChord(overridesRef.current, actionId, chord, isMac)
        : applyKeymapChord(
            overridesRef.current,
            actionId,
            chord,
            mode === 'replace' ? index : null,
            isMac,
          );
    if (!result.ok) {
      // A move changes just one slot. Even Edit on a multi-key target
      // preserves its alternatives and explicitly names the replaced key.
      const offer = result.issue.kind === 'conflict'
        ? previewShortcutMove(overridesRef.current, actionId, chord, mode === 'add' ? null : index, isMac)
        : null;
      const message = offer?.description ?? result.issue.message;
      setError({ actionId, message, move: offer ?? undefined });
      emitToast('error', message);
      return;
    }
    setRecording(null);
    setError(null);
    if (!save(actionId, result.overrides, expected)) return;
    focusRowControl(actionId, '[data-shortcut-edit]');
  }

  // While recording, capture the next chord before anything else (including
  // App's global keydown listener) can see it. The listener is registered in
  // the capture phase on window; stopPropagation + preventDefault keep the
  // pressed keys from reaching the shell, a focused button or the WebView.
  useEffect(() => {
    if (recording === null) return;
    const { actionId, strokes, expected } = recording;
    if (JSON.stringify(sanitizeKeymapOverrides(overridesRef.current, isMac)) !== JSON.stringify(expected)) {
      reportFailure(actionId, true);
      return;
    }
    function dismiss() {
      setRecording(null);
      setError(null);
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (document.querySelector('[aria-modal="true"]') ||
          (event.target instanceof Element && event.target !== document.body &&
           !rowRefs.current.get(actionId)?.contains(event.target))) {
        dismiss();
        return;
      }
      if (event.isComposing || event.keyCode === 229 || event.getModifierState?.('AltGraph') ||
          /^(Dead|Process|Unidentified|AltGraph|Compose)$/.test(event.key)) {
        dismiss();
        return;
      }
      const plain = !event.metaKey && !event.ctrlKey && !event.altKey;
      if ((move || strokes) && plain && !event.repeat) {
        // Leave native Tab order and deliberate button activation available.
        // Never treat the conflicting chord or a held Enter as confirmation.
        if (event.key === 'Tab') return;
        if ((event.key === 'Enter' || event.key === ' ') && !event.shiftKey &&
            event.target instanceof HTMLButtonElement && event.target === document.activeElement &&
            event.target.matches('[data-shortcut-move], [data-shortcut-cancel], [data-sequence-save]')) return;
      }
      if (strokes && (event.altKey || (!isMac && event.metaKey))) {
        dismiss();
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (event.key === 'Escape') {
        setRecording(null);
        setError(null);
        focusRowControl(actionId, '[data-shortcut-edit]');
        return;
      }
      if (strokes) {
        if (/^(Shift|Control|Alt|Meta)$/.test(event.key)) return;
        if (plain && !event.shiftKey && event.key === 'Enter') {
          if (strokes.length >= 2 && !move) finishRecording(recording, strokes.join(' '));
          return;
        }
        if (plain && !event.shiftKey && (event.key === 'Backspace' || event.key === 'Delete')) {
          setError(null);
          setRecording({ ...recording, strokes: strokes.slice(0, -1) });
          return;
        }
        const stroke = chordFromEvent(event, isMac);
        if (!stroke || !validSequenceStroke(stroke, isMac)) {
          setError({ actionId, message: 'Choose a shortcut that leaves typing, editing and system keys available.' });
        } else if (strokes.length >= MAX_SEQUENCE_STROKES) {
          setError({ actionId, message: 'Four keys recorded. Save the sequence or remove a key with Backspace.' });
        } else {
          setError(null);
          setRecording({ ...recording, strokes: [...strokes, stroke] });
        }
        return;
      }
      if (
        (event.key === 'Backspace' || event.key === 'Delete') &&
        !event.metaKey &&
        !event.ctrlKey &&
        !event.altKey &&
        !event.shiftKey
      ) {
        setRecording(null);
        setError(null);
        // Backspace dismisses a move review without unbinding either command.
        if (!move && !save(actionId, unbindKeymapAction(overridesRef.current, actionId), expected)) return;
        focusRowControl(actionId, '[data-shortcut-edit]');
        return;
      }
      const chord = chordFromEvent(event, isMac);
      // Pure modifier presses (and keys the browser cannot identify) are not
      // chords; keep recording so the user can finish the combination.
      if (chord === null) return;
      finishRecording(recording, chord);
    };
    const outside = (event: Event) => {
      if (event.target instanceof Node && !rowRefs.current.get(actionId)?.contains(event.target)) dismiss();
    };
    if (strokes) {
      window.addEventListener('compositionstart', dismiss, true);
      window.addEventListener('pointerdown', outside, true);
      window.addEventListener('focusin', outside, true);
    }
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('blur', dismiss);
    document.addEventListener('visibilitychange', dismiss);
    return () => {
      window.removeEventListener('compositionstart', dismiss, true);
      window.removeEventListener('pointerdown', outside, true);
      window.removeEventListener('focusin', outside, true);
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('blur', dismiss);
      document.removeEventListener('visibilitychange', dismiss);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [recording, move, isMac, onChangePreferences, overrides]);

  function renderActionRow(row: ShortcutActionRow) {
    const { action, bindings, keys, changed } = row;
    const isRecording = recording !== null && recording.actionId === action.id;
    const replaceAll = isRecording && recording.replaceAll;
    const replaceIndex =
      isRecording && recording.mode === 'replace' && !replaceAll ? recording.index : null;
    const adding = isRecording && recording.mode === 'add';
    const strokes = isRecording ? recording.strokes : undefined;
    const recordingKeys = strokes ? (
      <span className="shortcut-sequence-keys" data-sequence-strokes={action.id}>
        {strokes.length ? strokes.map((stroke, step) => <kbd key={step}>{formatChord(stroke, isMac)}</kbd>) : 'First key…'}
      </span>
    ) : <><Spinner size={11} /> Recording…</>;
    const rowError = error !== null && error.actionId === action.id ? error.message : null;
    return (
      <div
        key={action.id}
        ref={(node) => {
          if (node !== null) rowRefs.current.set(action.id, node);
          else rowRefs.current.delete(action.id);
        }}
        className={`shortcut-row shortcut-edit-row${isRecording ? ' is-recording' : ''}${changed ? ' is-changed' : ''}`}
        data-shortcut-row={action.id}
        tabIndex={-1}
        aria-label={action.label}
      >
        <div className="shortcut-copy">
          <div className="shortcut-label-line">
            <span className="shortcut-label">{action.label}</span>
            {changed && (
              <Badge tone="info" title="Different from the default shortcut">
                Custom
              </Badge>
            )}
            {isRecording && <Badge tone="warn">Recording</Badge>}
          </div>
          <div className="shortcut-description">{action.description}</div>
        </div>
        <div className="shortcut-controls">
          <div className="shortcut-keys">
            {replaceAll ? (
              <span className="shortcut-key is-recording" role="status">
                {recordingKeys}
              </span>
            ) : (
              <>
                {bindings.length === 0 && !isRecording && (
                  <span className="shortcut-unbound">Not bound</span>
                )}
                {bindings.map((chord, index) => {
                  if (replaceIndex === index) {
                    return (
                      <span
                        key={`recording-${index}`}
                        className="shortcut-key is-recording"
                        role="status"
                      >
                        {recordingKeys}
                      </span>
                    );
                  }
                  const keyLabel = keys[index] ?? chord;
                  return (
                    <span key={`${chord}-${index}`} className="shortcut-chord-edit">
                      <button
                        type="button"
                        className="shortcut-key shortcut-key-button"
                        data-shortcut-keycap={`${action.id}:${index}`}
                        aria-label={`Change ${action.label} shortcut ${keyLabel}`}
                        title={`Click to record a replacement for ${action.label}`}
                        onClick={() => startRecording(action.id, 'replace', index, false, chord.includes(' '))}
                      >
                        {keyLabel}
                      </button>
                      {!isRecording && (
                        <button
                          type="button"
                          className="shortcut-chord-remove"
                          data-shortcut-remove={`${action.id}:${index}`}
                          aria-label={`Remove ${keyLabel} from ${action.label}`}
                          title={`Remove ${keyLabel} from ${action.label}`}
                          onClick={() => removeChord(action.id, index)}
                        >
                          <X size={10} aria-hidden="true" />
                        </button>
                      )}
                    </span>
                  );
                })}
                {adding && (
                  <span className="shortcut-key is-recording" role="status">
                    {recordingKeys}
                  </span>
                )}
              </>
            )}
          </div>
          {isRecording ? (
            <div className="shortcut-actions">
              <span className="shortcut-recording-hint" role="status">
                {move
                  ? 'Review the move below, press another shortcut or cancel.'
                  : strokes
                  ? '2–4 keys · Enter saves · Backspace removes a key · Esc cancels'
                  : replaceAll
                  ? 'Press keys… · replaces all chords for this action · Esc cancels'
                  : 'Press keys… · Esc cancels · Backspace unbinds'}
              </span>
              {strokes && !move && (
                <button type="button" className="button button-primary shortcut-action-btn"
                  data-sequence-save={action.id} disabled={strokes.length < 2}
                  onClick={() => finishRecording(recording, strokes.join(' '))}>
                  Save sequence
                </button>
              )}
              <button
                type="button"
                className="button button-quiet shortcut-action-btn"
                data-shortcut-cancel
                onClick={cancelRecording}
              >
                Cancel
              </button>
            </div>
          ) : (
            <div className="shortcut-actions">
              <button
                type="button"
                className="button shortcut-action-btn"
                data-shortcut-edit={action.id}
                aria-label={`${bindings.length === 0 ? 'Record' : 'Edit'} ${action.label} shortcut`}
                title="Record a new shortcut chord"
                onClick={() =>
                  startRecording(
                    action.id,
                    bindings.length === 0 ? 'add' : 'replace',
                    bindings.length === 0 ? null : 0,
                    bindings.length > 1,
                  )
                }
              >
                <Pencil size={12} aria-hidden="true" />
                {bindings.length === 0 ? 'Record' : 'Edit'}
              </button>
              {canBindSequence(action.id) && bindings.length < MAX_CHORDS_PER_ACTION && (
                <button type="button" className="button shortcut-action-btn" data-shortcut-sequence={action.id}
                  aria-label={`Add a sequence for ${action.label}`} title="Record two to four keys in order"
                  onClick={() => startRecording(action.id, 'add', null, false, true)}>
                  Sequence
                </button>
              )}
              {action.id !== 'terminalLeader' && bindings.length < MAX_CHORDS_PER_ACTION && (
                <button
                  type="button"
                  className="button shortcut-action-btn"
                  data-shortcut-add={action.id}
                  aria-label={`Add another shortcut for ${action.label}`}
                  title={`Add another shortcut for ${action.label} (up to ${MAX_CHORDS_PER_ACTION})`}
                  onClick={() => startRecording(action.id, 'add', null, false)}
                >
                  <Plus size={12} aria-hidden="true" />
                  Add
                </button>
              )}
              {bindings.length > 0 && (
                <button
                  type="button"
                  className="button button-quiet shortcut-action-btn"
                  data-shortcut-unbind={action.id}
                  aria-label={`Unbind ${action.label}`}
                  title={`Unbind ${action.label} — no keyboard shortcut`}
                  onClick={() => unbindAction(action.id)}
                >
                  <X size={12} aria-hidden="true" />
                  Unbind
                </button>
              )}
              {changed && (
                <button
                  type="button"
                  className="button button-quiet shortcut-action-btn"
                  data-shortcut-reset={action.id}
                  aria-label={`Reset ${action.label} to its default`}
                  title={`Reset ${action.label} to its platform default`}
                  onClick={() => resetAction(action.id)}
                >
                  <RotateCcw size={12} aria-hidden="true" />
                  Reset
                </button>
              )}
            </div>
          )}
        </div>
        {rowError !== null && (
          <div className={move ? 'shortcut-move' : 'shortcut-error'} data-shortcut-error={action.id}>
            <span role="alert" id={'shortcut-feedback-' + action.id}>{rowError}</span>
            {isRecording && move && (
              <button type="button" className="button shortcut-action-btn"
                data-shortcut-move={action.id}
                aria-describedby={'shortcut-feedback-' + action.id}
                onClick={() => moveShortcut(move)}>
                Move shortcut
              </button>
            )}
          </div>
        )}
      </div>
    );
  }

  function renderFixedRow(row: ShortcutFixedRow) {
    return (
      <div
        key={row.id}
        className="shortcut-row shortcut-fixed-row"
        data-shortcut-row={`fixed:${row.id}`}
      >
        <div className="shortcut-copy">
          <div className="shortcut-label-line">
            <span className="shortcut-label">{row.label}</span>
            <Badge title="Fixed shortcut — context-local or reserved; not editable here">Fixed</Badge>
          </div>
          <div className="shortcut-description">{row.description}</div>
        </div>
        <div className="shortcut-keys">
          {row.keys.map((key, index) => (
            <span key={`${key}-${index}`} className="shortcut-chord">
              {index > 0 && (
                <span className="shortcut-or" aria-label="or">
                  or
                </span>
              )}
              <kbd className="shortcut-key">{key}</kbd>
            </span>
          ))}
        </div>
      </div>
    );
  }

  return (
    <section aria-labelledby="settings-shortcuts-title" className="shortcuts-editor">
      <SectionTitle>
        <span id="settings-shortcuts-title">Keyboard shortcuts</span>
      </SectionTitle>
      <div className="shortcuts-toolbar">
        <p className="shortcuts-intro">
          Select a keycap to replace it or <strong>Add</strong> another shortcut (up to {MAX_CHORDS_PER_ACTION}).
          {' '}Use <strong>Sequence</strong> for workbench navigation. Press two to four shortcuts in order,
          like F2 then F8, and save with Enter. Esc cancels. The × removes one shortcut.
          {' '}<strong>Fixed</strong> keys cannot be rebound.
        </p>
        <div className="shortcuts-toolbar-actions">
          <span className="shortcuts-custom-count" aria-live="polite">
            {customCount === 0 ? 'All defaults' : `${customCount} customized`}
          </span>
          <button
            type="button"
            className="button"
            onClick={resetAll}
            disabled={customCount === 0 || recording !== null}
            title="Restore every shortcut to its platform default"
            data-shortcut-reset-all
          >
            <RotateCcw size={13} aria-hidden="true" />
            Reset all
          </button>
        </div>
      </div>
      <ShortcutsFilter field={filterField} isMac={isMac} count={matches} query={filter} sequences={sequences}
        disabled={recording !== null} onFilter={setFilter} />
      <div className="shortcut-groups">
        {groups.map((group) => (
          <div
            key={group.id}
            className="card shortcut-group"
            aria-labelledby={`shortcut-${group.id}`}
          >
            <div className="card-body">
              <div className="shortcut-group-title" id={`shortcut-${group.id}`}>
                <Keyboard size={14} aria-hidden="true" />
                {group.title}
              </div>
              {group.id === 'composer' && !recording && 'text' in filter && !filter.text.trim() && (
                <ComposerShortcuts isMac={isMac} overrides={overrides}
                  onApply={(next, expected) => {
                    if (!save(null, next, expected)) return false;
                    setError(null);
                    emitToast('info', 'Enter shortcuts updated.');
                    return true;
                  }} />
              )}
              <div className="shortcut-list">
                {group.rows.map((row) =>
                  row.kind === 'action' ? renderActionRow(row) : renderFixedRow(row),
                )}
              </div>
              {group.note && <p className="shortcut-note">{group.note}</p>}
            </div>
          </div>
        ))}
      </div>
    </section>
  );
}
