// Settings → Commands (T79/T91): manage custom slash commands loaded from
// `.opencode/commands/*.md` (Project) and the global `commands/` folder.
//
// The list shows every project/global file row (including a global command
// shadowed by a same-named project command), its description, one-line
// template preview, scope badge and preserved-frontmatter hint. New/Edit uses
// an accessible dialog with the same validation as the Rust host (slug name,
// reserved built-in names, description ≤200 chars, hint ≤120 chars, template
// ≤16 KiB), focus trap, Escape cancel and Cmd/Ctrl+Enter save. T91 adds the
// Agent select (Default/Build/Plan/custom agents, plus Explore/General for
// subtasks), the provider-grouped Model select (Session model + catalog) and
// the Run as subtask checkbox; rows show agent/model/subtask badges and flag
// values that are no longer available. Delete asks for confirmation and names
// the exact file it removes. Saving/deleting is allowed while a turn runs:
// the slash menu is read live and the turn is untouched.
import { useEffect, useMemo, useRef, useState } from 'react';
import type { FormEvent, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { AlertTriangle, Command, Pencil, Plus, Trash2, X } from 'lucide-react';
import type {
  CustomAgentSetting,
  CustomCommandInput,
  CustomCommandScope,
  CustomCommandSetting,
  ModelDto,
  SettingsOverview,
} from '../contract';
import {
  COMMAND_ARGUMENT_HINT_MAX_CHARS,
  COMMAND_AGENT_MAX_CHARS,
  COMMAND_BODY_MAX_BYTES,
  COMMAND_DESCRIPTION_MAX_CHARS,
  COMMAND_MODEL_MAX_CHARS,
  COMMAND_NAME_MAX_CHARS,
  commandBodyByteLength,
  commandAgentIssue,
  commandAgentOptions,
  commandEffortOptions,
  commandModelSelection,
  commandModelFormatError,
  commandModelGroups,
  commandModelIssue,
  commandModelLabel,
  commandNameFormatError,
  customCommandDescription,
  customCommandFormFromSetting,
  customCommandInputFromForm,
  customCommandPreview,
  customCommandScopeLabel,
  customCommandTemplateUsesArguments,
  customCommandEditable,
  customCommandFormHasErrors,
  isReservedCommandName,
  validateCustomCommandForm,
  type CustomCommandValidationContext,
  type CustomCommandFormErrors,
  type CustomCommandFormState,
} from '../lib/commands';
import { describeError } from '../lib/format';
import type { ShellPhase } from './Sidebar';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { Badge, SectionTitle, Spinner } from './ui';

function FieldError({ id, message }: { id: string; message: string | null | undefined }) {
  if (message === null || message === undefined) return null;
  return (
    <div id={id} className="commands-field-error" role="alert">
      {message}
    </div>
  );
}

function RetryRow({ error, onRetry }: { error: string; onRetry: () => void }) {
  return (
    <div className="error-banner settings-error-row" role="alert">
      <span>{error}</span>
      <button type="button" className="button button-quiet settings-retry" onClick={onRetry}>
        Retry
      </button>
    </div>
  );
}

/**
 * Add (`setting` null) or edit one custom command. `onSave` resolves with the
 * clean host error string, or `null` on success (the parent closes the dialog).
 */
export function CustomCommandModal({
  setting,
  models,
  agents,
  disabled = false,
  onCancel,
  onSave,
}: {
  /** The row being edited, or null to create a new command. */
  setting: CustomCommandSetting | null;
  /** T91: catalog models for the grouped Model select + validation. */
  models?: readonly ModelDto[];
  /** T91: loaded custom agents for the Agent select + validation. */
  agents?: readonly CustomAgentSetting[];
  /** True while an update is installing (dialog read-only). */
  disabled?: boolean;
  onCancel: () => void;
  onSave: (input: CustomCommandInput) => Promise<string | null>;
}) {
  const editing = setting !== null;
  const [form, setForm] = useState<CustomCommandFormState>(() =>
    customCommandFormFromSetting(setting),
  );
  const [errors, setErrors] = useState<CustomCommandFormErrors | null>(null);
  const [serverError, setServerError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const descriptionRef = useRef<HTMLInputElement>(null);
  const hintRef = useRef<HTMLInputElement>(null);
  const agentRef = useRef<HTMLSelectElement>(null);
  const modelRef = useRef<HTMLSelectElement>(null);
  const bodyRef = useRef<HTMLTextAreaElement>(null);
  const savingRef = useRef(false);
  const blockedRef = useRef(false);
  blockedRef.current = saving || disabled;

  useDialogKeyboard(panelRef, {
    blocked: () => blockedRef.current,
    onCancel,
  });

  useEffect(() => {
    // Initial focus only; the dialog lives for one open.
    if (editing) descriptionRef.current?.focus();
    else nameRef.current?.focus();
  }, [editing]);

  const customAgents = agents ?? [];
  const catalogModels = models ?? [];
  const validationContext: CustomCommandValidationContext = {
    agents: customAgents,
    ...(models !== undefined ? { models } : {}),
  };

  function patch(next: Partial<CustomCommandFormState>) {
    setForm((previous) => ({ ...previous, ...next }));
    setErrors(null);
    setServerError(null);
  }

  async function save() {
    if (savingRef.current || disabled) return;
    const nextErrors = validateCustomCommandForm(form, validationContext);
    if (customCommandFormHasErrors(nextErrors)) {
      setErrors(nextErrors);
      setServerError(null);
      if (nextErrors.name !== undefined) nameRef.current?.focus();
      else if (nextErrors.description !== undefined) descriptionRef.current?.focus();
      else if (nextErrors.argumentHint !== undefined) hintRef.current?.focus();
      else if (nextErrors.agent !== undefined) agentRef.current?.focus();
      else if (nextErrors.model !== undefined) modelRef.current?.focus();
      else bodyRef.current?.focus();
      return;
    }
    setErrors(null);
    setServerError(null);
    savingRef.current = true;
    setSaving(true);
    const message = await onSave(customCommandInputFromForm(form));
    if (message !== null) {
      savingRef.current = false;
      setSaving(false);
      setServerError(message);
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    void save();
  }

  function handleKeyDown(event: ReactKeyboardEvent<HTMLFormElement>) {
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      event.stopPropagation();
      if (!saving && !disabled) formRef.current?.requestSubmit();
    }
  }

  const nameEditable = !editing && !saving;
  const scopeEditable = !editing && !saving;
  const descriptionCount = form.description.trim().length;
  const hintCount = form.argumentHint.trim().length;
  const bodyBytes = commandBodyByteLength(form.body.trim());
  const bodyOver = bodyBytes > COMMAND_BODY_MAX_BYTES;
  const usesArguments = customCommandTemplateUsesArguments(form.body);
  // T91: Agent select choices depend on Run as subtask (subagent-only agents
  // are offered only for subtasks). A saved value that is no longer available
  // stays visible in the list and is rejected by validation on save.
  const agentOptions = commandAgentOptions(customAgents, form.subtask, form.agent);
  const modelOptions = useMemo(() => commandModelGroups(models ?? []).map((group) => (
    <optgroup key={group.providerId} label={group.providerLabel}>
      {group.models.map((model) => {
        const issue = commandModelFormatError(model.id);
        return (
          <option key={model.id} title={issue ?? model.id} value={model.id} disabled={!!issue}>
            {model.label}{issue && ' — ' + issue}
          </option>
        );
      })}
    </optgroup>
  )), [models]);
  const modelValue = form.model.trim();
  const selected = modelValue ? commandModelSelection(modelValue, catalogModels) : null;
  const selectedId = selected?.model.id ?? modelValue;
  const missingModel = !!modelValue && !catalogModels.some((row) => row.id === selectedId);
  const efforts = selected ? commandEffortOptions(selected, catalogModels, modelValue) : [];

  function scopeOption(scope: CustomCommandScope) {
    const selected = form.scope === scope;
    const hint =
      scope === 'project'
        ? 'Active workspace: .opencode/commands/'
        : 'Global config: commands/';
    return (
      <label
        key={scope}
        className={`commands-scope-option${selected ? ' is-active' : ''}${!scopeEditable ? ' is-disabled' : ''}`}
      >
        <input
          type="radio"
          name="command-scope"
          value={scope}
          checked={selected}
          onChange={() => patch({ scope })}
          disabled={!scopeEditable}
        />
        <span className="commands-scope-copy">
          <span className="commands-scope-title">
            {customCommandScopeLabel(scope)}
            {selected && <Badge tone="muted">selected</Badge>}
          </span>
          <span className="muted commands-scope-hint">{hint}</span>
        </span>
      </label>
    );
  }

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !saving) onCancel();
      }}
    >
      <div
        ref={panelRef}
        className="panel confirm-dialog commands-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="command-dialog-title"
        aria-describedby="command-dialog-desc"
        aria-busy={saving || undefined}
        tabIndex={-1}
      >
        <div className="commands-dialog-heading">
          <span className="commands-dialog-icon" aria-hidden="true">
            <Command size={16} />
          </span>
          <div className="commands-dialog-heading-copy">
            <h3 id="command-dialog-title">
              {editing ? `Edit /${form.name}` : 'New command'}
            </h3>
            <p id="command-dialog-desc" className="muted">
              {editing
                ? 'Saves the Markdown file in place. Agent, Model and Run as subtask write frontmatter; other keys are preserved.'
                : 'Create a reusable prompt for /name. Agent, Model and Run as subtask are optional; the command appears in the / menu as soon as you save.'}
            </p>
          </div>
          <button
            type="button"
            className="button button-quiet commands-dialog-close"
            onClick={onCancel}
            disabled={saving}
            aria-label="Close command editor"
            title="Close (Esc)"
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>

        <form ref={formRef} className="commands-form" onSubmit={submit} onKeyDown={handleKeyDown} noValidate>
          <label className="settings-field commands-field" htmlFor="command-name">
            <span className="commands-label-row">
              <span>
                Name <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span className="muted commands-count">
                {form.name.trim().length}/{COMMAND_NAME_MAX_CHARS}
              </span>
            </span>
            <span className="commands-name-input">
              <span className="commands-name-prefix mono" aria-hidden="true">
                /
              </span>
              <input
                ref={nameRef}
                id="command-name"
                className="text-input mono"
                type="text"
                value={form.name}
                onChange={(event) => patch({ name: event.target.value })}
                placeholder="e.g. review2"
                spellCheck={false}
                autoComplete="off"
                autoCapitalize="off"
                disabled={!nameEditable}
                aria-invalid={errors?.name ? 'true' : undefined}
                aria-describedby="command-name-hint command-name-error"
              />
            </span>
            <span id="command-name-hint" className="muted commands-hint">
              {editing
                ? 'Command names cannot be renamed here; delete and recreate to rename.'
                : 'Lowercase letters, numbers, `-` or `_` (max 32). Built-in commands like /review cannot be replaced.'}
            </span>
            <FieldError id="command-name-error" message={errors?.name} />
          </label>

          <label className="settings-field commands-field" htmlFor="command-description">
            <span className="commands-label-row">
              <span>
                Description <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span
                className={`muted commands-count${descriptionCount > COMMAND_DESCRIPTION_MAX_CHARS ? ' is-over' : ''}`}
              >
                {descriptionCount}/{COMMAND_DESCRIPTION_MAX_CHARS}
              </span>
            </span>
            <input
              ref={descriptionRef}
              id="command-description"
              className="text-input"
              type="text"
              value={form.description}
              onChange={(event) => patch({ description: event.target.value })}
              placeholder="e.g. Review a change against the team checklist"
              autoComplete="off"
              disabled={saving || disabled}
              aria-invalid={errors?.description ? 'true' : undefined}
              aria-describedby="command-description-hint command-description-error"
            />
            <span id="command-description-hint" className="muted commands-hint">
              One line shown in the slash menu and in this list.
            </span>
            <FieldError id="command-description-error" message={errors?.description} />
          </label>

          <label className="settings-field commands-field" htmlFor="command-hint">
            <span className="commands-label-row">
              <span>Argument hint (optional)</span>
              <span
                className={`muted commands-count${hintCount > COMMAND_ARGUMENT_HINT_MAX_CHARS ? ' is-over' : ''}`}
              >
                {hintCount}/{COMMAND_ARGUMENT_HINT_MAX_CHARS}
              </span>
            </span>
            <input
              ref={hintRef}
              id="command-hint"
              className="text-input mono"
              type="text"
              value={form.argumentHint}
              onChange={(event) => patch({ argumentHint: event.target.value })}
              placeholder="e.g. <file> [focus]"
              autoComplete="off"
              spellCheck={false}
              disabled={saving || disabled}
              aria-invalid={errors?.argumentHint ? 'true' : undefined}
              aria-describedby="command-hint-help command-hint-error"
            />
            <span id="command-hint-help" className="muted commands-hint">
              Shown after /{form.name.trim().length > 0 ? form.name.trim() : 'name'} in the menu. Leave blank for none.
            </span>
            <FieldError id="command-hint-error" message={errors?.argumentHint} />
          </label>

          <div className="commands-exec-grid">
            <label className="settings-field commands-field" htmlFor="command-agent">
              <span className="commands-label-row">
                <span>Agent</span>
                <span className="muted commands-count">
                  optional · {COMMAND_AGENT_MAX_CHARS} max
                </span>
              </span>
              <select
                ref={agentRef}
                id="command-agent"
                className="text-input commands-select"
                value={form.agent}
                onChange={(event) => patch({ agent: event.target.value })}
                disabled={saving || disabled}
                aria-invalid={errors?.agent ? 'true' : undefined}
                aria-describedby="command-agent-help command-agent-error"
              >
                {agentOptions.map((option) => (
                  <option key={option.value} value={option.value}>
                    {option.label}
                  </option>
                ))}
              </select>
              <span id="command-agent-help" className="muted commands-hint">
                Run this command with a specific agent. Default uses the chat&apos;s current agent;
                Explore and General are subagents and require Run as subtask.
              </span>
              <FieldError id="command-agent-error" message={errors?.agent} />
            </label>

            <label className="settings-field commands-field" htmlFor="command-model">
              <span className="commands-label-row">
                <span>Model</span>
                <span className="muted commands-count">
                  optional · {COMMAND_MODEL_MAX_CHARS} max
                </span>
              </span>
              <select
                ref={modelRef}
                id="command-model"
                className="text-input commands-select"
                value={selectedId}
                title={form.model || undefined}
                onChange={(event) => patch({ model: event.target.value })}
                disabled={saving || disabled}
                aria-invalid={errors?.model ? 'true' : undefined}
                aria-describedby="command-model-help command-model-error"
              >
                <option value="">Session model — use the chat&apos;s current model</option>
                {modelOptions}
                {missingModel && (
                  <option value={modelValue}>
                    {modelValue} — not in the current catalog
                  </option>
                )}
              </select>
              <span id="command-model-help" className="muted commands-hint">
                Run this command&apos;s turn on a catalog model. Session model keeps the chat&apos;s
                current model (or the selected agent&apos;s own model override).
                {selected && (
                  <> Current: {commandModelLabel(catalogModels, modelValue)}.</>
                )}
              </span>
              <FieldError id="command-model-error" message={errors?.model} />
            </label>
          </div>

          {efforts.length > 0 && (
            <label className="settings-field commands-field" htmlFor="command-effort">
              <span className="commands-label-row">Reasoning effort</span>
              <select
                id="command-effort"
                className="text-input commands-select"
                value={modelValue}
                onChange={(event) => patch({ model: event.target.value })}
                disabled={saving || disabled}
                aria-describedby="command-effort-help"
              >
                {efforts.map(({ value, label }) => (
                  <option key={value} value={value}>{label}</option>
                ))}
              </select>
              <span id="command-effort-help" className="muted commands-hint">
                Applies to this command only. Inherit uses your configured effort.
                Provider default clears it for this run.
              </span>
            </label>
          )}

          <label className="commands-checkbox-row" htmlFor="command-subtask">
            <input
              id="command-subtask"
              type="checkbox"
              checked={form.subtask}
              onChange={(event) => patch({ subtask: event.target.checked })}
              disabled={saving || disabled}
              aria-describedby="command-subtask-help"
            />
            <span className="commands-checkbox-copy">
              <span className="commands-checkbox-title">Run as subtask</span>
              <span id="command-subtask-help" className="muted commands-hint">
                Runs the expanded prompt as a child task in its own session instead of a main turn.
                The child gets the selected agent&apos;s prompt, model, tools and permissions; when
                it finishes its result is appended here as a subtask entry, and this chat&apos;s
                agent, model and context stay unchanged.
              </span>
            </span>
          </label>

          <div className="settings-field commands-field">
            <span id="command-scope-label">Scope</span>
            <div className="commands-scope-group" role="radiogroup" aria-labelledby="command-scope-label">
              {scopeOption('project')}
              {scopeOption('global')}
            </div>
            <span className="muted commands-hint" id="command-scope-hint">
              {editing
                ? 'Scope cannot be changed here; delete and recreate to move the command.'
                : 'Project commands override global commands with the same name. Both stay listed here.'}
            </span>
          </div>

          <label className="settings-field commands-field" htmlFor="command-template">
            <span className="commands-label-row">
              <span>
                Command template <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span className={`muted commands-count${bodyOver ? ' is-over' : ''}`}>
                {bodyBytes}/{COMMAND_BODY_MAX_BYTES} bytes
              </span>
            </span>
            <textarea
              ref={bodyRef}
              id="command-template"
              className="text-input commands-template"
              value={form.body}
              onChange={(event) => patch({ body: event.target.value })}
              placeholder={'Review the change with this checklist:\n\n$ARGUMENTS'}
              rows={7}
              spellCheck={false}
              disabled={saving || disabled}
              aria-invalid={errors?.body ? 'true' : undefined}
              aria-describedby="command-template-hint command-template-error"
            />
            <span id="command-template-hint" className="muted commands-hint">
              Use <code>$ARGUMENTS</code> where the user&apos;s input goes. <code>$1</code>,{' '}
              <code>$2</code>… insert individual arguments; arguments are appended if no
              placeholder is present. Max 16 KiB.
            </span>
            <span className="commands-template-meta muted" aria-live="polite">
              {usesArguments
                ? 'Uses $ARGUMENTS / positional placeholders — /name args expands this template.'
                : 'No $ARGUMENTS placeholder — text typed after /name is appended after a blank line.'}
            </span>
            <FieldError id="command-template-error" message={errors?.body} />
          </label>

          {editing && setting !== null && setting.extra_fields.length > 0 && (
            <p className="commands-extra-note" id="command-extra-note">
              <span className="commands-extra-label">Preserved frontmatter</span>{' '}
              <code>{setting.extra_fields.join(', ')}</code> — other keys in{' '}
              <code>{setting.path}</code> are kept as-is when you save. Edit the file directly to
              change them.
            </p>
          )}
          {editing && setting !== null && (
            <p className="commands-file-note muted">
              File: <code>{setting.path}</code>
            </p>
          )}

          {serverError !== null && (
            <div className="error-banner commands-form-error" role="alert">
              {serverError}
            </div>
          )}
          {saving && (
            <p className="muted workspace-busy" role="status">
              <Spinner size={13} />
              Saving command…
            </p>
          )}
          {disabled && !saving && (
            <p className="muted workspace-busy" role="status">
              An update is installing — the command editor is read-only.
            </p>
          )}

          <div className="confirm-actions workspace-actions commands-dialog-actions">
            <span className="muted commands-shortcut-hint" aria-hidden="true">
              Esc cancel · ⌘/Ctrl+Enter save
            </span>
            <button type="button" className="button" onClick={onCancel} disabled={saving}>
              Cancel
            </button>
            <button
              type="submit"
              className="button button-primary commands-save"
              disabled={saving || disabled}
              title={editing ? 'Save changes (Cmd/Ctrl+Enter)' : 'Create command (Cmd/Ctrl+Enter)'}
            >
              {saving ? (
                <Spinner size={14} />
              ) : editing ? (
                <Pencil size={14} aria-hidden="true" />
              ) : (
                <Plus size={14} aria-hidden="true" />
              )}
              {saving ? 'Saving…' : editing ? 'Save changes' : 'Create command'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}

