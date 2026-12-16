// @vitest-environment jsdom
// T79 DOM tests: Settings → Commands list (project/global rows, shadowing,
// reserved-name warnings, notices, counts, empty/loading/error/retry) and the
// New/Edit/Delete dialogs (inline validation, server errors, Cmd/Ctrl+Enter
// save, initial focus, focus trap, Escape cancel, destructive confirm).
import { act, createElement } from 'react';
import type { ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CommandsPanel } from '../components/CommandsPanel';
import type { CustomCommandInput, CustomCommandSetting, SettingsOverview } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function command(overrides: Partial<CustomCommandSetting> = {}): CustomCommandSetting {
  return {
    name: 'review2',
    description: 'Review with the team checklist',
    argument_hint: '<focus>',
    template: 'Review the diff carefully: $ARGUMENTS',
    scope: 'project',
    path: '/work/.opencode/commands/review2.md',
    overrides_global: false,
    shadowed: false,
    extra_fields: [],
    ...overrides,
  };
}

function overview(commands: CustomCommandSetting[], notices: string[] = []): SettingsOverview {
  return {
    config_path: '/home/tester/.config/opencode-rs/config.toml',
    title_model: null,
    auto_resume: true,
    subagent_model: null,
    general_model: null,
    custom_agents: [],
    custom_agent_notices: [],
    custom_agent_rows: [],
    custom_commands: commands,
    custom_command_notices: notices,
    custom_skill_rows: [],
    custom_skill_notices: [],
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

describe('CommandsPanel — custom commands list (T79)', () => {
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

  function renderPanel(overrides: Partial<ComponentProps<typeof CommandsPanel>> = {}) {
    const onSave = vi.fn(async (_input: CustomCommandInput) => null as string | null);
    const onDelete = vi.fn(async (_name: string, _scope: 'project' | 'global') => null as string | null);
    const onRetry = vi.fn();
    const props: ComponentProps<typeof CommandsPanel> = {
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
      root.render(createElement(CommandsPanel, props));
    });
    return { onSave, onDelete, onRetry, props };
  }

  it('lists project/global rows with scope badges, shadowing, previews, preserved fields and counts', () => {
    renderPanel({
      overview: overview([
        command({ overrides_global: true, extra_fields: ['agent', 'model'] }),
        command({
          name: 'review2',
          scope: 'global',
          description: null,
          argument_hint: null,
          template: 'Global body: $ARGUMENTS',
          path: '/home/tester/.config/opencode-rs/commands/review2.md',
          shadowed: true,
        }),
        command({
          name: 'standup',
          description: 'Summarize the standup',
          argument_hint: null,
          template: 'Summarize today.',
          path: '/work/.opencode/commands/standup.md',
        }),
      ]),
    });

    const rows = Array.from(container.querySelectorAll<HTMLLIElement>('li.commands-row'));
    expect(rows).toHaveLength(3);
    expect(rows.map((row) => `${row.dataset.commandScope}:${row.dataset.commandName}`)).toEqual([
      'project:review2',
      'global:review2',
      'project:standup',
    ]);

    // Counts: 3 files · 2 active (effective) · 2 project · 1 global.
    const toolbar = container.querySelector('.commands-toolbar')?.textContent ?? '';
    expect(toolbar).toContain('3 files');
    expect(toolbar).toContain('2 active');
    expect(toolbar).toContain('2 project');
    expect(toolbar).toContain('1 global');

    const projectRow = rows[0] as HTMLLIElement;
    expect(projectRow.textContent).toContain('/review2');
    expect(projectRow.textContent).toContain('Project');
    expect(projectRow.textContent).toContain('Overrides global');
    expect(projectRow.textContent).toContain('Preserves: agent, model');
    expect(projectRow.textContent).toContain('Review with the team checklist');
    expect(projectRow.textContent).toContain('Review the diff carefully: $ARGUMENTS');
    expect(projectRow.textContent).toContain('hint <focus>');
    expect(projectRow.textContent).toContain('uses $ARGUMENTS');
    expect(projectRow.textContent).toContain('/work/.opencode/commands/review2.md');

    const globalRow = rows[1] as HTMLLIElement;
    expect(globalRow.textContent).toContain('Global');
    expect(globalRow.textContent).toContain('Shadowed by project');
    expect(globalRow.textContent).toContain('No description yet — edit to add one.');
    expect(globalRow.textContent).toContain('Global body: $ARGUMENTS');
    expect(globalRow.textContent).not.toContain('Overrides global');

    // Edit/Delete actions exist for every row and are labelled with scope.
    const editButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-edit'),
    );
    const deleteButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-delete'),
    );
    expect(editButtons).toHaveLength(3);
    expect(deleteButtons).toHaveLength(3);
    expect(editButtons[0]?.getAttribute('aria-label')).toBe('Edit /review2 (Project)');
    expect(deleteButtons[1]?.getAttribute('aria-label')).toBe('Delete /review2 (Global)');
    expect(editButtons.every((element) => !element.disabled)).toBe(true);
  });

  it('flags pre-existing reserved/invalid-name files as non-editable but deletable', () => {
    renderPanel({
      overview: overview([
        command({ name: 'review', path: '/work/.opencode/commands/review.md' }),
        command({ name: 'Bad Name', path: '/work/.opencode/commands/Bad Name.md' }),
      ]),
    });
    const rows = Array.from(container.querySelectorAll<HTMLLIElement>('li.commands-row'));
    expect(rows).toHaveLength(2);
    expect(rows[0]?.textContent).toContain('Built-in name');
    expect(rows[1]?.textContent).toContain('Invalid name');
    const editButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-edit'),
    );
    const deleteButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-delete'),
    );
    expect(editButtons.every((element) => element.disabled)).toBe(true);
    expect(editButtons[0]?.title).toContain('built-in command name');
    expect(editButtons[1]?.title).toContain('not a valid command name');
    expect(deleteButtons.every((element) => !element.disabled)).toBe(true);
  });

  it('shows the empty state hint and Add a command…, loader notices, loading and error/retry states', () => {
    const { onRetry } = renderPanel();
    expect(container.textContent).toContain('No custom commands yet');
    expect(container.textContent).toContain('/name');
    const add = button(container, 'Add a command…');
    expect(add).not.toBeNull();
    act(() => add?.click());
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    expect(container.querySelector('#command-dialog-title')?.textContent).toContain('New command');
    act(() => button(container, 'Cancel')?.click());
    expect(container.querySelector('[role="dialog"]')).toBeNull();

    // Notices warn about skipped malformed files while rows stay usable.
    act(() => {
      root.render(
        createElement(CommandsPanel, {
          phase: 'ready',
          locked: false,
          overview: overview([command()], ['skipped command `/broken` at `/work/.opencode/commands/broken.md`: unterminated frontmatter']),
          loading: false,
          error: null,
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    const notices = container.querySelector('.commands-notices');
    expect(notices?.textContent).toContain('Some command files were skipped');
    expect(notices?.textContent).toContain('/broken');
    expect(container.querySelectorAll('li.commands-row')).toHaveLength(1);

    // Loading state.
    act(() => {
      root.render(
        createElement(CommandsPanel, {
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
    expect(container.querySelector('[role="status"]')?.textContent).toContain('Loading custom commands');
    expect(container.textContent).not.toContain('No custom commands yet');

    // Error state with retry (overview unavailable).
    act(() => {
      root.render(
        createElement(CommandsPanel, {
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
      'Could not load custom commands: boom',
    );
    act(() => button(container, 'Retry')?.click());
    expect(onRetry).toHaveBeenCalledTimes(1);

    // Refresh error keeps the last good list and shows a retry row.
    act(() => {
      root.render(
        createElement(CommandsPanel, {
          phase: 'ready',
          locked: false,
          overview: overview([command()]),
          loading: false,
          error: 'stale refresh failed',
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect(container.textContent).toContain('Could not refresh custom commands: stale refresh failed');
    expect(container.querySelectorAll('li.commands-row')).toHaveLength(1);

    // Not-ready phase: no fake controls, just the setup hint.
    act(() => {
      root.render(
        createElement(CommandsPanel, {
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
    expect(container.textContent).toContain('Finish setup to manage custom slash commands.');
    expect(container.querySelector('button.commands-add')).toBeNull();
  });

  it('disables New/Edit/Delete while an app update is installing', () => {
    renderPanel({ locked: true, overview: overview([command()]) });
    const add = button(container, 'New command') as HTMLButtonElement;
    expect(add.disabled).toBe(true);
    expect(
      (container.querySelector('button.commands-edit') as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(
      (container.querySelector('button.commands-delete') as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(container.textContent).toContain('Update installing — locked.');
  });

  it('creates a command: validates inline, shows counts, switches scope and saves with Cmd+Enter', async () => {
    const { onSave } = renderPanel();
    act(() => button(container, 'New command')?.click());
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(dialog.getAttribute('aria-modal')).toBe('true');
    expect(container.querySelector('#command-dialog-title')?.textContent).toBe('New command');
    // Initial focus is the name field; name + description are enabled; Project is default.
    expect(document.activeElement).toBe(input(container, 'command-name'));
    expect(input(container, 'command-description').disabled).toBe(false);
    expect((container.querySelector('input[name="command-scope"][value="project"]') as HTMLInputElement).checked).toBe(true);

    // Empty submit: inline field errors, no host call.
    const form = container.querySelector('form.commands-form') as HTMLFormElement;
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    const alerts = Array.from(container.querySelectorAll('[role="alert"]')).map(
      (element) => element.textContent ?? '',
    );
    expect(alerts.join(' | ')).toContain('Enter a command name.');
    expect(alerts.join(' | ')).toContain('Enter a short description');
    expect(alerts.join(' | ')).toContain('Enter the prompt template');
    expect(form.querySelector('#command-name')?.getAttribute('aria-invalid')).toBe('true');
    expect(form.querySelector('#command-description')?.getAttribute('aria-invalid')).toBe('true');
    expect(form.querySelector('#command-template')?.getAttribute('aria-invalid')).toBe('true');
    expect(onSave).not.toHaveBeenCalled();

    // Reserved built-in name is an inline error on the next submit too.
    await act(async () => {
      setFieldValue(input(container, 'command-name'), 'review', 6);
      setFieldValue(input(container, 'command-description'), 'Shadow the built-in', 21);
      setFieldValue(textarea(container, 'command-template'), 'Body $ARGUMENTS', 14);
    });
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('#command-name-error')?.textContent).toContain('built-in command');
    expect(container.querySelector('#command-description-error')).toBeNull();
    expect(container.querySelector('#command-template-error')).toBeNull();
    expect(onSave).not.toHaveBeenCalled();

    // Fill a valid command and switch the scope to Global.
    await act(async () => {
      setFieldValue(input(container, 'command-name'), 'review2', 7);
      setFieldValue(input(container, 'command-hint'), '<focus>', 7);
      setFieldValue(
        textarea(container, 'command-template'),
        'Review this carefully: $ARGUMENTS',
        'Review this carefully: $ARGUMENTS'.length,
      );
      (container.querySelector('input[name="command-scope"][value="global"]') as HTMLInputElement).click();
    });
    expect((container.querySelector('input[name="command-scope"][value="global"]') as HTMLInputElement).checked).toBe(true);
    expect(container.querySelector('#command-hint')?.getAttribute('value')).toBe('<focus>');
    // Character/byte counters reflect the current input.
    expect(container.textContent).toContain('7/32');
    expect(container.textContent).toContain('19/200');
    expect(container.textContent).toContain('7/120');
    expect(container.textContent).toContain('33/16384 bytes');
    expect(container.textContent).toContain('Uses $ARGUMENTS / positional placeholders');

    // Cmd+Enter triggers the form submit (Enter alone in a textarea stays a newline).
    await act(async () => {
      form.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', metaKey: true, bubbles: true, cancelable: true }),
      );
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledWith({
      name: 'review2',
      description: 'Shadow the built-in',
      argument_hint: '<focus>',
      body: 'Review this carefully: $ARGUMENTS',
      scope: 'global',
    });
    // Success closes the dialog (the parent unmounts it after the handler resolves).
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  it('keeps a host save error inline, supports Esc and Ctrl+Enter, and traps focus', async () => {
    const onSave = vi.fn(async (_input: CustomCommandInput) => 'Refusing to overwrite: it is a symlink.');
    renderPanel({ onSave });
    act(() => button(container, 'New command')?.click());
    const form = container.querySelector('form.commands-form') as HTMLFormElement;
    await act(async () => {
      setFieldValue(input(container, 'command-name'), 'review2', 7);
      setFieldValue(input(container, 'command-description'), 'Review it', 9);
      setFieldValue(textarea(container, 'command-template'), 'Do it: $ARGUMENTS', 17);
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
    expect(input(container, 'command-name').disabled).toBe(false);

    // Focus trap: Shift+Tab from the first focusable wraps to the last; Tab from
    // the last wraps back to the first.
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    const closeButton = dialog.querySelector<HTMLButtonElement>('button.commands-dialog-close') as HTMLButtonElement;
    closeButton.focus();
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true }),
      );
    });
    const saveButton = dialog.querySelector<HTMLButtonElement>('button.commands-save') as HTMLButtonElement;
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

  it('edits a command with name/scope locked, preserved-frontmatter note and prefilled values', async () => {
    const { onSave } = renderPanel({
      overview: overview([
        command({ overrides_global: true, extra_fields: ['agent', 'model', 'subtask'] }),
      ]),
    });
    act(() => (container.querySelector('button.commands-edit') as HTMLButtonElement).click());
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(container.querySelector('#command-dialog-title')?.textContent).toBe('Edit /review2');
    expect(input(container, 'command-name').value).toBe('review2');
    expect(input(container, 'command-name').disabled).toBe(true);
    expect(input(container, 'command-description').value).toBe('Review with the team checklist');
    expect(input(container, 'command-hint').value).toBe('<focus>');
    expect(textarea(container, 'command-template').value).toBe('Review the diff carefully: $ARGUMENTS');
    expect((container.querySelector('input[name="command-scope"][value="project"]') as HTMLInputElement).disabled).toBe(true);
    expect((container.querySelector('input[name="command-scope"][value="global"]') as HTMLInputElement).disabled).toBe(true);
    // Initial focus is the description for an edit.
    expect(document.activeElement).toBe(input(container, 'command-description'));
    // Preserved frontmatter + exact file path are disclosed honestly.
    const note = container.querySelector('#command-extra-note')?.textContent ?? '';
    expect(note).toContain('Preserved frontmatter');
    expect(note).toContain('agent, model, subtask');
    expect(container.querySelector('.commands-file-note')?.textContent).toContain(
      '/work/.opencode/commands/review2.md',
    );

    await act(async () => {
      setFieldValue(input(container, 'command-description'), 'Edited description', 17);
      setFieldValue(
        textarea(container, 'command-template'),
        'Edited template: $ARGUMENTS',
        'Edited template: $ARGUMENTS'.length,
      );
    });
    await act(async () => {
      button(container, 'Save changes')?.click();
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledWith({
      name: 'review2',
      description: 'Edited description',
      argument_hint: '<focus>',
      body: 'Edited template: $ARGUMENTS',
      scope: 'project',
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  it('deletes a command only after confirmation, focuses Cancel and keeps inline errors open', async () => {
    const onDelete = vi.fn(async (_name: string, _scope: 'project' | 'global') => null as string | null);
    renderPanel({
      onDelete,
      overview: overview([
        command({ overrides_global: true }),
        command({
          name: 'review2',
          scope: 'global',
          shadowed: true,
          path: '/home/tester/.config/opencode-rs/commands/review2.md',
        }),
        command({ name: 'standup', template: 'Summarize today.' }),
      ]),
    });
    const deleteButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>('button.commands-delete'),
    );
    // Delete the shadowed global row.
    act(() => deleteButtons[1]?.click());
    const dialog = container.querySelector('[role="alertdialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(container.querySelector('#command-delete-title')?.textContent).toBe(
      'Delete command “/review2”?',
    );
    expect(dialog.textContent).toContain('global Markdown file');
    expect(dialog.textContent).toContain('/home/tester/.config/opencode-rs/commands/review2.md');
    expect(dialog.textContent).toContain('shadowed by a project /review2 command');
    expect(dialog.textContent).toContain('This cannot be undone.');
    expect(document.activeElement).toBe(button(dialog, 'Cancel'));
    expect(onDelete).not.toHaveBeenCalled();

    // Host error keeps the dialog open with the message inline.
    onDelete.mockResolvedValueOnce('could not delete command `/review2`: permission denied');
    await act(async () => {
      button(dialog, 'Delete command')?.click();
    });
    expect(onDelete).toHaveBeenCalledWith('review2', 'global');
    expect(container.querySelector('.delete-inline-error')?.textContent).toContain('permission denied');
    expect(container.querySelector('[role="alertdialog"]')).not.toBeNull();

    // Retry succeeds and closes; the parent re-renders with the updated overview.
    await act(async () => {
      button(dialog, 'Delete command')?.click();
    });
    expect(onDelete).toHaveBeenCalledTimes(2);
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();

    // Project row delete footnote names the un-shadowed global command.
    act(() => (container.querySelectorAll('button.commands-delete')[0] as HTMLButtonElement).click());
    const projectDialog = container.querySelector('[role="alertdialog"]') as HTMLElement;
    expect(projectDialog.textContent).toContain('project Markdown file');
    expect(projectDialog.textContent).toContain('The global /review2 command (if any) becomes active again.');
    // Escape cancels the confirm without calling the host.
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(onDelete).toHaveBeenCalledTimes(2);
  });
});
