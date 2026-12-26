// MCP server add/edit dialog + destructive remove confirmation (T13).
//
// Accessible dialogs matching the template modal styling (DeleteSessionModal /
// RenameSessionModal): Escape/backdrop cancel when not saving, focus is trapped
// inside, and initial focus goes to the first editable field (or Cancel for the
// destructive confirm). The form validates inline with the same rules as the
// Rust host; stored env/header values are never present in the form — existing
// keys show a masked "configured — leave blank to keep" placeholder, and
// removing a stored key sends an explicit removal list so the host deletes the
// secret. Save calls the App IPC handler and keeps the dialog open with an
// inline error when the host refuses.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { AlertTriangle, ChevronRight, KeyRound, Plus, Server, Trash2, X } from 'lucide-react';
import { pickMcpDirectory, type McpServerInput, type McpServerSetting, type McpTimeouts } from '../contract';
import {
  MCP_PHASES,
  mcpTimeoutSummary,
  readMcpTimeouts,
  sameMcpTimeouts,
  timeoutChange,
  timeoutDraft,
} from '../lib/mcpTimeouts';
import {
  MCP_PROTOCOL_OPTIONS,
  mcpAddRow,
  mcpFormFromServer,
  mcpFormHasErrors,
  mcpProtocolOption,
  mcpRemoveRow,
  mcpServerInputFromForm,
  mcpUpdateRow,
  validateMcpServerForm,
  type McpFormErrors,
  type McpFormRow,
  type McpServerFormState,
} from '../lib/settings';
import { ToggleSwitch } from './SettingsPages';
import { Badge, Spinner } from './ui';

function FieldError({ id, message }: { id: string; message: string | null }) {
  if (message === null) return null;
  return (
    <div id={id} className="mcp-field-error" role="alert">
      {message}
    </div>
  );
}

/**
 * Add (`server` null) or edit one global MCP server. `onSave` resolves with the
 * clean host error string, or `null` on success (the parent closes the dialog).
 */