/**
 * Delete confirmation for one custom command file: alertdialog, initial focus
 * on Cancel, Escape/backdrop cancel when not busy, inline error keeps the
 * dialog open on failure. Names the exact scope + file path being removed.
 */
export function CustomCommandDeleteModal({
  setting,
  busy,
  error,
  onCancel,
  onConfirm,
}: {
  setting: CustomCommandSetting;
  busy: boolean;
  error: string | null;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = busy;
  const scope = customCommandScopeLabel(setting.scope);

  useDialogKeyboard(panelRef, {
    blocked: () => busyRef.current,
    onCancel,
  });

  useEffect(() => {
    cancelRef.current?.focus();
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
        className="panel confirm-dialog delete-dialog commands-delete-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="command-delete-title"
        aria-describedby="command-delete-desc command-delete-footnote"
        tabIndex={-1}
      >
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true">
            <AlertTriangle size={16} />
          </span>
          <h3 id="command-delete-title">Delete command “/{setting.name}”?</h3>
        </div>
        <p id="command-delete-desc">
          Removes the {scope.toLowerCase()} Markdown file{' '}
          <code>{setting.path}</code>. Other command files and the {scope.toLowerCase()} scope are
          not touched.
        </p>
        <p id="command-delete-footnote" className="delete-dialog-footnote">
          {setting.overrides_global
            ? `The global /${setting.name} command (if any) becomes active again. `
            : setting.shadowed
              ? `This global command is currently shadowed by a project /${setting.name} command. `
              : ''}
          This cannot be undone.
        </p>
        {error !== null && (
          <div className="error-banner workspace-inline-error delete-inline-error" role="alert">
            {error}
          </div>
        )}
        {busy && (
          <p className="muted workspace-busy" role="status">
            <Spinner size={13} />
            Deleting command…
          </p>
        )}
        <div className="confirm-actions workspace-actions">
          <button ref={cancelRef} type="button" className="button" onClick={onCancel} disabled={busy}>
            Cancel
          </button>
          <button
            type="button"
            className="button button-danger commands-delete-confirm"
            onClick={onConfirm}
            disabled={busy}
            title={`Delete the ${scope.toLowerCase()} command file`}
          >
            {busy ? <Spinner size={14} /> : <Trash2 size={14} aria-hidden="true" />}
            {busy ? 'Deleting…' : 'Delete command'}
          </button>
        </div>
      </div>
    </div>
  );
}

/**
 * Settings → Commands page: list of project/global custom commands with
 * New/Edit/Delete, notices, loading/error/retry and empty state. Saving and
 * deleting are allowed while a turn runs (the slash menu is read live; running
 * turns are untouched); only an in-flight app update locks the controls.
 */
export function CommandsPanel({
  phase,
  locked,
  overview,
  models,
  loading,
  error,
  onRetry,
  onSave,
  onDelete,
}: {
  phase: ShellPhase;
  /** True while an app update is installing. */
  locked: boolean;
  overview: SettingsOverview | null;
  /** T91: catalog models for row validation + the editor's grouped Model select. */
  models?: readonly ModelDto[];
  loading: boolean;
  error: string | null;
  onRetry: () => void;
  onSave: (input: CustomCommandInput) => Promise<string | null>;
  onDelete: (name: string, scope: CustomCommandScope) => Promise<string | null>;
}) {
  const [editor, setEditor] = useState<CustomCommandSetting | 'new' | null>(null);
  const [pendingDelete, setPendingDelete] = useState<CustomCommandSetting | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const deleteBusyRef = useRef(false);
  deleteBusyRef.current = deleting;

  const rows = overview?.custom_commands ?? [];
  const notices = overview?.custom_command_notices ?? [];
  const customAgents = overview?.custom_agents ?? [];
  const catalogModels = models ?? [];
  const effectiveCount = rows.filter((row) => !row.shadowed).length;
  const projectCount = rows.filter((row) => row.scope === 'project').length;
  const globalCount = rows.filter((row) => row.scope === 'global').length;

  async function save(input: CustomCommandInput): Promise<string | null> {
    try {
      return await onSave(input);
    } catch (reason) {
      return describeError(reason);
    }
  }

  async function confirmDelete() {
    const target = pendingDelete;
    if (target === null || deleteBusyRef.current) return;
    deleteBusyRef.current = true;
    setDeleting(true);
    setDeleteError(null);
    let message: string | null;
    try {
      message = await onDelete(target.name, target.scope);
    } catch (reason) {
      message = describeError(reason);
    }
    if (message !== null) {
      deleteBusyRef.current = false;
      setDeleting(false);
      setDeleteError(message);
      return;
    }
    deleteBusyRef.current = false;
    setDeleting(false);
    setPendingDelete(null);
  }

  return (
    <section aria-labelledby="settings-commands-title" className="commands-panel">
      <SectionTitle>
        <span id="settings-commands-title">Commands</span>
      </SectionTitle>
      <p className="settings-note">
        Custom slash commands are Markdown files in the active workspace&apos;s{' '}
        <code>.opencode/commands/</code> folder (Project) or the global <code>commands/</code>{' '}
        folder. Project commands override global commands with the same name. Type{' '}
        <code>/name arguments</code> in the composer to run one; <code>$ARGUMENTS</code> is
        replaced with what you typed after the name.
      </p>
      {phase !== 'ready' ? (
        <div className="card settings-unavailable">
          <div className="card-body stack-sm">
            <div className="settings-card-title">
              {phase === 'loading' ? 'Starting…' : 'Connect a provider'}
            </div>
            <p className="muted settings-card-description">
              {phase === 'loading'
                ? 'Custom commands are available when the runtime is ready.'
                : 'Finish setup to manage custom slash commands.'}
            </p>
          </div>
        </div>
      ) : loading && overview === null ? (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading custom commands…</span>
        </div>
      ) : error !== null && overview === null ? (
        <RetryRow error={`Could not load custom commands: ${error}`} onRetry={onRetry} />
      ) : overview === null ? (
        <RetryRow error="Custom commands are not available yet." onRetry={onRetry} />
      ) : (
        <>
          {error !== null && (
            <RetryRow error={`Could not refresh custom commands: ${error}`} onRetry={onRetry} />
          )}
          <div className="mcp-toolbar commands-toolbar">
            <div className="mcp-toolbar-copy">
              <span className="mcp-count">
                {rows.length} {rows.length === 1 ? 'file' : 'files'} · {effectiveCount} active
              </span>
              <span className="muted">
                · {projectCount} project · {globalCount} global · apply live
              </span>
            </div>
            <div className="mcp-toolbar-actions">
              <button
                type="button"
                className="button button-primary commands-add"
                onClick={() => setEditor('new')}
                disabled={locked}
                title={locked ? 'An update is installing' : 'Create a custom slash command'}
              >
                <Plus size={14} aria-hidden="true" />
                New command
              </button>
            </div>
          </div>
          {locked && (
            <p className="settings-busy-note" role="status">
              <Spinner size={13} />
              Update installing — locked.
            </p>
          )}
          {notices.length > 0 && (
            <div className="card commands-notices" role="status" aria-label="Command loader notices">
              <div className="card-body">
                <div className="settings-card-title">
                  Some command files were skipped (open them in your editor to fix)
                </div>
                <ul className="commands-notice-list">
                  {notices.map((notice) => (
                    <li key={notice} className="muted">
                      {notice}
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          )}
          {rows.length === 0 ? (
            <div className="card commands-empty">
              <div className="card-body commands-empty-body">
                <span className="settings-empty-icon" aria-hidden="true">
                  <Command size={18} />
                </span>
                <div>
                  <div className="settings-card-title">No custom commands yet</div>
                  <p className="muted settings-card-description">
                    Create a reusable prompt for <code>/name</code>. Commands live as{' '}
                    <code>.opencode/commands/&lt;name&gt;.md</code> in the active workspace or in
                    the global <code>commands/</code> folder — nothing is sent until you type{' '}
                    <code>/name</code> in the composer.
                  </p>
                  <button
                    type="button"
                    className="button commands-empty-add"
                    onClick={() => setEditor('new')}
                    disabled={locked}
                  >
                    <Plus size={14} aria-hidden="true" />
                    Add a command…
                  </button>
                </div>
              </div>
            </div>
          ) : (
            <ul className="commands-list" aria-label="Custom commands">
              {rows.map((row) => {
                const key = `${row.scope}:${row.name}`;
                const editable = customCommandEditable(row);
                const reserved = isReservedCommandName(row.name);
                const formatError = commandNameFormatError(row.name);
                // T91: flag agent/model values that are no longer available
                // in the current workspace config (row stays editable; the
                // editor validation requires a fix or a clear before saving).
                const agentValue = (row.agent ?? '').trim();
                const modelValue = (row.model ?? '').trim();
                const agentIssue =
                  agentValue.length > 0
                    ? commandAgentIssue(agentValue, row.subtask === true, customAgents)
                    : null;
                const modelIssue =
                  modelValue.length > 0 && models !== undefined
                    ? commandModelIssue(modelValue, models)
                    : null;
                const title = reserved
                  ? `/${row.name} is a built-in command name; this pre-existing file can be deleted but not edited here.`
                  : formatError !== null
                    ? `/${row.name} is not a valid command name; delete the file and recreate it with a slug name.`
                    : `Edit /${row.name}`;
                return (
                  <li
                    key={key}
                    className={`commands-row${row.shadowed ? ' is-shadowed' : ''}`}
                    data-command-name={row.name}
                    data-command-scope={row.scope}
                  >
                    <div className="commands-row-main">
                      <div className="commands-row-head">
                        <code className="commands-name mono">/{row.name}</code>
                        <Badge tone={row.scope === 'project' ? 'info' : 'muted'}>
                          {customCommandScopeLabel(row.scope)}
                        </Badge>
                        {row.overrides_global && (
                          <Badge tone="warn" title="A global command with this name still exists; this project file wins in the slash menu.">
                            Overrides global
                          </Badge>
                        )}
                        {row.shadowed && (
                          <Badge tone="muted" title="Hidden in the slash menu by a same-named project command; the file still exists.">
                            Shadowed by project
                          </Badge>
                        )}
                        {agentValue.length > 0 && (
                          <Badge
                            tone={agentIssue !== null ? 'danger' : 'info'}
                            title={
                              agentIssue !== null
                                ? agentIssue
                                : `Runs this command with agent ${agentValue}.`
                            }
                          >
                            agent: {agentValue}
                          </Badge>
                        )}
                        {agentIssue !== null && (
                          <Badge tone="danger" title={agentIssue}>
                            Invalid agent
                          </Badge>
                        )}
                        {modelValue.length > 0 && (
                          <Badge
                            tone={modelIssue !== null ? 'danger' : 'info'}
                            title={
                              modelIssue !== null
                                ? modelIssue
                                : `Runs this command on ${commandModelLabel(catalogModels, modelValue)}.`
                            }
                          >
                            model: {modelValue}
                          </Badge>
                        )}
                        {modelIssue !== null && (
                          <Badge tone="danger" title={modelIssue}>
                            Invalid model
                          </Badge>
                        )}
                        {row.subtask === true && (
                          <Badge
                            tone="warn"
                            title="Runs as a child task in its own session; the result is appended to this chat as a subtask entry."
                          >
                            subtask
                          </Badge>
                        )}
                        {reserved && (
                          <Badge tone="danger" title="Built-in command names cannot be replaced by new custom commands.">
                            Built-in name
                          </Badge>
                        )}
                        {!reserved && formatError !== null && (
                          <Badge tone="danger">Invalid name</Badge>
                        )}
                        {row.extra_fields.length > 0 && (
                          <Badge tone="muted" title="These frontmatter keys are preserved verbatim when you edit the command.">
                            Preserves: {row.extra_fields.join(', ')}
                          </Badge>
                        )}
                      </div>
                      <p className="commands-row-description">
                        {customCommandDescription(row)}
                      </p>
                      <div className="commands-row-preview">
                        <span className="muted commands-preview-label">Template</span>
                        <code className="commands-preview mono">
                          {customCommandPreview(row.template)}
                        </code>
                      </div>
                      <div className="commands-row-meta muted">
                        <span>{row.path}</span>
                        {row.argument_hint !== null && row.argument_hint.trim().length > 0 && (
                          <span>
                            hint <code>{row.argument_hint}</code>
                          </span>
                        )}
                        {customCommandTemplateUsesArguments(row.template) && (
                          <span>uses $ARGUMENTS</span>
                        )}
                      </div>
                    </div>
                    <div className="commands-row-actions">
                      <button
                        type="button"
                        className="button button-quiet commands-edit"
                        onClick={() => setEditor(row)}
                        disabled={locked || !editable}
                        title={locked ? 'An update is installing' : title}
                        aria-label={`Edit /${row.name} (${customCommandScopeLabel(row.scope)})`}
                      >
                        <Pencil size={14} aria-hidden="true" />
                        Edit
                      </button>
                      <button
                        type="button"
                        className="button button-quiet commands-delete"
                        onClick={() => {
                          setDeleteError(null);
                          setPendingDelete(row);
                        }}
                        disabled={locked}
                        title={`Delete /${row.name} (${customCommandScopeLabel(row.scope)})`}
                        aria-label={`Delete /${row.name} (${customCommandScopeLabel(row.scope)})`}
                      >
                        <Trash2 size={14} aria-hidden="true" />
                        Delete
                      </button>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
          <p className="muted settings-footnote commands-footnote">
            Saving updates the <code>/</code> menu immediately without restarting. Commands are
            plain Markdown templates: they run no shell code and cannot restrict tools. Agent,
            model and subtask frontmatter is interpreted when the typed command is sent, queued or
            steered into the next turn; other frontmatter keys are preserved.
          </p>
        </>
      )}

      {editor !== null && (
        <CustomCommandModal
          setting={editor === 'new' ? null : editor}
          models={models}
          agents={customAgents}
          disabled={locked}
          onCancel={() => setEditor(null)}
          onSave={async (input) => {
            const message = await save(input);
            if (message === null) setEditor(null);
            return message;
          }}
        />
      )}
      {pendingDelete !== null && (
        <CustomCommandDeleteModal
          setting={pendingDelete}
          busy={deleting}
          error={deleteError}
          onCancel={() => {
            if (!deleting) {
              setPendingDelete(null);
              setDeleteError(null);
            }
          }}
          onConfirm={() => void confirmDelete()}
        />
      )}
    </section>
  );
}
