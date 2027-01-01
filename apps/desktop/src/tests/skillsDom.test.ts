// @vitest-environment jsdom
// T86 DOM tests: Settings → Skills list (project/global rows, shadowing,
// reserved/invalid-id editability, notices, counts, empty/loading/error/retry)
// and the New/Edit/Delete dialogs (inline validation, server errors,
// Cmd/Ctrl+Enter save, initial focus, focus trap, Escape cancel, destructive
// confirm).
import { act, createElement } from 'react';
import type { ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SkillsPanel } from '../components/SkillsPanel';
import type { CustomSkillInput, CustomSkillRow, SettingsOverview } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function skill(overrides: Partial<CustomSkillRow> = {}): CustomSkillRow {
  return {
    id: 'release-notes',
    name: 'Release Notes',
    description: 'Write user-facing release notes from the pending diff.',
    body: '# Release notes workflow\n\n1. Group changes by user impact.\n2. Keep it short.',
    scope: 'project',
    path: '/work/.opencode/skills/release-notes/SKILL.md',
    overrides_global: false,
    shadowed: false,
    extra_fields: [],
    ...overrides,
  };
}

function overview(rows: CustomSkillRow[], notices: string[] = []): SettingsOverview {
  return {
    config_path: '/home/tester/.config/opencode-rs/config.toml',
    title_model: null,
    auto_resume: true,
    subagent_model: null,
    general_model: null,
    custom_agents: [],
    custom_agent_notices: [],
    custom_agent_rows: [],
    custom_commands: [],
    custom_command_notices: [],
    custom_skill_rows: rows,
    custom_skill_notices: notices,
    websearch_provider: 'auto',
    tavily_key_set: false,
    exa_key_set: false,
    permissions: [],
    mcp_servers: [],
  };
}

function button(scope: ParentNode, label: string): HTMLButtonElement | null {
  return (
    (Array.from(scope.querySelectorAll('button')).find((candidate) =>
      candidate.textContent?.includes(label),
    ) as HTMLButtonElement | undefined) ?? null
  );
}

function input(scope: ParentNode, id: string): HTMLInputElement {
  const element = scope.querySelector<HTMLInputElement>(`#${id}`);
  expect(element, `#${id} should exist`).not.toBeNull();
  return element as HTMLInputElement;
}

function textarea(scope: ParentNode, id: string): HTMLTextAreaElement {
  const element = scope.querySelector<HTMLTextAreaElement>(`#${id}`);
  expect(element, `#${id} should exist`).not.toBeNull();
  return element as HTMLTextAreaElement;
}