export function McpServerModal({
  server,
  existing,
  timeoutDefaults,
  disabled = false,
  onCancel,
  onSave,
}: {
  /** The server being edited, or null to add a new one. */
  server: McpServerSetting | null;
  /** Current overview rows, used for name-collision validation. */
  existing: McpServerSetting[];
  timeoutDefaults?: McpTimeouts | null;
  /** True while the host is busy / an update is installing. */
  disabled?: boolean;
  onCancel: () => void;
  onSave: (input: McpServerInput) => Promise<string | null>;
}) {
  const editing = server !== null;
  const [form, setForm] = useState<McpServerFormState>(() => mcpFormFromServer(server));
  const [errors, setErrors] = useState<McpFormErrors | null>(null);
  const [serverError, setServerError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  // The form is keyed to one server. Never replace an override changed
  // by a settings refresh underneath an open editor.
  const liveTimeout = server === null ? {} : readMcpTimeouts(server.timeout);
  const [originalTimeout] = useState(liveTimeout);
  const [timeouts, setTimeouts] = useState(() => timeoutDraft(originalTimeout));
  const [timeoutsOpen, setTimeoutsOpen] = useState(false);
  const inherited = timeoutDefaults === undefined ? undefined : readMcpTimeouts(timeoutDefaults);
  const [originalDefaults] = useState(inherited);
  const legacy = originalDefaults === undefined && inherited === undefined;
  const timeoutIssue = !sameMcpTimeouts(originalDefaults, inherited) ||
    !sameMcpTimeouts(originalTimeout, liveTimeout)
    ? 'Timeout settings changed. Reopen this editor to review the current values.'
    : !legacy && (!inherited || !liveTimeout)
      ? 'Check the timeouts in your global MCP configuration before editing this server.'
      : null;
  const change = timeoutChange(timeouts, originalTimeout ?? {});
  const timeoutErrors = errors ? change.invalid : [];
  const focusTimeout = useRef<string | null>(null);
  useLayoutEffect(() => {
    const key = focusTimeout.current;
    if (timeoutsOpen && key) {
      focusTimeout.current = null;
      panelRef.current?.querySelector<HTMLInputElement>(`#mcp-timeout-${key}`)?.focus();
    }
  }, [errors, timeoutsOpen]);

  const nameRef = useRef<HTMLInputElement>(null);
  const commandRef = useRef<HTMLInputElement>(null);
  const cwdRef = useRef<HTMLInputElement>(null);
  const revision = useRef(0);
  useEffect(() => () => { revision.current += 1; }, [server]);
  const urlRef = useRef<HTMLInputElement>(null);
  const argsRef = useRef<HTMLTextAreaElement>(null);
  const rowSeqRef = useRef(0);
  const savingRef = useRef(saving);
  savingRef.current = saving;

  useDialogKeyboard(panelRef, {
    blocked: () => savingRef.current,
    onCancel,
  });

  useEffect(() => {
    const initial = revision.current;
    queueMicrotask(() => {
      if (revision.current !== initial) return;
      if (!editing) nameRef.current?.focus();
      else if (form.transport === 'http') urlRef.current?.focus();
      else commandRef.current?.focus();
    });
    // Initial focus only; the dialog lives for one open.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  async function chooseDirectory() {
    const ticket = ++revision.current;
    const selected = await pickMcpDirectory();
    if (selected && ticket === revision.current) patchForm({ cwd: selected });
  }

  function applyForm(next: McpServerFormState) {
    revision.current += 1;
    // Renew consent when the local launch target or its environment changes.
    if (next.command !== form.command || next.cwd !== form.cwd || next.argsText !== form.argsText ||
        next.envRows !== form.envRows || next.transport !== form.transport) {
      next = { ...next, shareCwd: false };
    }
    setForm(next);
    setServerError(null);
    if (errors !== null) setErrors(validateMcpServerForm(next, existing));
  }

  function updateRow(field: 'env' | 'header', id: string, patch: Partial<Pick<McpFormRow, 'key' | 'value'>>) {
    applyForm(mcpUpdateRow(form, field, id, patch));
  }

  function addRow(field: 'env' | 'header') {
    rowSeqRef.current += 1;
    applyForm(mcpAddRow(form, field, `${field}-new-${rowSeqRef.current}`));
  }

  function removeRow(field: 'env' | 'header', id: string) {
    applyForm(mcpRemoveRow(form, field, id));
  }

  function patchForm(patch: Partial<McpServerFormState>) {
    applyForm({ ...form, ...patch });
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saving || disabled || timeoutIssue) return;
    revision.current += 1;
    const nextErrors = validateMcpServerForm(form, existing);
    setErrors(nextErrors);
    if (mcpFormHasErrors(nextErrors)) {
      const target = nextErrors.name
        ? nameRef.current
        : nextErrors.command
          ? commandRef.current
          : nextErrors.url
            ? urlRef.current
            : nextErrors.args
              ? argsRef.current
              : nextErrors.cwd
                ? cwdRef.current
                : null;
      (target ?? panelRef.current)?.focus();
      return;
    }
    if (inherited && change.invalid.length) {
      focusTimeout.current = change.invalid[0] ?? null;
      setTimeoutsOpen(true);
      return;
    }
    setServerError(null);
    setSaving(true);
    const input = mcpServerInputFromForm(form);
    if (inherited && change.timeout) input.timeout = change.timeout;
    const error = await onSave(input);
    if (error !== null) {
      setServerError(error);
      setSaving(false);
    }
  }

  const isStdio = form.transport === 'stdio';
  const envError = errors?.env ?? null;
  const headerError = errors?.headers ?? null;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !saving) onCancel();
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog mcp-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="mcp-dialog-title"
        aria-describedby="mcp-dialog-desc"
        tabIndex={-1}
      >
        <div className="mcp-dialog-heading">
          <span className="mcp-dialog-icon" aria-hidden="true">
            {editing ? <KeyRound size={16} /> : <Server size={16} />}
          </span>
          <div>
            <h3 id="mcp-dialog-title">{editing ? 'Edit MCP server' : 'Add MCP server'}</h3>
            <p id="mcp-dialog-desc" className="muted">
              {editing ? 'Changes apply live.' : 'Connect a stdio process or HTTP endpoint.'}
              {server?.skills && ' Saving turns off skill discovery. You can review it again after saving.'}
            </p>
          </div>
        </div>

        <form className="mcp-form" onSubmit={submit} noValidate>
          <label className="settings-field mcp-field" htmlFor="mcp-name">
            <span>
              Name <span className="mcp-required" aria-hidden="true">*</span>
            </span>
            <input
              ref={nameRef}
              id="mcp-name"
              className="text-input mono"
              type="text"
              value={form.name}
              onChange={(event) => patchForm({ name: event.target.value })}
              placeholder="e.g. linear or local-tools"
              spellCheck={false}
              autoComplete="off"
              autoCapitalize="off"
              disabled={saving || editing}
              aria-invalid={errors?.name ? 'true' : undefined}
              aria-describedby="mcp-name-hint mcp-name-error"
            />
            <span id="mcp-name-hint" className="muted mcp-hint">
              {editing
                ? 'Server names are config keys and cannot be renamed here.'
                : 'Lowercase slug: letters, numbers, `-` or `_`. It becomes the tool namespace prefix.'}
            </span>
            <FieldError id="mcp-name-error" message={errors?.name ?? null} />
          </label>

          <div className="settings-field mcp-field">
            <span id="mcp-transport-label">Transport</span>
            <div
              className="mcp-transport-group"
              role="radiogroup"
              aria-labelledby="mcp-transport-label"
            >
              {(
                [
                  {
                    value: 'stdio',
                    title: 'stdio',
                    hint: 'Local command over stdin/stdout',
                  },
                  {
                    value: 'http',
                    title: 'HTTP',
                    hint: 'Streamable HTTP endpoint',
                  },
                ] as const
              ).map((option) => {
                const selected = form.transport === option.value;
                return (
                  <label
                    key={option.value}
                    className={`mcp-transport-option${selected ? ' is-active' : ''}`}
                  >
                    <input
                      type="radio"
                      name="mcp-transport"
                      value={option.value}
                      checked={selected}
                      onChange={() => patchForm({ transport: option.value })}
                      disabled={saving}
                    />
                    <span className="mcp-transport-copy">
                      <span className="mcp-transport-title">
                        {option.title}
                        {selected && <Badge tone="muted">selected</Badge>}
                      </span>
                      <span className="muted mcp-transport-hint">{option.hint}</span>
                    </span>
                  </label>
                );
              })}
            </div>
          </div>

          <div className="settings-field mcp-field">
            <label htmlFor="mcp-protocol">Protocol</label>
            <select
              id="mcp-protocol"
              className="settings-select"
              value={form.protocol ?? ''}
              disabled={saving || disabled}
              aria-describedby="mcp-protocol-hint"
              onChange={(event) => {
                const protocol = MCP_PROTOCOL_OPTIONS.find((option) => option.id === event.target.value);
                if (protocol) patchForm({ protocol: protocol.id });
                else if (server && !server.protocol && !event.target.value) patchForm({ protocol: undefined });
              }}
            >
              {server && !server.protocol && <option value="">Compatibility</option>}
              {MCP_PROTOCOL_OPTIONS.map(({ id, label }) => (
                <option key={id} value={id}>{label}</option>
              ))}
            </select>
            <span id="mcp-protocol-hint" className="muted mcp-hint" role="status">
              {mcpProtocolOption(form.protocol).hint}
            </span>
          </div>

          {isStdio ? (
            <>
              <label className="settings-field mcp-field" htmlFor="mcp-command">
                <span>
                  Command <span className="mcp-required" aria-hidden="true">*</span>
                </span>
                <input
                  ref={commandRef}
                  id="mcp-command"
                  className="text-input mono"
                  type="text"
                  value={form.command}
                  onChange={(event) => patchForm({ command: event.target.value })}
                  placeholder="npx"
                  spellCheck={false}
                  autoComplete="off"
                  autoCapitalize="off"
                  disabled={saving}
                  aria-invalid={errors?.command ? 'true' : undefined}
                  aria-describedby="mcp-command-hint mcp-command-error"
                />
                <span id="mcp-command-hint" className="muted mcp-hint">
                  Runs as a child process. Provider <code>*_API_KEY</code> variables are scrubbed
                  from its environment and only your configured variables are added.
                </span>
                <FieldError id="mcp-command-error" message={errors?.command ?? null} />
              </label>

              <label className="settings-field mcp-field" htmlFor="mcp-args">
                <span>Arguments</span>
                <textarea
                  ref={argsRef}
                  id="mcp-args"
                  className="text-input mono mcp-args"
                  value={form.argsText}
                  onChange={(event) => patchForm({ argsText: event.target.value })}
                  placeholder={'-y\n@linear/mcp-server\n--stdio'}
                  rows={3}
                  spellCheck={false}
                  autoComplete="off"
                  autoCapitalize="off"
                  disabled={saving}
                  aria-invalid={errors?.args ? 'true' : undefined}
                  aria-describedby="mcp-args-hint mcp-args-error"
                />
                <span id="mcp-args-hint" className="muted mcp-hint">
                  One argument per line; blank lines are ignored.
                </span>
                <FieldError id="mcp-args-error" message={errors?.args ?? null} />
              </label>

              <div className="settings-field mcp-field">
                <label htmlFor="mcp-directory">Working directory</label>
                <div className="mcp-directory">
                  <input
                    ref={cwdRef}
                    id="mcp-directory"
                    className="text-input mono"
                    value={form.cwd}
                    onChange={(event) => patchForm({ cwd: event.target.value })}
                    placeholder="Use the app’s launch directory"
                    autoComplete="off"
                    autoCapitalize="off"
                    spellCheck={false}
                    disabled={saving}
                    aria-invalid={errors?.cwd ? 'true' : undefined}
                    aria-describedby="mcp-directory-hint mcp-directory-error"
                  />
                  <button type="button" className="button" onClick={() => void chooseDirectory()} disabled={saving}>
                    Browse…
                  </button>
                </div>
                <span id="mcp-directory-hint" className="muted mcp-hint">
                  This command starts here for every project. Only choose a folder you trust.
                </span>
                <FieldError id="mcp-directory-error" message={errors?.cwd ?? null} />
              </div>

              <div className="mcp-enabled-row">
                <div>
                  <div className="settings-card-title">Share as MCP root</div>
                  <p id="mcp-root-hint" className="muted mcp-hint">
                    {form.cwd
                      ? 'The server can request this path and may use it to decide which files to open. This setting does not sandbox the process.'
                      : 'Choose a working directory to share its path with this server.'}
                  </p>
                </div>
                <ToggleSwitch
                  checked={form.shareCwd}
                  onChange={(next) => patchForm({ shareCwd: next })}
                  label="Share as MCP root"
                  descriptionId="mcp-root-hint"
                  disabled={saving || (!form.cwd && !form.shareCwd)}
                />
              </div>
            </>
          ) : (
            <label className="settings-field mcp-field" htmlFor="mcp-url">
              <span>
                URL <span className="mcp-required" aria-hidden="true">*</span>
              </span>
              <input
                ref={urlRef}
                id="mcp-url"
                className="text-input mono"
                type="url"
                value={form.url}
                onChange={(event) => patchForm({ url: event.target.value })}
                placeholder="https://mcp.example.com/mcp"
                spellCheck={false}
                autoComplete="off"
                autoCapitalize="off"
                disabled={saving}
                aria-invalid={errors?.url ? 'true' : undefined}
                aria-describedby="mcp-url-hint mcp-url-error"
              />
              <span id="mcp-url-hint" className="muted mcp-hint">
                Streamable HTTP. <code>http://</code> for local; <code>https://</code> for remote.
              </span>
              <FieldError id="mcp-url-error" message={errors?.url ?? null} />
            </label>
          )}

          {isStdio ? (
            <KeyValueSection
              id="mcp-env-section"
              title="Environment variables"
              description="Stored in global config. Values are never shown again; leave blank to keep."
              placeholder="Add variable"
              addLabel="Add variable"
              nameLabel="Environment variable"
              field="env"
              rows={form.envRows}
              error={envError}
              saving={saving}
              onAdd={() => addRow('env')}
              onUpdate={(id, patch) => updateRow('env', id, patch)}
              onRemove={(id) => removeRow('env', id)}
            />
          ) : (
            <KeyValueSection
              id="mcp-headers-section"
              title="Request headers"
              description="Stored in global config. Values are never shown again; leave blank to keep."
              placeholder="Add header"
              addLabel="Add header"
              nameLabel="Header"
              field="header"
              rows={form.headerRows}
              error={headerError}
              saving={saving}
              onAdd={() => addRow('header')}
              onUpdate={(id, patch) => updateRow('header', id, patch)}
              onRemove={(id) => removeRow('header', id)}
            />
          )}

          {!isStdio && (
            <section
              className="mcp-kv-section mcp-oauth-section"
              id="mcp-oauth-section"
              aria-labelledby="mcp-oauth-title"
              aria-describedby="mcp-oauth-desc"
              data-testid="mcp-oauth-fields"
            >
              <div className="mcp-kv-head">
                <div>
                  <div id="mcp-oauth-title" className="settings-card-title">
                    OAuth
                    {server?.oauth.has_client_secret && (
                      <Badge tone="muted">secret saved</Badge>
                    )}
                  </div>
                  <p id="mcp-oauth-desc" className="muted mcp-hint">
                    Optional. Leave Client ID blank to register automatically. Tokens stay in a
                    local 0600 file and are never shown.
                  </p>
                </div>
                <div className="mcp-oauth-toggle">
                  <span className="muted">Sign-in</span>
                  <ToggleSwitch
                    checked={form.oauthEnabled}
                    onChange={(next) => patchForm({ oauthEnabled: next })}
                    label="OAuth sign-in"
                    disabled={saving}
                  />
                </div>
              </div>
              {form.oauthEnabled ? (
                <div className="mcp-oauth-fields">
                  <label className="settings-field mcp-field" htmlFor="mcp-oauth-client-id">
                    <span>Client ID</span>
                    <input
                      id="mcp-oauth-client-id"
                      className="text-input mono"
                      type="text"
                      value={form.oauthClientId}
                      onChange={(event) => patchForm({ oauthClientId: event.target.value })}
                      placeholder="Blank uses dynamic registration"
                      spellCheck={false}
                      autoComplete="off"
                      autoCapitalize="off"
                      disabled={saving}
                      aria-invalid={errors?.oauthClientId ? 'true' : undefined}
                      aria-describedby="mcp-oauth-client-id-error"
                    />
                    <FieldError
                      id="mcp-oauth-client-id-error"
                      message={errors?.oauthClientId ?? null}
                    />
                  </label>
                  <label className="settings-field mcp-field" htmlFor="mcp-oauth-client-secret">
                    <span>Client secret</span>
                    <input
                      id="mcp-oauth-client-secret"
                      className="text-input mono"
                      type="password"
                      value={form.oauthClientSecret}
                      onChange={(event) => patchForm({ oauthClientSecret: event.target.value })}
                      placeholder={
                        server?.oauth.has_client_secret
                          ? 'Configured — leave blank to keep'
                          : 'Only for confidential clients'
                      }
                      spellCheck={false}
                      autoComplete="new-password"
                      autoCapitalize="off"
                      disabled={saving}
                      aria-invalid={errors?.oauthClientSecret ? 'true' : undefined}
                      aria-describedby="mcp-oauth-client-secret-hint mcp-oauth-client-secret-error"
                    />
                    <span id="mcp-oauth-client-secret-hint" className="muted mcp-hint">
                      Write-only. Kept in the global config and never shown again.
                    </span>
                    <FieldError
                      id="mcp-oauth-client-secret-error"
                      message={errors?.oauthClientSecret ?? null}
                    />
                  </label>
                  <label className="settings-field mcp-field" htmlFor="mcp-oauth-scope">
                    <span>Scope</span>
                    <input
                      id="mcp-oauth-scope"
                      className="text-input mono"
                      type="text"
                      value={form.oauthScope}
                      onChange={(event) => patchForm({ oauthScope: event.target.value })}
                      placeholder="e.g. mcp:tools"
                      spellCheck={false}
                      autoComplete="off"
                      autoCapitalize="off"
                      disabled={saving}
                      aria-invalid={errors?.oauthScope ? 'true' : undefined}
                      aria-describedby="mcp-oauth-scope-hint mcp-oauth-scope-error"
                    />
                    <span id="mcp-oauth-scope-hint" className="muted mcp-hint">
                      Space-separated scopes requested at sign-in. Blank sends none.
                    </span>
                    <FieldError id="mcp-oauth-scope-error" message={errors?.oauthScope ?? null} />
                  </label>
                </div>
              ) : (
                <p className="muted mcp-oauth-off">
                  OAuth is off for this server (<code>oauth = false</code>). A 401 stays a normal
                  connection error; use headers for a static token.
                </p>
              )}
            </section>
          )}

          {timeoutIssue ? (
            <p className="mcp-field-error" role="alert">{timeoutIssue}</p>
          ) : inherited && (
            <section className="mcp-timeouts">
              <button
                type="button"
                className="button"
                aria-expanded={timeoutsOpen}
                aria-controls="mcp-timeout-fields"
                onClick={() => setTimeoutsOpen(!timeoutsOpen)}
              >
                <ChevronRight size={14} aria-hidden="true" />
                Advanced timeouts
              </button>
              <span className="mcp-hint">
                {change.invalid.length > 0
                  ? 'Check your timeouts.'
                  : mcpTimeoutSummary(change.timeout ?? originalTimeout) ?? 'Using defaults'}
              </span>
              <div id="mcp-timeout-fields" hidden={!timeoutsOpen}>
                <p className="mcp-hint" id="mcp-timeout-range">
                  Use whole milliseconds from 1 to 43,200,000 (12 hours). Leave a field blank to
                  inherit the global or built-in limit. These settings apply to this server in every workspace.
                </p>
                <div className="mcp-timeout-inputs">
                  {MCP_PHASES.map(({ key, label, hint }) => {
                    const id = `mcp-timeout-${key}`;
                    const invalid = timeoutErrors.includes(key);
                    return (
                      <div className="settings-field mcp-field" key={key}>
                        <label htmlFor={id}>{label} (ms)</label>
                        <input
                          id={id}
                          className="text-input mono"
                          type="text"
                          inputMode="numeric"
                          autoComplete="off"
                          spellCheck={false}
                          value={timeouts[key]}
                          placeholder={String(inherited[key] ?? 'Built-in')}
                          onChange={(event) => {
                            revision.current += 1;
                            setTimeouts({ ...timeouts, [key]: event.currentTarget.value });
                            setServerError(null);
                          }}
                          disabled={!timeoutsOpen || saving || disabled}
                          aria-invalid={invalid || undefined}
                          aria-describedby={`${id}-hint mcp-timeout-range${invalid ? ` ${id}-error` : ''}`}
                        />
                        <span className="mcp-hint" id={`${id}-hint`}>
                          {hint} {inherited[key] !== undefined && `Default ${inherited[key]} ms.`}
                        </span>
                        {timeoutsOpen && invalid && (
                          <FieldError id={`${id}-error`} message="Enter 1–43,200,000 or leave blank." />
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            </section>
          )}

          <div className="mcp-enabled-row">
            <div>
              <div className="settings-card-title">Enabled</div>
              <p className="muted mcp-hint">
                {form.enabled ? 'Connect this server when MCP starts.' : 'Saved without connecting.'}
              </p>
            </div>
            <ToggleSwitch
              checked={form.enabled}
              onChange={(next) => patchForm({ enabled: next })}
              label="Enabled"
              disabled={saving}
            />
          </div>

          {serverError !== null && (
            <div className="error-banner mcp-form-error" role="alert">
              {serverError}
            </div>
          )}
          {saving && (
            <p className="muted workspace-busy" role="status">
              <Spinner size={13} />
              Saving and reconnecting MCP servers…
            </p>
          )}

          <div className="confirm-actions workspace-actions mcp-dialog-actions">
            <button type="button" className="button" onClick={onCancel} disabled={saving}>
              Cancel
            </button>
            <button
              type="submit"
              className="button button-primary"
              disabled={saving || disabled || timeoutIssue !== null}
              title={editing ? 'Save changes (Enter)' : 'Add server (Enter)'}
            >
              {saving ? <Spinner size={14} /> : <Plus size={14} aria-hidden="true" />}
              {saving ? 'Saving…' : editing ? 'Save changes' : 'Add server'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}

function KeyValueSection({
  id,
  title,
  description,
  placeholder,
  addLabel,
  nameLabel,
  field,
  rows,
  error,
  saving,
  onAdd,
  onUpdate,
  onRemove,
}: {
  id: string;
  title: string;
  description: string;
  placeholder: string;
  addLabel: string;
  nameLabel: string;
  field: 'env' | 'header';
  rows: McpFormRow[];
  error: string | null;
  saving: boolean;
  onAdd: () => void;
  onUpdate: (id: string, patch: Partial<Pick<McpFormRow, 'key' | 'value'>>) => void;
  onRemove: (id: string) => void;
}) {
  const configuredCount = rows.filter((row) => row.configured).length;
  return (
    <section
      className="mcp-kv-section"
      id={id}
      aria-labelledby={`${id}-title`}
      aria-describedby={`${id}-desc`}
      data-field={field}
    >
      <div className="mcp-kv-head">
        <div>
          <div id={`${id}-title`} className="settings-card-title">
            {title}
            {configuredCount > 0 && <Badge tone="muted">{configuredCount} configured</Badge>}
          </div>
          <p id={`${id}-desc`} className="muted mcp-hint">
            {description}
          </p>
        </div>
        <button
          type="button"
          className="button button-quiet mcp-add-row"
          onClick={onAdd}
          disabled={saving}
        >
          <Plus size={13} aria-hidden="true" />
          {addLabel}
        </button>
      </div>
      {rows.length === 0 ? (
        <p className="muted mcp-kv-empty">
          None configured. Choose “{placeholder}” to add one.
        </p>
      ) : (
        <div className="mcp-kv-rows">
          {rows.map((row, index) => (
            <div
              key={row.id}
              className={`mcp-kv-row${row.configured ? ' is-configured' : ''}`}
              data-key={row.key || undefined}
            >
              <input
                className="text-input mono mcp-kv-key"
                type="text"
                value={row.key}
                onChange={(event) => onUpdate(row.id, { key: event.target.value })}
                readOnly={row.configured}
                disabled={saving}
                placeholder={field === 'env' ? 'VARIABLE_NAME' : 'X-Header-Name'}
                aria-label={`${nameLabel} name ${index + 1}`}
                aria-readonly={row.configured || undefined}
                spellCheck={false}
                autoComplete="off"
                autoCapitalize="off"
              />
              <input
                className="text-input mcp-kv-value"
                type="password"
                value={row.value}
                onChange={(event) => onUpdate(row.id, { value: event.target.value })}
                disabled={saving}
                placeholder={
                  row.configured ? '•••••••• configured — leave blank to keep' : 'Value'
                }
                aria-label={`${nameLabel} value ${index + 1}`}
                autoComplete="new-password"
                spellCheck={false}
              />
              <button
                type="button"
                className="icon-button mcp-kv-remove"
                onClick={() => onRemove(row.id)}
                disabled={saving}
                aria-label={`Remove ${field === 'env' ? 'environment variable' : 'header'} ${
                  row.key || index + 1
                }`}
                title={
                  row.configured
                    ? 'Remove this stored entry when saved'
                    : 'Remove this row'
                }
              >
                <X size={14} aria-hidden="true" />
              </button>
            </div>
          ))}
        </div>
      )}
      {error !== null && (
        <div className="mcp-field-error" role="alert">
          {error}
        </div>
      )}
    </section>
  );
}

/**
 * Destructive confirmation for removing one global MCP server. Mirrors
 * DeleteSessionModal: alertdialog, initial focus on Cancel, Escape/backdrop
 * cancel when not busy, inline error keeps the dialog open on failure.
 */
export function McpDeleteModal({
  server,
  busy,
  error,
  onCancel,
  onConfirm,
}: {
  server: McpServerSetting;
  busy: boolean;
  error: string | null;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = busy;

  useDialogKeyboard(panelRef, {
    blocked: () => busyRef.current,
    onCancel,
  });

  useEffect(() => {
    queueMicrotask(() => cancelRef.current?.focus());
  }, []);

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !busy) onCancel();
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog delete-dialog mcp-delete-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="mcp-delete-title"
        aria-describedby="mcp-delete-desc mcp-delete-footnote"
        tabIndex={-1}
      >
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true">
            <AlertTriangle size={16} />
          </span>
          <h3 id="mcp-delete-title">Remove MCP server “{server.name}”?</h3>
        </div>
        <p id="mcp-delete-desc">
          Deletes <code>[mcp.servers.{server.name}]</code> and disconnects the{' '}
          {server.transport === 'http' ? 'HTTP endpoint' : 'stdio process'} immediately.
        </p>
        <p id="mcp-delete-footnote" className="delete-dialog-footnote">
          Its env vars and headers are deleted too. This cannot be undone.
        </p>
        {error !== null && (
          <div className="error-banner workspace-inline-error delete-inline-error" role="alert">
            {error}
          </div>
        )}
        {busy && (
          <p className="muted workspace-busy" role="status">
            <Spinner size={13} />
            Removing…
          </p>
        )}
        <div className="confirm-actions workspace-actions">
          <button
            ref={cancelRef}
            type="button"
            className="button"
            onClick={onCancel}
            disabled={busy}
          >
            Cancel
          </button>
          <button
            type="button"
            className="button button-danger"
            onClick={onConfirm}
            disabled={busy}
            title="Remove this MCP server from the global config"
          >
            {busy ? <Spinner size={14} /> : <Trash2 size={14} aria-hidden="true" />}
            {busy ? 'Removing…' : 'Remove server'}
          </button>
        </div>
      </div>
    </div>
  );
}
