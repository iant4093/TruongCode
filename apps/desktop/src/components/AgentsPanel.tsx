// Settings → Agents (T82): manage custom agents loaded from
// `.opencode/agents/*.md` (Project) and the global `agents/` folder.
//
// The list shows every project/global file row (including a shadowed global
// definition, a disabled `hidden: true` row and read-only `agent/` alias rows),
// its mode/scope badges, description, model, tools summary, sampling fields,
// prompt preview, preserved-frontmatter hint and loader notices. New/Edit uses
// an accessible dialog with the same validation as the Rust host (slug name,
// reserved built-in names, description ≤240 chars, prompt ≤32 KiB, temperature
// 0–2, steps 1–100, tool-name rules), focus trap, Escape cancel and
// Cmd/Ctrl+Enter save. Delete asks for confirmation and names the exact file.
//
// Saving/deleting is allowed while a turn runs: the next turn builds a fresh
// runtime from disk. When the displayed session is idle the host rebuilds the
// displayed runtime immediately (composer picker, @Agents and the `subagent`
// tool schema update); while a displayed turn runs that refresh is deferred to
// the next idle snapshot. Deleting the selected primary falls back to Build.
import { useEffect, useMemo, useRef, useState } from 'react';
import type { FormEvent, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { AlertTriangle, Bot, Pencil, Plus, Trash2, X } from 'lucide-react';
import type {
  CustomAgentInput,
  CustomAgentRow,
  CustomAgentScope,
  CustomAgentToolsMode,
  ModelDto,
  PermissionEffect,
  SettingsOverview,
} from '../contract';
import {
  AGENT_BODY_MAX_BYTES,
  AGENT_DESCRIPTION_MAX_CHARS,
  AGENT_MODEL_MAX_CHARS,
  AGENT_NAME_MAX_CHARS,
  AGENT_PERMISSION_ACTIONS,
  AGENT_PERMISSION_POLICY_OPTIONS,
  PROJECT_AGENT_PERMISSION_HINT,
  agentModelBadge,
  agentModelChoice,
  agentModelIndex,
  agentNameFormatError,
  agentPromptByteLength,
  customAgentDeletable,
  customAgentDescription,
  customAgentEditable,
  customAgentFormFromRow,
  customAgentFormHasErrors,
  customAgentInputFromForm,
  customAgentModeHelp,
  customAgentModeLabel,
  customAgentPermissionBadge,
  customAgentPermissionSummary,
  customAgentPromptPreview,
  customAgentSamplingSummary,
  customAgentScopeLabel,
  isReservedAgentName,
  narrowPermissionsForProject,
  validateAgentModel,
  validateCustomAgentForm,
  type AgentPermissionPatternRow,
  type AgentPermissionPolicy,
  type CustomAgentFormErrors,
  type CustomAgentFormState,
  type CustomAgentModeValue,
} from '../lib/agents';
import { describeError } from '../lib/format';
import { permissionActionLabel } from '../lib/permission';
import { providerLabel } from '../lib/view';
import { commandEffortOptions } from '../lib/commands';
import { modelName, modelRoutes } from '../lib/modelLabel';
import type { ShellPhase } from './Sidebar';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import type { DefaultAgentControl } from '../lib/settings';
import { DefaultAgentSetting } from './DefaultAgentSetting';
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

const MODE_OPTIONS: readonly { value: CustomAgentModeValue; label: string; hint: string }[] = [
  { value: 'primary', label: 'Primary', hint: 'Main chat agent only' },
  { value: 'subagent', label: 'Subagent', hint: 'subagent tool only' },
  { value: 'all', label: 'All', hint: 'Both' },
];

const TOOLS_MODE_OPTIONS: readonly { value: CustomAgentToolsMode; label: string }[] = [
  { value: 'inherit', label: 'Inherit — full toolset except subagent' },
  { value: 'allow', label: 'Allowlist — only these tools' },
  { value: 'except', label: 'Exclude — all except these tools' },
];

const PERMISSION_EFFECT_OPTIONS: readonly PermissionEffect[] = ['allow', 'ask', 'deny'];

/**
 * Add (`row` null) or edit one custom agent. `onSave` resolves with the clean
 * host error string, or `null` on success (the parent closes the dialog).
 */
export function CustomAgentModal({
  row,
  models,
  disabled = false,
  onCancel,
  onSave,
}: {
  /** The row being edited, or null to create a new agent. */
  row: CustomAgentRow | null;
  /** Catalog models for the optional Model select. */
  models: readonly ModelDto[];
  /** True while an update is installing (dialog read-only). */
  disabled?: boolean;
  onCancel: () => void;
  onSave: (input: CustomAgentInput) => Promise<string | null>;
}) {
  const editing = row !== null;
  const originalName = row?.name ?? null;
  const [form, setForm] = useState<CustomAgentFormState>(() => customAgentFormFromRow(row));
  const [errors, setErrors] = useState<CustomAgentFormErrors | null>(null);
  const [serverError, setServerError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const descriptionRef = useRef<HTMLInputElement>(null);
  const modelRef = useRef<HTMLSelectElement>(null);
  const effortRef = useRef<HTMLSelectElement>(null);
  const toolsRef = useRef<HTMLInputElement>(null);
  const temperatureRef = useRef<HTMLInputElement>(null);
  const stepsRef = useRef<HTMLInputElement>(null);
  const permissionsRef = useRef<HTMLDivElement>(null);
  const promptRef = useRef<HTMLTextAreaElement>(null);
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

  function patch(next: Partial<CustomAgentFormState>) {
    setForm((previous) => ({ ...previous, ...next }));
    setErrors(null);
    setServerError(null);
  }

  function setPermissionPolicy(action: (typeof AGENT_PERMISSION_ACTIONS)[number], policy: AgentPermissionPolicy) {
    patch({ permissionPolicies: { ...form.permissionPolicies, [action]: policy } });
  }

  function addPermissionPattern() {
    patch({
      permissionPatterns: [
        ...form.permissionPatterns,
        { action: 'shell', pattern: '', effect: 'ask' } as AgentPermissionPatternRow,
      ],
    });
  }

  function updatePermissionPattern(index: number, next: Partial<AgentPermissionPatternRow>) {
    patch({
      permissionPatterns: form.permissionPatterns.map((row, rowIndex) =>
        rowIndex === index ? { ...row, ...next } : row,
      ),
    });
  }

  function removePermissionPattern(index: number) {
    patch({ permissionPatterns: form.permissionPatterns.filter((_, rowIndex) => rowIndex !== index) });
  }

  async function save() {
    if (savingRef.current || disabled) return;
    const nextErrors = validateCustomAgentForm(form, originalName, models);
    if (customAgentFormHasErrors(nextErrors)) {
      setErrors(nextErrors);
      setServerError(null);
      if (nextErrors.name !== undefined) nameRef.current?.focus();
      else if (nextErrors.description !== undefined) descriptionRef.current?.focus();
      else if (nextErrors.model !== undefined) (effortRef.current ?? modelRef.current)?.focus();
      else if (nextErrors.tools !== undefined) toolsRef.current?.focus();
      else if (nextErrors.temperature !== undefined) temperatureRef.current?.focus();
      else if (nextErrors.steps !== undefined) stepsRef.current?.focus();
      else if (nextErrors.permissions !== undefined) permissionsRef.current?.focus();
      else promptRef.current?.focus();
      return;
    }
    setErrors(null);
    setServerError(null);
    savingRef.current = true;
    setSaving(true);
    const message = await onSave(customAgentInputFromForm(form));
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
  const routes = useMemo(() => modelRoutes(models), [models]);
  const modelOptions = useMemo(() => Array.from(routes.values(), (model) => {
    const issue = model.id.trim() !== model.id
      ? 'Model ids cannot start or end with spaces.' : validateAgentModel(model.id);
    return (
      <option key={model.id} title={issue ?? model.id} value={model.id} disabled={!!issue}>
        {providerLabel(model.provider)} / {modelName(model, 'route')}{issue && ' — ' + issue}
      </option>
    );
  }), [routes]);
  const id = form.model.trim();
  const { selection, unsupported, ambiguous } = useMemo(() => agentModelChoice(id, models), [id, models]);
  const efforts = useMemo(() => {
    if (!selection) return [];
    const choices = commandEffortOptions(selection, models, id).filter(({ value }) => !validateAgentModel(value));
    if (unsupported && !choices.length && !validateAgentModel(selection.route)) {
      return [{ value: selection.route, label: 'Inherit' }];
    }
    return choices;
  }, [id, models, selection, unsupported]);
  const unknownModel = id && !selection && !routes.has(id) ? id : null;
  // Only the unavailable option has a synthetic value. A remote route may
  // itself start with "__custom__:" or even match that synthetic value.
  const selectedValue = selection?.model.id ??
    (unknownModel && !routes.has('__custom__:' + id) ? '__custom__:' + id : id);
  const modelError = errors?.model ?? (unsupported ? validateAgentModel(id, models) : null);
  const promptBytes = agentPromptByteLength(form.prompt);
  const promptOver = promptBytes > AGENT_BODY_MAX_BYTES;
  const toolsActive = form.toolsMode !== 'inherit';
  const toolCount = form.toolsText
    .split(/[\s,]+/)
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0).length;

  function scopeOption(scope: CustomAgentScope) {
    const selected = form.scope === scope;
    const hint =
      scope === 'project'
        ? 'Active workspace: .opencode/agents/'
        : 'Global config: agents/';
    return (
      <label
        key={scope}
        className={`commands-scope-option${selected ? ' is-active' : ''}${!scopeEditable ? ' is-disabled' : ''}`}
      >
        <input
          type="radio"
          name="agent-scope"
          value={scope}
          checked={selected}
          onChange={() => {
            if (scope === 'project') {
              // T85: project agents can only narrow; reset Allow choices so
              // the form never displays an option the host would drop.
              const narrowed = narrowPermissionsForProject(
                form.permissionPolicies,
                form.permissionPatterns,
              );
              patch({
                scope,
                permissionPolicies: narrowed.policies,
                permissionPatterns: narrowed.patterns,
              });
            } else {
              patch({ scope });
            }
          }}
          disabled={!scopeEditable}
        />
        <span className="commands-scope-copy">
          <span className="commands-scope-title">
            {customAgentScopeLabel(scope)}
            {selected && <Badge tone="muted">selected</Badge>}
          </span>
          <span className="muted commands-scope-hint">{hint}</span>
        </span>
      </label>
    );
  }

  function modeOption(option: { value: CustomAgentModeValue; label: string; hint: string }) {
    const selected = form.mode === option.value;
    return (
      <label
        key={option.value}
        className={`commands-scope-option agents-mode-option${selected ? ' is-active' : ''}`}
        data-agent-mode-option={option.value}
      >
        <input
          type="radio"
          name="agent-mode"
          value={option.value}
          checked={selected}
          onChange={() => patch({ mode: option.value })}
          disabled={saving || disabled}
        />
        <span className="commands-scope-copy">
          <span className="commands-scope-title">
            {option.label}
            {selected && <Badge tone="muted">selected</Badge>}
          </span>
          <span className="muted commands-scope-hint">{option.hint}</span>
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
        className="panel confirm-dialog commands-dialog agents-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="agent-dialog-title"
        aria-describedby="agent-dialog-desc"
        aria-busy={saving || undefined}
        tabIndex={-1}
      >
        <div className="commands-dialog-heading">
          <span className="commands-dialog-icon" aria-hidden="true">
            <Bot size={16} />
          </span>
          <div className="commands-dialog-heading-copy">
            <h3 id="agent-dialog-title">
              {editing ? `Edit agent ${form.name}` : 'New agent'}
            </h3>
            <p id="agent-dialog-desc" className="muted">
              {editing
                ? 'Saves the Markdown file in place. Other frontmatter keys are preserved.'
                : 'Create a custom agent as a Markdown file. It appears in the composer picker or subagent tool as soon as you save.'}
            </p>
          </div>
          <button
            type="button"
            className="button button-quiet commands-dialog-close"
            onClick={onCancel}
            disabled={saving}
            aria-label="Close agent editor"
            title="Close (Esc)"
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>

        <form
          ref={formRef}
          className="commands-form agents-form"
          onSubmit={submit}
          onKeyDown={handleKeyDown}
          noValidate
        >
          <label className="settings-field commands-field" htmlFor="agent-name">
            <span className="commands-label-row">
              <span>
                Name <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span className="muted commands-count">
                {form.name.trim().length}/{AGENT_NAME_MAX_CHARS}
              </span>
            </span>
            <input
              ref={nameRef}
              id="agent-name"
              className="text-input mono"
              type="text"
              value={form.name}
              onChange={(event) => patch({ name: event.target.value })}
              placeholder="e.g. reviewer2"
              spellCheck={false}
              autoComplete="off"
              autoCapitalize="off"
              disabled={!nameEditable}
              aria-invalid={errors?.name ? 'true' : undefined}
              aria-describedby="agent-name-hint agent-name-error"
            />
            <span id="agent-name-hint" className="muted commands-hint">
              {editing
                ? 'Agent names cannot be renamed here; delete and recreate to rename. The filename stem is the id.'
                : 'Lowercase letters, numbers, `-` or `_` (max 32). The built-in build, plan, explore and general names cannot be replaced.'}
            </span>
            <FieldError id="agent-name-error" message={errors?.name} />
          </label>

          <label className="settings-field commands-field" htmlFor="agent-description">
            <span className="commands-label-row">
              <span>
                Description <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span
                className={`muted commands-count${descriptionCount > AGENT_DESCRIPTION_MAX_CHARS ? ' is-over' : ''}`}
              >
                {descriptionCount}/{AGENT_DESCRIPTION_MAX_CHARS}
              </span>
            </span>
            <input
              ref={descriptionRef}
              id="agent-description"
              className="text-input"
              type="text"
              value={form.description}
              onChange={(event) => patch({ description: event.target.value })}
              placeholder="e.g. Reviews a change against the team checklist"
              autoComplete="off"
              disabled={saving || disabled}
              aria-invalid={errors?.description ? 'true' : undefined}
              aria-describedby="agent-description-hint agent-description-error"
            />
            <span id="agent-description-hint" className="muted commands-hint">
              One line shown in the composer picker, the @ menu, the subagent tool and this list.
            </span>
            <FieldError id="agent-description-error" message={errors?.description} />
          </label>

          <div className="settings-field commands-field">
            <span id="agent-mode-label">Mode</span>
            <div
              className="commands-scope-group agents-mode-group"
              role="radiogroup"
              aria-labelledby="agent-mode-label"
            >
              {MODE_OPTIONS.map(modeOption)}
            </div>
            <span className="muted commands-hint" id="agent-mode-help">
              {customAgentModeHelp(form.mode)}
            </span>
          </div>

          <div className="settings-field commands-field">
            <span id="agent-scope-label">Scope</span>
            <div className="commands-scope-group" role="radiogroup" aria-labelledby="agent-scope-label">
              {scopeOption('project')}
              {scopeOption('global')}
            </div>
            <span className="muted commands-hint" id="agent-scope-hint">
              {editing
                ? 'Scope cannot be changed here; delete and recreate to move the agent.'
                : 'Project agents override global agents with the same name. Both stay listed here.'}
            </span>
          </div>

          <label className="settings-field commands-field" htmlFor="agent-model">
            <span className="commands-label-row">
              <span>Model (optional)</span>
              <span className="muted commands-count">{AGENT_MODEL_MAX_CHARS} max</span>
            </span>
            <select
              ref={modelRef}
              id="agent-model"
              className="text-input agents-select"
              value={selectedValue}
              title={id || undefined}
              onChange={(event) => {
                const value = event.target.value;
                if (value !== selectedValue) patch({ model: value });
              }}
              disabled={saving || disabled}
              aria-invalid={modelError ? 'true' : undefined}
              aria-describedby="agent-model-hint agent-model-error"
            >
              <option value="">Automatic — follow the chat model</option>
              {modelOptions}
              {unknownModel !== null && (
                <option value={selectedValue}>
                  {unknownModel} — {ambiguous ? 'duplicate model ID, unavailable to run' : 'not in catalog, falls back to Automatic'}
                </option>
              )}
            </select>
            <span id="agent-model-hint" className="muted commands-hint">
              Automatic follows the chat model.
              {!ambiguous && !unsupported && <> A missing model falls back to Automatic with a warning.</>}
              {selection && <> Selected route <code>{id}</code>.</>}
              {ambiguous && <> Duplicate model ID. This agent cannot run until you choose a unique model.</>}
              {unknownModel !== null && !ambiguous && (
                <> The saved id <code>{unknownModel}</code> is not in the current catalog — keep it or pick
                  Automatic.</>
              )}
            </span>
            <FieldError id="agent-model-error" message={modelError} />
          </label>

          {efforts.length > 0 && (
            <label className="settings-field commands-field" htmlFor="agent-effort">
              <span className="commands-label-row">Reasoning effort</span>
              <select
                ref={effortRef}
                id="agent-effort"
                className="text-input agents-select"
                value={id}
                onChange={(event) => patch({ model: event.target.value })}
                disabled={saving || disabled}
                aria-invalid={unsupported ? 'true' : undefined}
                aria-describedby="agent-effort-hint agent-model-error"
              >
                {unsupported && <option value={id} disabled>{id} — unsupported effort</option>}
                {efforts.map(({ value, label }) => <option key={value} value={value}>{label}</option>)}
              </select>
              <span id="agent-effort-hint" className="muted commands-hint">
                Inherit uses the configured effort. Provider default lets the model decide.
                A project or chat choice takes priority over this agent default.
              </span>
            </label>
          )}

          <div className="settings-field commands-field">
            <label htmlFor="agent-tools-mode">
              <span className="commands-label-row">
                <span>Tools</span>
                {toolsActive && toolCount > 0 && (
                  <span className="muted commands-count">{toolCount} tool{toolCount === 1 ? '' : 's'}</span>
                )}
              </span>
            </label>
            <select
              id="agent-tools-mode"
              className="text-input agents-select"
              value={form.toolsMode}
              onChange={(event) => patch({ toolsMode: event.target.value as CustomAgentToolsMode })}
              disabled={saving || disabled}
              aria-describedby="agent-tools-hint"
            >
              {TOOLS_MODE_OPTIONS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
            <input
              ref={toolsRef}
              id="agent-tools"
              className="text-input mono agents-tools-input"
              type="text"
              value={form.toolsText}
              onChange={(event) => patch({ toolsText: event.target.value })}
              placeholder={form.toolsMode === 'except' ? 'e.g. write, bash' : 'e.g. read, glob, grep'}
              spellCheck={false}
              autoComplete="off"
              autoCapitalize="off"
              disabled={!toolsActive || saving || disabled}
              aria-invalid={errors?.tools ? 'true' : undefined}
              aria-describedby="agent-tools-hint agent-tools-error"
            />
            <span id="agent-tools-hint" className="muted commands-hint">
              {form.toolsMode === 'inherit'
                ? 'Inherits the full parent toolset except the subagent tool (custom children can never recurse).'
                : form.toolsMode === 'allow'
                  ? 'Comma or space separated tool names. Only these parent tools are kept (the subagent tool is always removed). Leave blank to inherit.'
                  : 'Comma or space separated tool names to remove from the parent toolset (the subagent tool is always removed). Leave blank to inherit.'}
              {' '}Unknown names cannot enable anything; MCP tools use their exposed names.
            </span>
            <FieldError id="agent-tools-error" message={errors?.tools} />
          </div>

          <div
            ref={permissionsRef}
            className="settings-field commands-field agents-permissions"
            tabIndex={-1}
            data-agent-permissions
          >
            <span id="agent-permissions-label">Permissions</span>
            <span id="agent-permissions-hint" className="muted commands-hint">
              Per-agent permission map applied to this agent&apos;s tool calls. Inherit uses the global
              permission engine; Allow / Ask / Deny override it for matching actions and targets (a global
              agent map may widen, a project agent map can only narrow). Shell prefix allows still prompt
              for compound commands.
            </span>
            {form.scope === 'project' && (
              <p
                className="agents-narrow-hint"
                id="agent-permissions-narrow-hint"
                role="note"
                data-agent-permissions-narrow-hint
              >
                {PROJECT_AGENT_PERMISSION_HINT}
              </p>
            )}
            <div
              className="agents-permission-grid"
              role="group"
              aria-labelledby="agent-permissions-label"
            >
              {AGENT_PERMISSION_ACTIONS.map((action) => {
                const label = permissionActionLabel(action);
                const policy = form.permissionPolicies[action] ?? 'inherit';
                return (
                  <label
                    key={action}
                    className="agents-permission-action-row"
                    data-agent-permission-action={action}
                  >
                    <span className="agents-permission-action-label">{label}</span>
                    <select
                      className="text-input agents-select agents-permission-select"
                      value={policy}
                      onChange={(event) =>
                        setPermissionPolicy(action, event.target.value as AgentPermissionPolicy)
                      }
                      disabled={saving || disabled}
                      aria-label={`${label} permission`}
                      aria-describedby="agent-permissions-hint"
                      data-agent-permission-policy={action}
                    >
                      {AGENT_PERMISSION_POLICY_OPTIONS.map((option) => (
                        <option
                          key={option.value}
                          value={option.value}
                          disabled={form.scope === 'project' && option.value === 'allow'}
                        >
                          {option.label}
                        </option>
                      ))}
                    </select>
                  </label>
                );
              })}
            </div>

            <div className="agents-permission-patterns">
              <div className="agents-permission-patterns-head">
                <span className="agents-permission-patterns-title">Pattern rules</span>
                <button
                  type="button"
                  className="button button-quiet agents-permission-add"
                  onClick={addPermissionPattern}
                  disabled={saving || disabled}
                  data-agent-permission-add
                  aria-label="Add permission pattern rule"
                >
                  <Plus size={13} aria-hidden="true" />
                  Add pattern rule
                </button>
              </div>
              {form.permissionPatterns.length === 0 ? (
                <p className="muted commands-hint" data-agent-permission-empty>
                  No pattern rules. Add one to target specific paths, commands, URLs or prompts — for
                  example Shell <code>git *</code> → Allow with a <code>*</code> → Ask catch-all.
                </p>
              ) : (
                <ul className="agents-permission-pattern-list" aria-label="Permission pattern rules">
                  {form.permissionPatterns.map((row, index) => (
                    <li
                      key={`${index}-${row.action}`}
                      className="agents-permission-pattern-row"
                      data-agent-permission-row={index}
                    >
                      <select
                        className="text-input agents-select agents-permission-pattern-action"
                        value={row.action}
                        onChange={(event) =>
                          updatePermissionPattern(index, {
                            action: event.target.value as AgentPermissionPatternRow['action'],
                          })
                        }
                        disabled={saving || disabled}
                        aria-label={`Pattern rule ${index + 1} action`}
                      >
                        {AGENT_PERMISSION_ACTIONS.map((action) => (
                          <option key={action} value={action}>
                            {permissionActionLabel(action)}
                          </option>
                        ))}
                      </select>
                      <input
                        className="text-input mono agents-permission-pattern-input"
                        type="text"
                        value={row.pattern}
                        onChange={(event) =>
                          updatePermissionPattern(index, { pattern: event.target.value })
                        }
                        placeholder={row.action === 'shell' ? 'e.g. git *' : 'e.g. src/**'}
                        spellCheck={false}
                        autoComplete="off"
                        autoCapitalize="off"
                        disabled={saving || disabled}
                        aria-label={`Pattern rule ${index + 1} pattern`}
                        aria-invalid={errors?.permissions ? 'true' : undefined}
                        aria-describedby="agent-permissions-error"
                      />
                      <select
                        className="text-input agents-select agents-permission-pattern-effect"
                        value={row.effect}
                        onChange={(event) =>
                          updatePermissionPattern(index, {
                            effect: event.target.value as PermissionEffect,
                          })
                        }
                        disabled={saving || disabled}
                        aria-label={`Pattern rule ${index + 1} effect`}
                      >
                        {PERMISSION_EFFECT_OPTIONS.map((effect) => (
                          <option
                            key={effect}
                            value={effect}
                            disabled={form.scope === 'project' && effect === 'allow'}
                          >
                            {effect}
                          </option>
                        ))}
                      </select>
                      <button
                        type="button"
                        className="button button-quiet agents-permission-remove"
                        onClick={() => removePermissionPattern(index)}
                        disabled={saving || disabled}
                        aria-label={`Remove permission pattern rule ${index + 1}`}
                        title="Remove pattern rule"
                      >
                        <X size={13} aria-hidden="true" />
                      </button>
                    </li>
                  ))}
                </ul>
              )}
              <FieldError id="agent-permissions-error" message={errors?.permissions} />
            </div>
          </div>

          <div className="agents-field-row">
            <label className="settings-field commands-field" htmlFor="agent-temperature">
              <span className="commands-label-row">
                <span>Temperature (optional)</span>
                <span className="muted commands-count">0–2</span>
              </span>
              <input
                ref={temperatureRef}
                id="agent-temperature"
                className="text-input mono"
                type="text"
                inputMode="decimal"
                value={form.temperature}
                onChange={(event) => patch({ temperature: event.target.value })}
                placeholder="Automatic"
                autoComplete="off"
                spellCheck={false}
                disabled={saving || disabled}
                aria-invalid={errors?.temperature ? 'true' : undefined}
                aria-describedby="agent-temperature-hint agent-temperature-error"
              />
              <span id="agent-temperature-hint" className="muted commands-hint">
                Optional sampling temperature 0–2; blank keeps the model default.
              </span>
              <FieldError id="agent-temperature-error" message={errors?.temperature} />
            </label>
            <label className="settings-field commands-field" htmlFor="agent-steps">
              <span className="commands-label-row">
                <span>Steps (optional)</span>
                <span className="muted commands-count">1–100</span>
              </span>
              <input
                ref={stepsRef}
                id="agent-steps"
                className="text-input mono"
                type="text"
                inputMode="numeric"
                value={form.steps}
                onChange={(event) => patch({ steps: event.target.value })}
                placeholder="Default budget"
                autoComplete="off"
                spellCheck={false}
                disabled={saving || disabled}
                aria-invalid={errors?.steps ? 'true' : undefined}
                aria-describedby="agent-steps-hint agent-steps-error"
              />
              <span id="agent-steps-hint" className="muted commands-hint">
                Optional child/main step budget 1–100 (`steps`); blank keeps the model default.
              </span>
              <FieldError id="agent-steps-error" message={errors?.steps} />
            </label>
          </div>

          <label className="agents-hidden-toggle" htmlFor="agent-hidden">
            <input
              id="agent-hidden"
              type="checkbox"
              checked={form.hidden}
              onChange={(event) => patch({ hidden: event.target.checked })}
              disabled={saving || disabled}
              aria-describedby="agent-hidden-hint"
            />
            <span>
              <span className="agents-hidden-label">Hidden (disabled)</span>
              <span id="agent-hidden-hint" className="muted commands-hint">
                Writes <code>disabled: true</code> and <code>hidden: true</code>. This also disables
                lower-priority agents with the same name. Uncheck to enable this definition.
              </span>
            </span>
          </label>

          <label className="settings-field commands-field" htmlFor="agent-prompt">
            <span className="commands-label-row">
              <span>
                System prompt <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span className={`muted commands-count${promptOver ? ' is-over' : ''}`}>
                {promptBytes}/{AGENT_BODY_MAX_BYTES} bytes
              </span>
            </span>
            <textarea
              ref={promptRef}
              id="agent-prompt"
              className="text-input commands-template agents-prompt"
              value={form.prompt}
              onChange={(event) => patch({ prompt: event.target.value })}
              placeholder={'You are a careful reviewer.\n\nReview the change and report findings with file paths…'}
              rows={9}
              spellCheck={false}
              disabled={saving || disabled}
              aria-invalid={errors?.prompt ? 'true' : undefined}
              aria-describedby="agent-prompt-hint agent-prompt-error"
            />
            <span id="agent-prompt-hint" className="muted commands-hint">
              This Markdown body becomes the agent&apos;s system prompt. For a primary agent it is inserted
              before the workspace AGENTS.md instructions; for a subagent child it is the child&apos;s
              whole prompt. Max 32 KiB for the file (frontmatter included); frontmatter counts toward the
              bytes.
            </span>
            <FieldError id="agent-prompt-error" message={errors?.prompt} />
          </label>

          {editing && row !== null && row.extra_fields.length > 0 && (
            <p className="commands-extra-note" id="agent-extra-note">
              <span className="commands-extra-label">Preserved frontmatter</span>{' '}
              <code>{row.extra_fields.join(', ')}</code> — other keys in <code>{row.path}</code> are kept
              as-is when you save. Edit the file directly to change them.
            </p>
          )}
          {editing && row !== null && (
            <p className="commands-file-note muted">
              File: <code>{row.path}</code>
              {row.alias && ' (alias folder — read-only here; move it to agents/ to edit)'}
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
              Saving agent…
            </p>
          )}
          {disabled && !saving && (
            <p className="muted workspace-busy" role="status">
              An update is installing — the agent editor is read-only.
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
              className="button button-primary commands-save agents-save"
              disabled={saving || disabled}
              title={editing ? 'Save changes (Cmd/Ctrl+Enter)' : 'Create agent (Cmd/Ctrl+Enter)'}
            >
              {saving ? (
                <Spinner size={14} />
              ) : editing ? (
                <Pencil size={14} aria-hidden="true" />
              ) : (
                <Plus size={14} aria-hidden="true" />
              )}
              {saving ? 'Saving…' : editing ? 'Save changes' : 'Create agent'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}

/**
 * Delete confirmation for one custom agent file: alertdialog, initial focus on
 * Cancel, Escape/backdrop cancel when not busy, inline error keeps the dialog
 * open on failure. Names the exact scope + file path being removed.
 */
export function CustomAgentDeleteModal({
  row,
  busy,
  error,
  onCancel,
  onConfirm,
}: {
  row: CustomAgentRow;
  busy: boolean;
  error: string | null;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = busy;
  const scope = customAgentScopeLabel(row.scope);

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
        className="panel confirm-dialog delete-dialog commands-delete-dialog agents-delete-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="agent-delete-title"
        aria-describedby="agent-delete-desc agent-delete-footnote"
        tabIndex={-1}
      >
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true">
            <AlertTriangle size={16} />
          </span>
          <h3 id="agent-delete-title">Delete agent “{row.name}”?</h3>
        </div>
        <p id="agent-delete-desc">
          Removes the {scope.toLowerCase()} Markdown file <code>{row.path}</code>. Other agent files and the{' '}
          {scope.toLowerCase()} scope are not touched.
        </p>
        <p id="agent-delete-footnote" className="delete-dialog-footnote">
          {row.overrides_global
            ? `The global ${row.name} definition (if any) becomes effective again. `
            : row.shadowed
              ? `This ${scope.toLowerCase()} definition is currently shadowed by another ${row.name} definition. `
              : ''}
          {row.hidden ? 'This agent is currently hidden (not loaded). ' : ''}
          Deleting the selected primary agent falls back to Build. This cannot be undone.
        </p>
        {error !== null && (
          <div className="error-banner workspace-inline-error delete-inline-error" role="alert">
            {error}
          </div>
        )}
        {busy && (
          <p className="muted workspace-busy" role="status">
            <Spinner size={13} />
            Deleting agent…
          </p>
        )}
        <div className="confirm-actions workspace-actions">
          <button ref={cancelRef} type="button" className="button" onClick={onCancel} disabled={busy}>
            Cancel
          </button>
          <button
            type="button"
            className="button button-danger commands-delete-confirm agents-delete-confirm"
            onClick={onConfirm}
            disabled={busy}
            title={`Delete the ${scope.toLowerCase()} agent file`}
          >
            {busy ? <Spinner size={14} /> : <Trash2 size={14} aria-hidden="true" />}
            {busy ? 'Deleting…' : 'Delete agent'}
          </button>
        </div>
      </div>
    </div>
  );
}

/**
 * Settings → Agents page: list of project/global custom agent files with
 * New/Edit/Delete, notices, loading/error/retry and empty state. Saving and
 * deleting are allowed while a turn runs (the next turn uses the new files;
 * the picker/subagent schema refresh when idle); only an in-flight app update
 * locks the controls.
 */
export function AgentsPanel({
  defaultAgent,
  phase,
  locked,
  overview,
  loading,
  error,
  models,
  onRetry,
  onSave,
  onDelete,
}: {
  phase: ShellPhase;
  /** True while an app update is installing. */
  locked: boolean;
  overview: SettingsOverview | null;
  loading: boolean;
  error: string | null;
  models: readonly ModelDto[];
  onRetry: () => void;
  onSave: (input: CustomAgentInput) => Promise<string | null>;
  onDelete: (name: string, scope: CustomAgentScope) => Promise<string | null>;
  defaultAgent?: DefaultAgentControl;
}) {
  const [editor, setEditor] = useState<CustomAgentRow | 'new' | null>(null);
  const [pendingDelete, setPendingDelete] = useState<CustomAgentRow | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const deleteBusyRef = useRef(false);
  deleteBusyRef.current = deleting;

  const rows = overview?.custom_agent_rows ?? [];
  const notices = overview?.custom_agent_notices ?? [];
  const catalog = useMemo(() => rows.length ? agentModelIndex(models) : models, [models, rows.length]);
  const effectiveCount = rows.filter((row) => !row.shadowed && !row.hidden).length;
  const projectCount = rows.filter((row) => row.scope === 'project').length;
  const globalCount = rows.filter((row) => row.scope === 'global').length;

  async function save(input: CustomAgentInput): Promise<string | null> {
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
    <section aria-labelledby="settings-agents-title" className="commands-panel agents-panel">
      <SectionTitle>
        <span id="settings-agents-title">Agents</span>
      </SectionTitle>
      {phase === 'ready' && defaultAgent && (
        <DefaultAgentSetting key={defaultAgent.review?.workspace_path}
          control={defaultAgent} models={models} onRetry={onRetry} />
      )}
      <p className="settings-note">
        Custom agents are Markdown files in the active workspace&apos;s{' '}
        <code>.opencode/agents/</code> folder (Project) or the global <code>agents/</code> folder.
        Project agents override global agents with the same name. <strong>Primary</strong> agents
        appear in the composer agent picker and <code>@</code> menu; <strong>Subagent</strong> agents
        are called by the <code>subagent</code> tool; <strong>All</strong> is both. The prompt body
        becomes the agent&apos;s system prompt.
      </p>
      {phase !== 'ready' ? (
        <div className="card settings-unavailable">
          <div className="card-body stack-sm">
            <div className="settings-card-title">
              {phase === 'loading' ? 'Starting…' : 'Connect a provider'}
            </div>
            <p className="muted settings-card-description">
              {phase === 'loading'
                ? 'Custom agents are available when the runtime is ready.'
                : 'Finish setup to manage custom agents.'}
            </p>
          </div>
        </div>
      ) : loading && overview === null ? (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading custom agents…</span>
        </div>
      ) : error !== null && overview === null ? (
        <RetryRow error={`Could not load custom agents: ${error}`} onRetry={onRetry} />
      ) : overview === null ? (
        <RetryRow error="Custom agents are not available yet." onRetry={onRetry} />
      ) : (
        <>
          {error !== null && (
            <RetryRow error={`Could not refresh custom agents: ${error}`} onRetry={onRetry} />
          )}
          <div className="mcp-toolbar commands-toolbar">
            <div className="mcp-toolbar-copy">
              <span className="mcp-count">
                {rows.length} {rows.length === 1 ? 'file' : 'files'} · {effectiveCount} active
              </span>
              <span className="muted">
                · {projectCount} project · {globalCount} global
              </span>
            </div>
            <div className="mcp-toolbar-actions">
              <button
                type="button"
                className="button button-primary commands-add agents-add"
                onClick={() => setEditor('new')}
                disabled={locked}
                title={locked ? 'An update is installing' : 'Create a custom agent'}
              >
                <Plus size={14} aria-hidden="true" />
                New agent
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
            <div className="card commands-notices" role="status" aria-label="Agent loader notices">
              <div className="card-body">
                <div className="settings-card-title">
                  Some agent files were skipped or disabled (open them in your editor to fix)
                </div>
                <ul className="commands-notice-list">
                  {notices.map((notice, index) => (
                    <li key={`${index}-${notice}`} className="muted">
                      {notice}
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          )}
          {rows.length === 0 ? (
            <div className="card commands-empty agents-empty">
              <div className="card-body commands-empty-body">
                <span className="settings-empty-icon" aria-hidden="true">
                  <Bot size={18} />
                </span>
                <div>
                  <div className="settings-card-title">No custom agents yet</div>
                  <p className="muted settings-card-description">
                    Add <code>.opencode/agents/&lt;name&gt;.md</code> in the active workspace or in
                    the global <code>agents/</code> folder — or create one here. A primary agent
                    appears in the composer picker; a subagent agent is callable by the{' '}
                    <code>subagent</code> tool.
                  </p>
                  <button
                    type="button"
                    className="button commands-empty-add agents-empty-add"
                    onClick={() => setEditor('new')}
                    disabled={locked}
                  >
                    <Plus size={14} aria-hidden="true" />
                    New agent…
                  </button>
                </div>
              </div>
            </div>
          ) : (
            <ul className="commands-list agents-list" aria-label="Custom agents">
              {rows.map((row) => {
                const key = `${row.scope}:${row.alias ? 'alias' : 'canonical'}:${row.name}`;
                const editable = customAgentEditable(row);
                const deletable = customAgentDeletable(row);
                const reserved = isReservedAgentName(row.name);
                const formatError = agentNameFormatError(row.name);
                const title = row.alias
                  ? `This definition lives in the legacy agent/ alias folder; move it to agents/ to edit it here.`
                  : reserved
                    ? `${row.name} is a built-in agent name; this pre-existing file can be deleted but not edited here.`
                    : formatError !== null
                      ? `${row.name} is not a valid agent name; delete the file and recreate it with a slug name.`
                      : `Edit agent ${row.name}`;
                const sampling = customAgentSamplingSummary(row);
                const permissionBadge = customAgentPermissionBadge(row.permissions);
                const permissionSummary = customAgentPermissionSummary(row.permissions);
                const deleteTitle = row.alias
                  ? `Alias-folder files are read-only here; move ${row.path} to agents/ to delete it in Settings.`
                  : `Delete agent ${row.name} (${customAgentScopeLabel(row.scope)})`;
                return (
                  <li
                    key={key}
                    className={`commands-row agents-row${row.shadowed ? ' is-shadowed' : ''}${row.hidden ? ' is-hidden-agent' : ''}`}
                    data-agent-name={row.name}
                    data-agent-scope={row.scope}
                    data-agent-mode={row.mode}
                  >
                    <div className="commands-row-main">
                      <div className="commands-row-head">
                        <code className="commands-name mono">{row.name}</code>
                        <span
                          className={`settings-custom-agent-mode is-${row.mode} agents-mode-badge`}
                          data-agent-mode-badge={row.mode}
                        >
                          {customAgentModeLabel(row.mode)}
                        </span>
                        <Badge tone={row.scope === 'project' ? 'info' : 'muted'}>
                          {customAgentScopeLabel(row.scope)}
                        </Badge>
                        {row.overrides_global && (
                          <Badge
                            tone="warn"
                            title="A global definition with this name still exists; this project file wins at runtime."
                          >
                            Overrides global
                          </Badge>
                        )}
                        {row.shadowed && (
                          <Badge
                            tone="muted"
                            title="Hidden from the effective set by a same-named project definition, the canonical agents/ row, or the 64-agent cap; the file still exists."
                          >
                            Shadowed
                          </Badge>
                        )}
                        {row.hidden && (
                          <Badge
                            tone="warn"
                            title="The agent is disabled by this file or an earlier definition. Check disabled, disable, or hidden in the agent files."
                          >
                            Hidden — not loaded
                          </Badge>
                        )}
                        {row.alias && (
                          <Badge
                            tone="muted"
                            title="Loaded from the legacy agent/ alias folder. Writes target agents/, so this row is read-only here."
                          >
                            Alias folder — read-only
                          </Badge>
                        )}
                        {reserved && (
                          <Badge
                            tone="danger"
                            title="Built-in agent names cannot be replaced by new custom agents."
                          >
                            Built-in name
                          </Badge>
                        )}
                        {!reserved && formatError !== null && (
                          <Badge tone="danger">Invalid name</Badge>
                        )}
                        {row.extra_fields.length > 0 && (
                          <Badge
                            tone="muted"
                            title="These frontmatter keys are preserved verbatim when you edit the agent."
                          >
                            Preserves: {row.extra_fields.join(', ')}
                          </Badge>
                        )}
                        {permissionBadge !== null && (
                          <Badge
                            tone="info"
                            title={`Per-agent permission map: ${permissionSummary}`}
                          >
                            {permissionBadge}
                          </Badge>
                        )}
                      </div>
                      <p className="commands-row-description">
                        {customAgentDescription(row)}
                      </p>
                      <div className="commands-row-preview">
                        <span className="muted commands-preview-label">Prompt</span>
                        <code className="commands-preview mono">
                          {customAgentPromptPreview(row.prompt)}
                        </code>
                      </div>
                      <div className="commands-row-meta muted agents-row-meta">
                        <span>{row.path}</span>
                        <span>
                          Model: <strong>{agentModelBadge(row, catalog, 'route')}</strong>
                        </span>
                        <span>Tools: {row.tools}</span>
                        {permissionSummary.length > 0 && (
                          <span data-agent-permission-summary>Permissions: {permissionSummary}</span>
                        )}
                        {sampling.length > 0 && <span>{sampling}</span>}
                        {row.hidden ? (
                          <span>not loaded (hidden)</span>
                        ) : row.shadowed ? (
                          <span>shadowed — not effective</span>
                        ) : row.mode === 'all' ? (
                          <span>composer picker + @Agents and subagent tool</span>
                        ) : row.mode === 'primary' ? (
                          <span>composer picker + @Agents</span>
                        ) : (
                          <span>subagent tool</span>
                        )}
                      </div>
                    </div>
                    <div className="commands-row-actions">
                      <button
                        type="button"
                        className="button button-quiet commands-edit agents-edit"
                        onClick={() => setEditor(row)}
                        disabled={locked || !editable}
                        title={locked ? 'An update is installing' : title}
                        aria-label={`Edit agent ${row.name} (${customAgentScopeLabel(row.scope)})`}
                      >
                        <Pencil size={14} aria-hidden="true" />
                        Edit
                      </button>
                      <button
                        type="button"
                        className="button button-quiet commands-delete agents-delete"
                        onClick={() => {
                          setDeleteError(null);
                          setPendingDelete(row);
                        }}
                        disabled={locked || !deletable}
                        title={locked ? 'An update is installing' : deleteTitle}
                        aria-label={`Delete agent ${row.name} (${customAgentScopeLabel(row.scope)})`}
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
          <p className="muted settings-footnote commands-footnote agents-footnote">
            Saving updates the composer picker, <code>@</code>Agents and the <code>subagent</code> tool
            schema as soon as the displayed turn is idle; the next turn always builds a fresh runtime
            from the saved prompt/model/tools. While a turn runs the file is saved immediately and the
            picker/schema refresh is deferred until the turn finishes. The active chat is preserved;
            deleting the selected primary falls back to Build. Agents are Markdown files, the{' '}
            <code>agent/</code> alias folder is read-only here (writes target <code>agents/</code>), and{' '}
            per-agent <code>permission</code> maps are edited above and enforced for primary and custom
            subagent tool calls (project agents can only narrow; Explore/General and Build stay on the
            global engine).
          </p>
        </>
      )}

      {editor !== null && (
        <CustomAgentModal
          row={editor === 'new' ? null : editor}
          models={models}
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
        <CustomAgentDeleteModal
          row={pendingDelete}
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
