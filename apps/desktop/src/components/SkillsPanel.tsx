// Settings → Skills (T86): manage custom skills loaded from
// `.opencode/skills/<id>/SKILL.md` (Project) and the global `skills/<id>/`
// folder.
//
// The list shows every project/global `SKILL.md` row (including a global skill
// shadowed by a same-id project skill and pre-existing hand-written rows whose
// id is invalid/reserved: those stay deletable but are edit-disabled), with
// scope/override/shadow badges, description, instructions preview, preserved
// frontmatter hints, file path and loader notices. New/Edit uses an accessible
// dialog with the same validation as the Rust host (slug id, reserved ids,
// optional display name ≤120 chars, description ≤240 chars, instructions ≤32
// KiB), focus trap, Escape cancel and Cmd/Ctrl+Enter save. Delete asks for
// confirmation and names the exact file; extra files in the skill folder are
// never deleted.
//
// Saving/deleting is allowed while a turn runs: `@Skills` reads the files live
// so it updates at once; the `skill` tool registry and prompt listing refresh
// immediately when the displayed session is idle and on the next turn
// otherwise (the host applies a deferred refresh on the next idle snapshot).
import { useEffect, useRef, useState } from 'react';
import type { FormEvent, KeyboardEvent as ReactKeyboardEvent } from 'react';
import { AlertTriangle, Pencil, Plus, Sparkles, Trash2, X } from 'lucide-react';
import type {
  CustomSkillInput,
  CustomSkillRow,
  CustomSkillScope,
  SettingsOverview,
} from '../contract';
import {
  SKILL_BODY_MAX_BYTES,
  SKILL_DESCRIPTION_MAX_CHARS,
  SKILL_DISPLAY_NAME_MAX_CHARS,
  SKILL_ID_MAX_CHARS,
  compatibleSkillRows,
  type CompatibleSkillControls,
  customSkillBodyPreview,
  customSkillDescription,
  customSkillDisplayName,
  customSkillEditable,
  customSkillFormFromRow,
  customSkillFormHasErrors,
  customSkillInputFromForm,
  customSkillScopeLabel,
  isReservedSkillId,
  skillBodyByteLength,
  skillIdFormatError,
  validateCustomSkillForm,
  type CustomSkillFormErrors,
  type CustomSkillFormState,
} from '../lib/skills';
import { hasOptInState } from '../lib/localFeatures';
import { ToggleSwitch, useSwitchFocusRestore } from './SettingsPages';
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
 * Add (`row` null) or edit one custom skill. `onSave` resolves with the clean
 * host error string, or `null` on success (the parent closes the dialog).
 */