describe('SkillsPanel — custom skills list (T86)', () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  function renderPanel(overrides: Partial<ComponentProps<typeof SkillsPanel>> = {}) {
    const onSave = vi.fn(async (_input: CustomSkillInput) => null as string | null);
    const onDelete = vi.fn(async (_id: string, _scope: 'project' | 'global') => null as string | null);
    const onRetry = vi.fn();
    const props: ComponentProps<typeof SkillsPanel> = {
      phase: 'ready',
      locked: false,
      overview: overview([]),
      loading: false,
      error: null,
      onRetry,
      onSave,
      onDelete,
      ...overrides,
    };
    act(() => {
      root.render(createElement(SkillsPanel, props));
    });
    return { onSave, onDelete, onRetry, props };
  }

  it('visits the chosen skill scope once and reveals the full instructions above Save', () => {
    const { onSave } = renderPanel();
    act(() => button(container, 'New skill')!.click());
    const dialog = container.querySelector<HTMLElement>('.commands-editor')!;
    const actions = dialog.querySelector<HTMLElement>('.commands-dialog-actions')!;
    const body = textarea(dialog, 'skill-body');
    const current = dialog.querySelector<HTMLInputElement>('input[name=skill-scope]:checked')!;
    const other = dialog.querySelector<HTMLInputElement>('input[name=skill-scope]:not(:checked)')!;
    const step = (shiftKey = false) => act(() => {
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'Tab', shiftKey, bubbles: true, cancelable: true,
      }));
    });
    input(dialog, 'skill-description').focus();
    step();
    expect(document.activeElement).toBe(current);
    act(() => other.click());
    expect([current.tabIndex, other.tabIndex]).toEqual([-1, 0]);
    other.focus();
    dialog.getBoundingClientRect = () => new DOMRect(0, 20, 700, 400);
    actions.getBoundingClientRect = () => new DOMRect(0, 350, 700, 70);
    body.closest('label')!.getBoundingClientRect = () => new DOMRect(0, 160, 640, 270);
    body.getBoundingClientRect = () => new DOMRect(0, 190, 640, 200);
    step();
    expect(document.activeElement).toBe(body);
    expect(dialog.scrollTop).toBe(88);
    expect(container.scrollTop).toBe(0);
    step(true);
    expect(document.activeElement).toBe(other);
    step(true);
    expect(document.activeElement).toBe(input(dialog, 'skill-description'));
    expect(onSave).not.toHaveBeenCalled();
  });

  it('keeps the skill draft open when Ctrl+Enter confirms an IME candidate', () => {
    renderPanel();
    act(() => button(container, 'New skill')?.click());
    const field = textarea(container, 'skill-body');
    const submit = vi.spyOn(field.form!, 'requestSubmit').mockImplementation(() => {});
    field.focus();
    const confirm = () => field.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', ctrlKey: true, bubbles: true, cancelable: true,
    }));
    act(() => {
      field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      confirm();
      field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    });
    expect(submit).not.toHaveBeenCalled();
    act(() => { confirm(); });
    expect(submit).toHaveBeenCalledTimes(1);
  });

  it('lists project/global rows with scope, override/shadow badges, previews, preserved fields and counts', () => {
    renderPanel({
      overview: overview([
        skill({
          overrides_global: true,
          extra_fields: ['license', 'allowed-tools', 'metadata'],
        }),
        skill({
          name: 'release-notes',
          scope: 'global',
          description: null,
          body: 'Global instructions body.',
          path: '/home/tester/.config/opencode-rs/skills/release-notes/SKILL.md',
          shadowed: true,
        }),
        skill({
          id: 'standup',
          name: 'Daily Standup',
          description: 'Summarize the standup.',
          body: 'Summarize today.',
          path: '/work/.opencode/skills/standup/SKILL.md',
        }),
      ]),
    });

    const rows = Array.from(container.querySelectorAll<HTMLLIElement>('li.commands-row'));
    expect(rows).toHaveLength(3);
    expect(rows.map((row) => `${row.dataset.skillScope}:${row.dataset.skillId}`)).toEqual([
      'project:release-notes',
      'global:release-notes',
      'project:standup',
    ]);

    // Counts: 3 files · 2 active (effective) · 2 project · 1 global.
    const toolbar = container.querySelector('.commands-toolbar')?.textContent ?? '';
    expect(toolbar).toContain('3 files');
    expect(toolbar).toContain('2 active');
    expect(toolbar).toContain('2 project');
    expect(toolbar).toContain('1 global');
    expect(toolbar).toContain('@Skills live');

    const projectRow = rows[0] as HTMLLIElement;
    expect(projectRow.textContent).toContain('@release-notes');
    expect(projectRow.textContent).toContain('Release Notes');
    expect(projectRow.textContent).toContain('Project');
    expect(projectRow.textContent).toContain('Overrides global');
    expect(projectRow.textContent).toContain('Preserves: license, allowed-tools, metadata');
    expect(projectRow.textContent).toContain(
      'Write user-facing release notes from the pending diff.',
    );
    expect(projectRow.textContent).toContain('# Release notes workflow 1. Group changes');
    expect(projectRow.textContent).toContain('/work/.opencode/skills/release-notes/SKILL.md');
    expect(projectRow.textContent).toContain('bytes');

    const globalRow = rows[1] as HTMLLIElement;
    expect(globalRow.textContent).toContain('Global');
    expect(globalRow.textContent).toContain('Shadowed by project');
    expect(globalRow.textContent).toContain('No description yet — edit to add one.');
    expect(globalRow.textContent).toContain('Global instructions body.');
    expect(globalRow.textContent).not.toContain('Overrides global');

    const standupRow = rows[2] as HTMLLIElement;
    expect(standupRow.textContent).toContain('@standup');
    expect(standupRow.textContent).toContain('Daily Standup');
    expect(standupRow.textContent).not.toContain('Preserves:');

    // Edit/Delete actions exist for every row and are labelled with scope.
    const editButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-edit'),
    );
    const deleteButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-delete'),
    );
    expect(editButtons).toHaveLength(3);
    expect(deleteButtons).toHaveLength(3);
    expect(editButtons[0]?.getAttribute('aria-label')).toBe('Edit @release-notes (Project)');
    expect(deleteButtons[1]?.getAttribute('aria-label')).toBe('Delete @release-notes (Global)');
    expect(editButtons.every((element) => !element.disabled)).toBe(true);
  });

  it('flags pre-existing reserved/invalid-id skills as non-editable but deletable', () => {
    renderPanel({
      overview: overview([
        skill({ id: 'skill', name: 'skill', path: '/work/.opencode/skills/skill/SKILL.md' }),
        skill({ id: 'Legacy Skill', name: 'Legacy Skill', path: '/work/.opencode/skills/Legacy Skill/SKILL.md' }),
      ]),
    });
    const rows = Array.from(container.querySelectorAll<HTMLLIElement>('li.commands-row'));
    expect(rows).toHaveLength(2);
    expect(rows[0]?.textContent).toContain('Reserved id');
    expect(rows[1]?.textContent).toContain('Invalid id');
    const editButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-edit'),
    );
    const deleteButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-delete'),
    );
    expect(editButtons.every((element) => element.disabled)).toBe(true);
    expect(editButtons[0]?.title).toContain('reserved skill id');
    expect(editButtons[1]?.title).toContain('not a valid skill id');
    expect(deleteButtons.every((element) => !element.disabled)).toBe(true);
  });

  it('shows the empty state (Create reusable instructions for a skill. / Add a skill…), notices, loading and error/retry states', () => {
    const { onRetry } = renderPanel();
    expect(container.textContent).toContain('No custom skills yet');
    expect(container.textContent).toContain('Create reusable instructions for a skill.');
    const add = button(container, 'Add a skill…');
    expect(add).not.toBeNull();
    act(() => add?.click());
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    expect(container.querySelector('#skill-dialog-title')?.textContent).toContain('New skill');
    act(() => button(container, 'Cancel')?.click());
    expect(container.querySelector('[role="dialog"]')).toBeNull();

    // Notices warn about skipped malformed/symlinked skills while rows stay usable.
    act(() => {
      root.render(
        createElement(SkillsPanel, {
          phase: 'ready',
          locked: false,
          overview: overview(
            [skill()],
            ['skipped skill `broken` at `/work/.opencode/skills/broken/SKILL.md`: unterminated frontmatter'],
          ),
          loading: false,
          error: null,
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    const notices = container.querySelector('.commands-notices');
    expect(notices?.textContent).toContain('Some skill files were skipped');
    expect(notices?.textContent).toContain('broken');
    expect(container.querySelectorAll('li.commands-row')).toHaveLength(1);

    // Loading state.
    act(() => {
      root.render(
        createElement(SkillsPanel, {
          phase: 'ready',
          locked: false,
          overview: null,
          loading: true,
          error: null,
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect(container.querySelector('[role="status"]')?.textContent).toContain('Loading custom skills');
    expect(container.textContent).not.toContain('No custom skills yet');

    // Error state with retry (overview unavailable).
    act(() => {
      root.render(
        createElement(SkillsPanel, {
          phase: 'ready',
          locked: false,
          overview: null,
          loading: false,
          error: 'boom',
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect(container.querySelector('[role="alert"]')?.textContent).toContain(
      'Could not load custom skills: boom',
    );
    act(() => button(container, 'Retry')?.click());
    expect(onRetry).toHaveBeenCalledTimes(1);

    // Refresh error keeps the last good list and shows a retry row.
    act(() => {
      root.render(
        createElement(SkillsPanel, {
          phase: 'ready',
          locked: false,
          overview: overview([skill()]),
          loading: false,
          error: 'stale refresh failed',
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect(container.textContent).toContain('Could not refresh custom skills: stale refresh failed');
    expect(container.querySelectorAll('li.commands-row')).toHaveLength(1);

    // Not-ready phase: no fake controls, just the setup hint.
    act(() => {
      root.render(
        createElement(SkillsPanel, {
          phase: 'setup',
          locked: false,
          overview: null,
          loading: false,
          error: null,
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect(container.textContent).toContain('Finish setup to manage custom skills.');
    expect(container.querySelector('button.commands-add')).toBeNull();
  });

  it('disables New/Edit/Delete while an app update is installing', () => {
    renderPanel({ locked: true, overview: overview([skill()]) });
    const add = button(container, 'New skill') as HTMLButtonElement;
    expect(add.disabled).toBe(true);
    expect(
      (container.querySelector('button.commands-edit') as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(
      (container.querySelector('button.commands-delete') as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(container.textContent).toContain('Update installing — locked.');
  });

  it('creates a skill: validates inline, shows counts, switches scope and saves with Cmd+Enter', async () => {
    const { onSave } = renderPanel();
    act(() => button(container, 'New skill')?.click());
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(dialog.getAttribute('aria-modal')).toBe('true');
    expect(container.querySelector('#skill-dialog-title')?.textContent).toBe('New skill');
    // Initial focus is the id field; Project is default; target path is shown.
    expect(document.activeElement).toBe(input(container, 'skill-id'));
    expect(input(container, 'skill-description').disabled).toBe(false);
    expect(
      (container.querySelector('input[name="skill-scope"][value="project"]') as HTMLInputElement)
        .checked,
    ).toBe(true);
    expect(container.querySelector('#skill-target-note')?.textContent).toContain(
      '.opencode/skills/<id>/SKILL.md',
    );

    // Empty submit: inline field errors, no host call.
    const form = container.querySelector('form.commands-form') as HTMLFormElement;
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    const alerts = Array.from(container.querySelectorAll('[role="alert"]')).map(
      (element) => element.textContent ?? '',
    );
    expect(alerts.join(' | ')).toContain('Enter a skill id.');
    expect(alerts.join(' | ')).toContain('Enter a short description');
    expect(alerts.join(' | ')).toContain('Enter the instructions');
    expect(form.querySelector('#skill-id')?.getAttribute('aria-invalid')).toBe('true');
    expect(form.querySelector('#skill-description')?.getAttribute('aria-invalid')).toBe('true');
    expect(form.querySelector('#skill-body')?.getAttribute('aria-invalid')).toBe('true');
    expect(onSave).not.toHaveBeenCalled();

    // Reserved id is an inline error on the next submit too.
    await act(async () => {
      setFieldValue(input(container, 'skill-id'), 'skill', 5);
      setFieldValue(input(container, 'skill-description'), 'Shadow the machinery', 21);
      setFieldValue(textarea(container, 'skill-body'), 'Body', 4);
    });
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('#skill-id-error')?.textContent).toContain('reserved skill id');
    expect(container.querySelector('#skill-description-error')).toBeNull();
    expect(container.querySelector('#skill-body-error')).toBeNull();
    expect(onSave).not.toHaveBeenCalled();

    // Fill a valid skill and switch the scope to Global.
    await act(async () => {
      setFieldValue(input(container, 'skill-id'), 'release-notes', 13);
      setFieldValue(input(container, 'skill-name'), 'Release Notes', 13);
      setFieldValue(
        input(container, 'skill-description'),
        'Write release notes',
        'Write release notes'.length,
      );
      setFieldValue(
        textarea(container, 'skill-body'),
        'Group changes by user impact: @release-notes',
        'Group changes by user impact: @release-notes'.length,
      );
      (container.querySelector('input[name="skill-scope"][value="global"]') as HTMLInputElement).click();
    });
    expect(
      (container.querySelector('input[name="skill-scope"][value="global"]') as HTMLInputElement)
        .checked,
    ).toBe(true);
    expect(container.querySelector('#skill-target-note')?.textContent).toContain(
      'skills/release-notes/SKILL.md',
    );
    // Character/byte counters reflect the current input.
    expect(container.textContent).toContain('13/32');
    expect(container.textContent).toContain('13/120');
    expect(container.textContent).toContain('19/240');
    expect(container.textContent).toContain('44/32768 bytes');
    expect(container.textContent).toContain('The model loads these instructions when it uses the skill.');

    // Cmd+Enter triggers the form submit (Enter alone in a textarea stays a newline).
    await act(async () => {
      form.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', metaKey: true, bubbles: true, cancelable: true }),
      );
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledWith({
      id: 'release-notes',
      name: 'Release Notes',
      description: 'Write release notes',
      body: 'Group changes by user impact: @release-notes',
      scope: 'global',
    });
    // Success closes the dialog (the parent unmounts it after the handler resolves).
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  it('keeps a host save error inline, supports Esc and Ctrl+Enter, and traps focus', async () => {
    const onSave = vi.fn(async (_input: CustomSkillInput) => 'Refusing to overwrite: it is a symlink.');
    renderPanel({ onSave });
    act(() => button(container, 'New skill')?.click());
    const form = container.querySelector('form.commands-form') as HTMLFormElement;
    await act(async () => {
      setFieldValue(input(container, 'skill-id'), 'release-notes', 13);
      setFieldValue(input(container, 'skill-description'), 'Write release notes', 19);
      setFieldValue(textarea(container, 'skill-body'), 'Do the thing.', 13);
    });
    await act(async () => {
      form.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true, cancelable: true }),
      );
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.commands-form-error')?.textContent).toContain(
      'Refusing to overwrite: it is a symlink.',
    );
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    // The form stays editable for a retry.
    expect(input(container, 'skill-id').disabled).toBe(false);

    // Focus trap: Shift+Tab from the first focusable wraps to the last; Tab from
    // the last wraps back to the first.
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    const closeButton = dialog.querySelector<HTMLButtonElement>(
      'button.commands-dialog-close',
    ) as HTMLButtonElement;
    closeButton.focus();
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true }),
      );
    });
    const saveButton = dialog.querySelector<HTMLButtonElement>(
      'button.commands-save',
    ) as HTMLButtonElement;
    expect(document.activeElement).toBe(saveButton);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    });
    expect(document.activeElement).toBe(closeButton);

    // Escape closes the untouched dialog.
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  it('edits a skill with id/scope locked, preserved-frontmatter note and prefilled values', async () => {
    const { onSave } = renderPanel({
      overview: overview([
        skill({ overrides_global: true, extra_fields: ['license', 'allowed-tools', 'metadata'] }),
      ]),
    });
    act(() => (container.querySelector('button.commands-edit') as HTMLButtonElement).click());
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(container.querySelector('#skill-dialog-title')?.textContent).toBe(
      'Edit skill release-notes',
    );
    expect(input(container, 'skill-id').value).toBe('release-notes');
    expect(input(container, 'skill-id').disabled).toBe(true);
    expect(input(container, 'skill-name').value).toBe('Release Notes');
    expect(input(container, 'skill-description').value).toBe(
      'Write user-facing release notes from the pending diff.',
    );
    expect(textarea(container, 'skill-body').value).toBe(
      '# Release notes workflow\n\n1. Group changes by user impact.\n2. Keep it short.',
    );
    expect(
      (container.querySelector('input[name="skill-scope"][value="project"]') as HTMLInputElement)
        .disabled,
    ).toBe(true);
    expect(
      (container.querySelector('input[name="skill-scope"][value="global"]') as HTMLInputElement)
        .disabled,
    ).toBe(true);
    // Initial focus is the description for an edit.
    expect(document.activeElement).toBe(input(container, 'skill-description'));
    // Preserved frontmatter + exact file path are disclosed honestly.
    const note = container.querySelector('#skill-extra-note')?.textContent ?? '';
    expect(note).toContain('Preserved frontmatter');
    expect(note).toContain('license, allowed-tools, metadata');
    expect(container.querySelector('.commands-file-note')?.textContent).toContain(
      '/work/.opencode/skills/release-notes/SKILL.md',
    );

    await act(async () => {
      setFieldValue(input(container, 'skill-name'), '', 0);
      setFieldValue(input(container, 'skill-description'), 'Edited description', 17);
      setFieldValue(textarea(container, 'skill-body'), 'Edited instructions.', 20);
    });
    await act(async () => {
      button(container, 'Save changes')?.click();
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledWith({
      id: 'release-notes',
      name: null,
      description: 'Edited description',
      body: 'Edited instructions.',
      scope: 'project',
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  it('deletes a skill only after confirmation, focuses Cancel and keeps inline errors open', async () => {
    const onDelete = vi.fn(async (_id: string, _scope: 'project' | 'global') => null as string | null);
    renderPanel({
      onDelete,
      overview: overview([
        skill({ overrides_global: true }),
        skill({
          name: 'release-notes',
          scope: 'global',
          shadowed: true,
          path: '/home/tester/.config/opencode-rs/skills/release-notes/SKILL.md',
        }),
        skill({
          id: 'standup',
          name: 'Daily Standup',
          body: 'Summarize today.',
          path: '/work/.opencode/skills/standup/SKILL.md',
        }),
      ]),
    });
    const deleteButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-delete'),
    );
    // Delete the shadowed global row.
    act(() => deleteButtons[1]?.click());
    const dialog = container.querySelector('[role="alertdialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(container.querySelector('#skill-delete-title')?.textContent).toBe(
      'Delete skill “@release-notes”?',
    );
    expect(dialog.textContent).toContain('Removes the global SKILL.md at');
    expect(dialog.textContent).toContain(
      '/home/tester/.config/opencode-rs/skills/release-notes/SKILL.md',
    );
    expect(dialog.textContent).toContain('Other files in the skill folder');
    expect(dialog.textContent).toContain('shadowed by a project @release-notes skill');
    expect(dialog.textContent).toContain('This cannot be undone.');
    expect(document.activeElement).toBe(button(dialog, 'Cancel'));
    expect(onDelete).not.toHaveBeenCalled();

    // Host error keeps the dialog open with the message inline.
    onDelete.mockResolvedValueOnce('could not delete skill `release-notes`: permission denied');
    await act(async () => {
      button(dialog, 'Delete skill')?.click();
    });
    expect(onDelete).toHaveBeenCalledWith('release-notes', 'global');
    expect(container.querySelector('.delete-inline-error')?.textContent).toContain(
      'permission denied',
    );
    expect(container.querySelector('[role="alertdialog"]')).not.toBeNull();

    // Retry succeeds and closes; the parent re-renders with the updated overview.
    await act(async () => {
      button(dialog, 'Delete skill')?.click();
    });
    expect(onDelete).toHaveBeenCalledTimes(2);
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();

    // Project row delete footnote names the un-shadowed global skill.
    act(() =>
      (container.querySelectorAll('button.commands-delete')[0] as HTMLButtonElement).click(),
    );
    const projectDialog = container.querySelector('[role="alertdialog"]') as HTMLElement;
    expect(projectDialog.textContent).toContain('Removes the project SKILL.md at');
    expect(projectDialog.textContent).toContain(
      'The global @release-notes skill (if any) becomes active again.',
    );
    // Escape cancels the confirm without calling the host.
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(onDelete).toHaveBeenCalledTimes(2);
  });
});