export function CustomSkillModal({
  row,
  disabled = false,
  onCancel,
  onSave,
}: {
  /** The row being edited, or null to create a new skill. */
  row: CustomSkillRow | null;
  /** True while an update is installing (dialog read-only). */
  disabled?: boolean;
  onCancel: () => void;
  onSave: (input: CustomSkillInput) => Promise<string | null>;
}) {
  const editing = row !== null;
  const [form, setForm] = useState<CustomSkillFormState>(() => customSkillFormFromRow(row));
  const [errors, setErrors] = useState<CustomSkillFormErrors | null>(null);
  const [serverError, setServerError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const formRef = useRef<HTMLFormElement>(null);
  const idRef = useRef<HTMLInputElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const descriptionRef = useRef<HTMLInputElement>(null);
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
    else idRef.current?.focus();
  }, [editing]);

  function patch(next: Partial<CustomSkillFormState>) {
    setForm((previous) => ({ ...previous, ...next }));
    setErrors(null);
    setServerError(null);
  }

  async function save() {
    if (savingRef.current || disabled) return;
    const nextErrors = validateCustomSkillForm(form);
    if (customSkillFormHasErrors(nextErrors)) {
      setErrors(nextErrors);
      setServerError(null);
      if (nextErrors.id !== undefined) idRef.current?.focus();
      else if (nextErrors.name !== undefined) nameRef.current?.focus();
      else if (nextErrors.description !== undefined) descriptionRef.current?.focus();
      else bodyRef.current?.focus();
      return;
    }
    setErrors(null);
    setServerError(null);
    savingRef.current = true;
    setSaving(true);
    const message = await onSave(customSkillInputFromForm(form));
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

  const idEditable = !editing && !saving;
  const scopeEditable = !editing && !saving;
  const idValue = form.id.trim();
  const descriptionCount = form.description.trim().length;
  const nameCount = form.name.trim().length;
  const bodyBytes = skillBodyByteLength(form.body.trim());
  const bodyOver = bodyBytes > SKILL_BODY_MAX_BYTES;

  function scopeOption(scope: CustomSkillScope) {
    const selected = form.scope === scope;
    const hint =
      scope === 'project'
        ? `Active workspace: .opencode/skills/${idValue.length > 0 ? idValue : '<id>'}/SKILL.md`
        : `Global config: skills/${idValue.length > 0 ? idValue : '<id>'}/SKILL.md`;
    return (
      <label
        key={scope}
        className={`commands-scope-option${selected ? ' is-active' : ''}${!scopeEditable ? ' is-disabled' : ''}`}
      >
        <input
          type="radio"
          name="skill-scope"
          value={scope}
          checked={selected}
          onChange={() => patch({ scope })}
          disabled={!scopeEditable}
        />
        <span className="commands-scope-copy">
          <span className="commands-scope-title">
            {customSkillScopeLabel(scope)}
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
        className="panel confirm-dialog commands-dialog skills-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="skill-dialog-title"
        aria-describedby="skill-dialog-desc"
        aria-busy={saving || undefined}
        tabIndex={-1}
      >
        <div className="commands-dialog-heading">
          <span className="commands-dialog-icon" aria-hidden="true">
            <Sparkles size={16} />
          </span>
          <div className="commands-dialog-heading-copy">
            <h3 id="skill-dialog-title">
              {editing ? `Edit skill ${form.id}` : 'New skill'}
            </h3>
            <p id="skill-dialog-desc" className="muted">
              {editing
                ? 'Saves SKILL.md in place. Other frontmatter keys are preserved.'
                : 'Create reusable instructions for a skill. It appears in @Skills as soon as you save.'}
            </p>
          </div>
          <button
            type="button"
            className="button button-quiet commands-dialog-close"
            onClick={onCancel}
            disabled={saving}
            aria-label="Close skill editor"
            title="Close (Esc)"
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>

        <form
          ref={formRef}
          className="commands-form"
          onSubmit={submit}
          onKeyDown={handleKeyDown}
          noValidate
        >
          <label className="settings-field commands-field" htmlFor="skill-id">
            <span className="commands-label-row">
              <span>
                Skill id <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span className="muted commands-count">
                {form.id.trim().length}/{SKILL_ID_MAX_CHARS}
              </span>
            </span>
            <span className="commands-name-input">
              <span className="commands-name-prefix mono" aria-hidden="true">
                @
              </span>
              <input
                ref={idRef}
                id="skill-id"
                className="text-input mono"
                type="text"
                value={form.id}
                onChange={(event) => patch({ id: event.target.value })}
                placeholder="e.g. release-notes"
                spellCheck={false}
                autoComplete="off"
                autoCapitalize="off"
                disabled={!idEditable}
                aria-invalid={errors?.id ? 'true' : undefined}
                aria-describedby="skill-id-hint skill-id-error"
              />
            </span>
            <span id="skill-id-hint" className="muted commands-hint">
              {editing
                ? 'Skill ids cannot be renamed here; delete and recreate to rename.'
                : 'Lowercase letters, numbers, `-` or `_` (max 32). Used as the folder name and the @mention; `skill`/`skills` are reserved.'}
            </span>
            <FieldError id="skill-id-error" message={errors?.id} />
          </label>

          <label className="settings-field commands-field" htmlFor="skill-name">
            <span className="commands-label-row">
              <span>Display name (optional)</span>
              <span
                className={`muted commands-count${nameCount > SKILL_DISPLAY_NAME_MAX_CHARS ? ' is-over' : ''}`}
              >
                {nameCount}/{SKILL_DISPLAY_NAME_MAX_CHARS}
              </span>
            </span>
            <input
              ref={nameRef}
              id="skill-name"
              className="text-input"
              type="text"
              value={form.name}
              onChange={(event) => patch({ name: event.target.value })}
              placeholder={form.id.trim().length > 0 ? form.id.trim() : 'e.g. Release Notes'}
              autoComplete="off"
              disabled={saving || disabled}
              aria-invalid={errors?.name ? 'true' : undefined}
              aria-describedby="skill-name-hint skill-name-error"
            />
            <span id="skill-name-hint" className="muted commands-hint">
              Shown in @Skills and the model&apos;s available-skills listing. Leave blank to use the
              id.
            </span>
            <FieldError id="skill-name-error" message={errors?.name} />
          </label>

          <label className="settings-field commands-field" htmlFor="skill-description">
            <span className="commands-label-row">
              <span>
                Description <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span
                className={`muted commands-count${descriptionCount > SKILL_DESCRIPTION_MAX_CHARS ? ' is-over' : ''}`}
              >
                {descriptionCount}/{SKILL_DESCRIPTION_MAX_CHARS}
              </span>
            </span>
            <input
              ref={descriptionRef}
              id="skill-description"
              className="text-input"
              type="text"
              value={form.description}
              onChange={(event) => patch({ description: event.target.value })}
              placeholder="e.g. Write user-facing release notes from the pending diff"
              autoComplete="off"
              disabled={saving || disabled}
              aria-invalid={errors?.description ? 'true' : undefined}
              aria-describedby="skill-description-hint skill-description-error"
            />
            <span id="skill-description-hint" className="muted commands-hint">
              One line shown in @Skills, this list and the model&apos;s available-skills listing.
              The model decides when to load the skill from it.
            </span>
            <FieldError id="skill-description-error" message={errors?.description} />
          </label>

          <div className="settings-field commands-field">
            <span id="skill-scope-label">Scope</span>
            <div
              className="commands-scope-group"
              role="radiogroup"
              aria-labelledby="skill-scope-label"
            >
              {scopeOption('project')}
              {scopeOption('global')}
            </div>
            <span className="muted commands-hint" id="skill-scope-hint">
              {editing
                ? 'Scope cannot be changed here; delete and recreate to move the skill.'
                : 'Project skills override global skills with the same id. Both stay listed here.'}
            </span>
          </div>

          <label className="settings-field commands-field" htmlFor="skill-body">
            <span className="commands-label-row">
              <span>
                Instructions <span className="commands-required" aria-hidden="true">*</span>
              </span>
              <span className={`muted commands-count${bodyOver ? ' is-over' : ''}`}>
                {bodyBytes}/{SKILL_BODY_MAX_BYTES} bytes
              </span>
            </span>
            <textarea
              ref={bodyRef}
              id="skill-body"
              className="text-input commands-template skills-body"
              value={form.body}
              onChange={(event) => patch({ body: event.target.value })}
              placeholder={'# Release notes workflow\n\n1. Group changes by user impact.\n2. Keep it short.'}
              rows={8}
              spellCheck={false}
              disabled={saving || disabled}
              aria-invalid={errors?.body ? 'true' : undefined}
              aria-describedby="skill-body-hint skill-body-error"
            />
            <span id="skill-body-hint" className="muted commands-hint">
              The model loads these instructions when it uses the skill. Markdown body only — the
              editor writes the frontmatter. Max 32 KiB.
            </span>
            <span className="commands-template-meta muted" aria-live="polite">
              Referenced as <code>@{form.id.trim().length > 0 ? form.id.trim() : '<id>'}</code> in a
              message, or through the <code>skill</code> tool. The body is never auto-dumped into
              the prompt.
            </span>
            <FieldError id="skill-body-error" message={errors?.body} />
          </label>

          {editing && row !== null && row.extra_fields.length > 0 && (
            <p className="commands-extra-note" id="skill-extra-note">
              <span className="commands-extra-label">Preserved frontmatter</span>{' '}
              <code>{row.extra_fields.join(', ')}</code> — other keys in <code>{row.path}</code> are
              kept as-is when you save. Edit the file directly to change them.
            </p>
          )}
          {editing && row !== null && (
            <p className="commands-file-note muted">
              File: <code>{row.path}</code>
            </p>
          )}
          {!editing && (
            <p className="commands-file-note muted" id="skill-target-note">
              Writes:{' '}
              <code>
                {form.scope === 'project'
                  ? `.opencode/skills/${form.id.trim().length > 0 ? form.id.trim() : '<id>'}/SKILL.md`
                  : `skills/${form.id.trim().length > 0 ? form.id.trim() : '<id>'}/SKILL.md`}
              </code>{' '}
              ({customSkillScopeLabel(form.scope)})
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
              Saving skill…
            </p>
          )}
          {disabled && !saving && (
            <p className="muted workspace-busy" role="status">
              An update is installing — the skill editor is read-only.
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
              title={editing ? 'Save changes (Cmd/Ctrl+Enter)' : 'Create skill (Cmd/Ctrl+Enter)'}
            >
              {saving ? (
                <Spinner size={14} />
              ) : editing ? (
                <Pencil size={14} aria-hidden="true" />
              ) : (
                <Plus size={14} aria-hidden="true" />
              )}
              {saving ? 'Saving…' : editing ? 'Save changes' : 'Create skill'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}

/**
 * Delete confirmation for one custom skill `SKILL.md`: alertdialog, initial
 * focus on Cancel, Escape/backdrop cancel when not busy, inline error keeps the
 * dialog open on failure. Names the exact scope + file path being removed.
 */
export function CustomSkillDeleteModal({
  row,
  busy,
  error,
  onCancel,
  onConfirm,
}: {
  row: CustomSkillRow;
  busy: boolean;
  error: string | null;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const busyRef = useRef(busy);
  busyRef.current = busy;
  const scope = customSkillScopeLabel(row.scope);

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
        className="panel confirm-dialog delete-dialog commands-delete-dialog skills-delete-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="skill-delete-title"
        aria-describedby="skill-delete-desc skill-delete-footnote"
        tabIndex={-1}
      >
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true">
            <AlertTriangle size={16} />
          </span>
          <h3 id="skill-delete-title">Delete skill “@{row.id}”?</h3>
        </div>
        <p id="skill-delete-desc">
          Removes the {scope.toLowerCase()} <code>SKILL.md</code> at <code>{row.path}</code>.
          Other files in the skill folder (for example <code>scripts/</code> or{' '}
          <code>references/</code>) are kept untouched; the folder is removed only when it is
          empty. Other skills and the {scope.toLowerCase()} scope are not touched.
        </p>
        <p id="skill-delete-footnote" className="delete-dialog-footnote">
          {row.overrides_global
            ? `The global @${row.id} skill (if any) becomes active again. `
            : row.shadowed
              ? `This global skill is currently shadowed by a project @${row.id} skill. `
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
            Deleting skill…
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
            title={`Delete the ${scope.toLowerCase()} skill file`}
          >
            {busy ? <Spinner size={14} /> : <Trash2 size={14} aria-hidden="true" />}
            {busy ? 'Deleting…' : 'Delete skill'}
          </button>
        </div>
      </div>
    </div>
  );
}

function CompatibleSkills({
  controls, overview, locked, onRetry,
}: {
  controls: CompatibleSkillControls;
  overview: SettingsOverview;
  locked: boolean;
  onRetry: () => void;
}) {
  const available = controls.current && !!overview.compatible_skills_workspace &&
    hasOptInState(overview, 'compatible_skills');
  const enabled = available && overview.compatible_skills === true;
  const veto = enabled && overview.compatible_skills_blocked === true;
  const rows = enabled && !veto ? compatibleSkillRows(overview) : [];
  const disabled = !available || locked || controls.locked || controls.busy;
  const remember = useSwitchFocusRestore(controls.pending, disabled);
  const label = 'Compatible project skills';
  const note = 'compatible-skills-note';
  return (
    <div className="card settings-pref-card compatible-skills">
      <div className="settings-pref-row">
        <div className="settings-pref-title">{label}</div>
        <div className="settings-pref-control">
          <ToggleSwitch
            label={label}
            descriptionId={note}
            checked={enabled}
            disabled={disabled || controls.pending}
            onChange={(next) => {
              remember(note);
              controls.onSet(next);
            }}
          />
        </div>
        <div className="muted settings-pref-desc" id={note}>
          Look in <code>.agents/skills</code> and <code>.claude/skills</code>, plus nested folders
          and standalone files in <code>.opencode/skills</code>. Off by default. Applies to every
          project unless it opts out.
          <p>
            Enable only for projects you trust. The model may see names and descriptions.
            Calling the <code>skill</code> tool loads the full instructions.
          </p>
          <div role="status">
            {!available ? 'Update the desktop app to use compatible project skills.'
              : controls.pending ? 'Saving…'
              : veto ? 'Enabled globally but disabled in this project.'
              : enabled && rows?.length === 0 ? 'No compatible skills found in this project.' : null}
            {available && controls.busy && ' Finish running chats before changing this setting.'}
          </div>
        </div>
      </div>
      {controls.error && <div className="error-banner settings-error-row" role="alert">{controls.error}</div>}
      {rows === null ? (
        <RetryRow error="Could not verify the skills for this project." onRetry={onRetry} />
      ) : rows.length > 0 && (
        <details>
          <summary>{rows.length} read-only project {rows.length === 1 ? 'skill' : 'skills'}</summary>
          <ul aria-label="Read-only project skills">
            {rows.map(({ id, name, path, autoinvoke }) => (
              <li key={id}>
                <span><bdi>{name}</bdi> <code dir="ltr">@{id}</code></span>
                <span className="muted">{autoinvoke ? 'Eligible for model guidance' : 'Explicit ID only'}</span>
                <code className="muted" dir="ltr">{path}</code>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

/**
 * Settings → Skills page: list of project/global custom skills with
 * New/Edit/Delete, notices, loading/error/retry and empty state. Saving and
 * deleting are allowed while a turn runs (`@Skills` is read live; the running
 * turn is untouched). Discovery changes require an idle runtime.
 */
export function SkillsPanel({
  compatibility,
  phase,
  locked,
  overview,
  loading,
  error,
  onRetry,
  onSave,
  onDelete,
}: {
  phase: ShellPhase;
  /** True while an app update is installing. */
  locked: boolean;
  compatibility?: CompatibleSkillControls;
  overview: SettingsOverview | null;
  loading: boolean;
  error: string | null;
  onRetry: () => void;
  onSave: (input: CustomSkillInput) => Promise<string | null>;
  onDelete: (id: string, scope: CustomSkillScope) => Promise<string | null>;
}) {
  const [editor, setEditor] = useState<CustomSkillRow | 'new' | null>(null);
  const [pendingDelete, setPendingDelete] = useState<CustomSkillRow | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const deleteBusyRef = useRef(false);
  deleteBusyRef.current = deleting;

  const editLocked = locked || !!compatibility?.pending;
  const rows = overview?.custom_skill_rows ?? [];
  const notices = overview?.custom_skill_notices ?? [];
  const effectiveCount = rows.filter((row) => !row.shadowed).length;
  const projectCount = rows.filter((row) => row.scope === 'project').length;
  const globalCount = rows.filter((row) => row.scope === 'global').length;

  async function save(input: CustomSkillInput): Promise<string | null> {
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
      message = await onDelete(target.id, target.scope);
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
    <section aria-labelledby="settings-skills-title" className="commands-panel skills-panel">
      <SectionTitle>
        <span id="settings-skills-title">Skills</span>
      </SectionTitle>
      <p className="settings-note">
        Skills are reusable instructions. Mention <code>@&lt;id&gt;</code> in a message or
        let the model load a matching skill on demand. Editable project skills
        in <code>.opencode/skills/&lt;id&gt;/SKILL.md</code> override global skills with the same id.
      </p>
      {phase !== 'ready' ? (
        <div className="card settings-unavailable">
          <div className="card-body stack-sm">
            <div className="settings-card-title">
              {phase === 'loading' ? 'Starting…' : 'Connect a provider'}
            </div>
            <p className="muted settings-card-description">
              {phase === 'loading'
                ? 'Custom skills are available when the runtime is ready.'
                : 'Finish setup to manage custom skills.'}
            </p>
          </div>
        </div>
      ) : loading && overview === null ? (
        <div className="settings-loading" role="status">
          <Spinner size={15} />
          <span>Loading custom skills…</span>
        </div>
      ) : error !== null && overview === null ? (
        <RetryRow error={`Could not load custom skills: ${error}`} onRetry={onRetry} />
      ) : overview === null ? (
        <RetryRow error="Custom skills are not available yet." onRetry={onRetry} />
      ) : (
        <>
          {error !== null && (
            <RetryRow error={`Could not refresh custom skills: ${error}`} onRetry={onRetry} />
          )}
          {compatibility && (
            <CompatibleSkills
              controls={compatibility}
              overview={overview}
              locked={locked || loading || !!error || !!editor || !!pendingDelete}
              onRetry={onRetry}
            />
          )}
          <div className="mcp-toolbar commands-toolbar">
            <div className="mcp-toolbar-copy">
              <span className="mcp-count">
                {rows.length} {rows.length === 1 ? 'file' : 'files'} · {effectiveCount} active
              </span>
              <span className="muted">
                · {projectCount} project · {globalCount} global · @Skills live
              </span>
            </div>
            <div className="mcp-toolbar-actions">
              <button
                type="button"
                className="button button-primary commands-add"
                onClick={() => setEditor('new')}
                disabled={editLocked}
                title={locked ? 'An update is installing' : 'Create a custom skill'}
              >
                <Plus size={14} aria-hidden="true" />
                New skill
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
            <div className="card commands-notices" role="status" aria-label="Skill loader notices">
              <div className="card-body">
                <div className="settings-card-title">
                  Some skill files were skipped (open them in your editor to fix)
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
                  <Sparkles size={18} />
                </span>
                <div>
                  <div className="settings-card-title">No custom skills yet</div>
                  <p className="muted settings-card-description">
                    Create reusable instructions for a skill. Skills live as{' '}
                    <code>.opencode/skills/&lt;id&gt;/SKILL.md</code> in the active workspace or in
                    the global <code>skills/</code> folder; the model loads the body only when it
                    mentions <code>@&lt;id&gt;</code> or calls the <code>skill</code> tool.
                  </p>
                  <button
                    type="button"
                    className="button commands-empty-add"
                    onClick={() => setEditor('new')}
                    disabled={editLocked}
                  >
                    <Plus size={14} aria-hidden="true" />
                    Add a skill…
                  </button>
                </div>
              </div>
            </div>
          ) : (
            <ul className="commands-list skills-list" aria-label="Custom skills">
              {rows.map((row) => {
                const key = `${row.scope}:${row.id}`;
                const editable = customSkillEditable(row);
                const reserved = isReservedSkillId(row.id);
                const formatError = skillIdFormatError(row.id);
                const displayName = customSkillDisplayName(row);
                const title = reserved
                  ? `@${row.id} is a reserved skill id; this pre-existing folder can be deleted but not edited here.`
                  : formatError !== null
                    ? `@${row.id} is not a valid skill id; delete the folder and recreate it with a slug id.`
                    : `Edit @${row.id}`;
                return (
                  <li
                    key={key}
                    className={`commands-row skills-row${row.shadowed ? ' is-shadowed' : ''}`}
                    data-skill-id={row.id}
                    data-skill-scope={row.scope}
                  >
                    <div className="commands-row-main">
                      <div className="commands-row-head">
                        <code className="commands-name mono">@{row.id}</code>
                        {displayName !== null && (
                          <span className="skills-display-name">{displayName}</span>
                        )}
                        <Badge tone={row.scope === 'project' ? 'info' : 'muted'}>
                          {customSkillScopeLabel(row.scope)}
                        </Badge>
                        {row.overrides_global && (
                          <Badge
                            tone="warn"
                            title="A global skill with this id still exists; this project SKILL.md wins in @Skills and the skill tool."
                          >
                            Overrides global
                          </Badge>
                        )}
                        {row.shadowed && (
                          <Badge
                            tone="muted"
                            title="Hidden from @Skills and the skill tool by a same-id project skill; the file still exists."
                          >
                            Shadowed by project
                          </Badge>
                        )}
                        {reserved && (
                          <Badge
                            tone="danger"
                            title="Reserved ids (`skill`, `skills`) belong to the skill machinery; new skills cannot use them."
                          >
                            Reserved id
                          </Badge>
                        )}
                        {!reserved && formatError !== null && (
                          <Badge tone="danger">Invalid id</Badge>
                        )}
                        {row.extra_fields.length > 0 && (
                          <Badge
                            tone="muted"
                            title="These frontmatter keys are preserved verbatim when you edit the skill."
                          >
                            Preserves: {row.extra_fields.join(', ')}
                          </Badge>
                        )}
                      </div>
                      <p className="commands-row-description">{customSkillDescription(row)}</p>
                      <div className="commands-row-preview">
                        <span className="muted commands-preview-label">Instructions</span>
                        <code className="commands-preview mono">
                          {customSkillBodyPreview(row.body)}
                        </code>
                      </div>
                      <div className="commands-row-meta muted">
                        <span>{row.path}</span>
                        <span>{skillBodyByteLength(row.body.trim())} bytes</span>
                      </div>
                    </div>
                    <div className="commands-row-actions">
                      <button
                        type="button"
                        className="button button-quiet commands-edit"
                        onClick={() => setEditor(row)}
                        disabled={editLocked || !editable}
                        title={locked ? 'An update is installing' : title}
                        aria-label={`Edit @${row.id} (${customSkillScopeLabel(row.scope)})`}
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
                        disabled={editLocked}
                        title={`Delete @${row.id} (${customSkillScopeLabel(row.scope)})`}
                        aria-label={`Delete @${row.id} (${customSkillScopeLabel(row.scope)})`}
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
            Saving updates <code>@Skills</code> immediately without restarting; the{' '}
            <code>skill</code> tool and prompt listing refresh right away when no turn is running,
            otherwise on the next turn. Skills are plain Markdown instructions: the body is loaded
            only on demand, extra files in the skill folder stay untouched, and unknown frontmatter
            is preserved when present but not editable here. Deleting removes only{' '}
            <code>SKILL.md</code>.
          </p>
        </>
      )}

      {editor !== null && (
        <CustomSkillModal
          row={editor === 'new' ? null : editor}
          disabled={editLocked}
          onCancel={() => setEditor(null)}
          onSave={async (input) => {
            const message = await save(input);
            if (message === null) setEditor(null);
            return message;
          }}
        />
      )}
      {pendingDelete !== null && (
        <CustomSkillDeleteModal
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
