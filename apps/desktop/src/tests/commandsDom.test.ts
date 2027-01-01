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
import { COMMAND_MODEL_MAX_CHARS, commandModelFormatError } from '../lib/commands';
import type {
  CustomAgentSetting,
  CustomCommandInput,
  CustomCommandSetting,
  ModelDto,
  SettingsOverview,
} from '../contract';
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

function overview(
  commands: CustomCommandSetting[],
  notices: string[] = [],
  customAgents: CustomAgentSetting[] = [],
): SettingsOverview {
  return {
    config_path: '/home/tester/.config/opencode-rs/config.toml',
    title_model: null,
    auto_resume: true,
    subagent_model: null,
    general_model: null,
    custom_agents: customAgents,
    custom_agent_notices: [],
    custom_agent_rows: [],
    custom_commands: commands,
    custom_command_notices: notices,
    custom_skill_rows: [],
    custom_skill_notices: [],
    websearch_provider: 'auto',
    tavily_key_set: false,
    exa_key_set: false,
    permissions: [],
    mcp_servers: [],
  };
}

function model(id: string, provider = 'muse'): ModelDto {
  return {
    id,
    provider,
    context_window: 200_000,
    max_output: 16_384,
    supports_thinking: false,
    supports_caching: false,
    reasoning_variants: [],
    input_cost_per_mtok: 0,
    output_cost_per_mtok: 0,
  };
}

function agentSetting(overrides: Partial<CustomAgentSetting> = {}): CustomAgentSetting {
  return {
    name: 'coach',
    description: 'Coach agent',
    scope: 'project',
    mode: 'primary',
    model: null,
    tools: 'All tools',
    ...overrides,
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

  it('keeps the command draft open when Ctrl+Enter confirms an IME candidate', () => {
    renderPanel();
    act(() => button(container, 'New command')?.click());
    const field = textarea(container, 'command-template');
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

  it('lists project/global rows with scope badges, shadowing, previews, preserved fields and counts', () => {
    renderPanel({
      overview: overview([
        command({ overrides_global: true, extra_fields: ['color'] }),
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
    expect(projectRow.textContent).toContain('Preserves: color');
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
      agent: null,
      model: null,
      subtask: false,
      body: 'Review this carefully: $ARGUMENTS',
      scope: 'global',
    });
    // Success closes the dialog (the parent unmounts it after the handler resolves).
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  it('reveals the command template on reverse Tab without shifting focus or selection', () => {
    const { onSave } = renderPanel();
    act(() => button(container, 'New command')!.click());
    const dialog = container.querySelector<HTMLElement>('.commands-editor')!;
    const actions = dialog.querySelector<HTMLElement>('.commands-dialog-actions')!;
    const template = textarea(container, 'command-template');
    Object.defineProperty(dialog, 'offsetHeight', { value: 400 });
    dialog.getBoundingClientRect = () => new DOMRect(0, 40, 800, 480);
    actions.getBoundingClientRect = () => new DOMRect(0, 460, 800, 60);
    template.getBoundingClientRect = () => new DOMRect(0, -70.4, 760, 200);
    template.closest('label')!.getBoundingClientRect = () => new DOMRect(0, -120, 760, 600);
    act(() => setFieldValue(template, 'Unsent command', 6));
    template.setSelectionRange(1, 8, 'backward');
    const cancel = actions.querySelector('button')!;
    dialog.scrollTop = 240;
    cancel.focus();
    expect(dialog.scrollTop).toBe(240);
    act(() => {
      cancel.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true, shiftKey: true }));
    });
    expect(document.activeElement).toBe(template);
    expect(dialog.scrollTop).toBeCloseTo(140);
    expect([template.value, template.selectionStart, template.selectionEnd, template.selectionDirection])
      .toEqual(['Unsent command', 1, 8, 'backward']);
    expect(onSave).not.toHaveBeenCalled();
  });

  it('keeps only the selected scope between the command template and subtask control', () => {
    const { onSave } = renderPanel();
    act(() => button(container, 'New command')!.click());
    const back = () => act(() => {
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true }));
    });
    const template = textarea(container, 'command-template');
    template.focus();
    back();
    expect(document.activeElement).toBe(container.querySelector('input[name=command-scope]:checked'));
    const global = container.querySelector<HTMLInputElement>('input[name=command-scope][value=global]')!;
    act(() => global.click());
    template.focus();
    back();
    expect(document.activeElement).toBe(global);
    back();
    expect(document.activeElement).toBe(input(container, 'command-subtask'));
    expect(onSave).not.toHaveBeenCalled();
  });

  it('preserves an unsubmitted template during composition and repeated Escape', () => {
    const { onSave } = renderPanel();
    act(() => button(container, 'New command')!.click());
    const template = textarea(container, 'command-template');
    template.focus();
    act(() => setFieldValue(template, 'First line\nSecond line', 5));
    template.setSelectionRange(3, 12, 'backward');
    for (const init of [{ keyCode: 229 }, { isComposing: true }, { repeat: true }, { shiftKey: true }]) {
      act(() => { template.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', ...init, cancelable: true, bubbles: true })); });
    }
    expect(document.activeElement).toBe(template);
    expect([template.value, template.selectionStart, template.selectionEnd, template.selectionDirection])
      .toEqual(['First line\nSecond line', 3, 12, 'backward']);
    expect(onSave).not.toHaveBeenCalled();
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
      agent: null,
      model: null,
      subtask: false,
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

// ---------------------------------------------------------------------------
// T91 — command execution fields (Agent / Model / Run as subtask)
// ---------------------------------------------------------------------------

function selectField(scope: ParentNode, id: string): HTMLSelectElement {
  const element = scope.querySelector<HTMLSelectElement>(`#${id}`);
  expect(element, `#${id} should exist`).not.toBeNull();
  return element as HTMLSelectElement;
}

function choose(select: HTMLSelectElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set;
  setter?.call(select, value);
  select.dispatchEvent(new Event('change', { bubbles: true }));
}

function optionValues(select: HTMLSelectElement): string[] {
  return Array.from(select.options).map((option) => option.value);
}

describe('CommandsPanel — command execution fields (T91)', () => {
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

  const models = [model('muse-ember-1.1', 'muse'), model('test-model', 'anthropic')];
  const agents = [agentSetting({ name: 'coach' }), agentSetting({ name: 'helper', mode: 'subagent' })];

  function renderPanel(overrides: Partial<ComponentProps<typeof CommandsPanel>> = {}) {
    const onSave = vi.fn(async (_input: CustomCommandInput) => null as string | null);
    const onDelete = vi.fn(async (_name: string, _scope: 'project' | 'global') => null as string | null);
    const props: ComponentProps<typeof CommandsPanel> = {
      phase: 'ready',
      locked: false,
      overview: overview([], [], agents),
      models,
      loading: false,
      error: null,
      onRetry: vi.fn(),
      onSave,
      onDelete,
      ...overrides,
    };
    act(() => {
      root.render(createElement(CommandsPanel, props));
    });
    return { onSave, onDelete, props };
  }

  async function fillRequired() {
    await act(async () => {
      setFieldValue(input(container, 'command-name'), 't91cmd', 6);
      setFieldValue(input(container, 'command-description'), 'Run with overrides', 19);
      setFieldValue(textarea(container, 'command-template'), 'Review $ARGUMENTS', 18);
    });
  }

  it('shows agent/model/subtask badges and flags stale values as invalid', () => {
    renderPanel({
      overview: overview(
        [
          command({
            name: 'review2',
            agent: 'coach',
            model: 'muse-ember-1.1',
            subtask: true,
            extra_fields: ['color'],
          }),
          command({ name: 'stale', agent: 'ghost', model: 'ghost-model', subtask: false }),
          command({ name: 'subonly', agent: 'helper', subtask: false }),
        ],
        [],
        agents,
      ),
    });
    const rows = Array.from(container.querySelectorAll<HTMLLIElement>('li.commands-row'));
    const valid = rows.find((row) => row.dataset.commandName === 'review2') as HTMLLIElement;
    expect(valid.textContent).toContain('agent: coach');
    expect(valid.textContent).toContain('model: muse-ember-1.1');
    expect(valid.textContent).toContain('subtask');
    expect(valid.textContent).toContain('Preserves: color');
    expect(valid.textContent).not.toContain('Preserves: agent');
    expect(valid.textContent).not.toContain('Invalid agent');
    expect(valid.textContent).not.toContain('Invalid model');

    const stale = rows.find((row) => row.dataset.commandName === 'stale') as HTMLLIElement;
    expect(stale.textContent).toContain('agent: ghost');
    expect(stale.textContent).toContain('model: ghost-model');
    expect(stale.textContent).toContain('Invalid agent');
    expect(stale.textContent).toContain('Invalid model');
    expect(
      Array.from(stale.querySelectorAll('[title]'))
        .map((element) => element.getAttribute('title') ?? '')
        .join(' | '),
    ).toContain('not loaded');

    // A subagent-only custom agent without Run as subtask is invalid.
    const subonly = rows.find((row) => row.dataset.commandName === 'subonly') as HTMLLIElement;
    expect(subonly.textContent).toContain('agent: helper');
    expect(subonly.textContent).toContain('Invalid agent');
    expect(
      Array.from(subonly.querySelectorAll('[title]'))
        .map((element) => element.getAttribute('title') ?? '')
        .join(' | '),
    ).toContain('subagent-only');
  });

  it('uses exact catalog release routes once and disables only choices rejected by the command validator', async () => {
    const release = { name: 'Lumen 5', released: '2026-04-03' };
    const route = 'r'.repeat(COMMAND_MODEL_MAX_CHARS);
    const { onSave } = renderPanel({ models: [
      { ...models[0], id: route, release },
      { ...models[0], id: route + 'z', release },
      { ...models[1], id: route, release: { ...release, name: 'Shadow' } },
      { ...models[1], id: '~vendor/family:free', release },
    ] });
    await act(async () => { button(container, 'New command')?.click(); });
    await fillRequired();
    const field = selectField(container, 'command-model');
    expect(optionValues(field)).toEqual(['', route, route + 'z', '~vendor/family:free']);
    expect(field.textContent).not.toContain('Shadow');
    expect(field.options[1].textContent).toBe(release.name + ' · ' + route);
    expect(field.options[1].disabled).toBe(false);
    expect(field.options[2].disabled).toBe(true);
    expect(field.options[2].title).toBe(commandModelFormatError(route + 'z'));
    expect(field.options[2].textContent).toContain(commandModelFormatError(route + 'z'));
    await act(async () => choose(field, '~vendor/family:free'));
    expect(field.title).toBe('~vendor/family:free');
    expect(container.querySelector('#command-model-help')?.textContent).toContain('Lumen 5 · ~vendor/family:free');
    await act(async () => {
      container.querySelector('form.commands-form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(onSave).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ model: '~vendor/family:free' }));
  });

  const reasoning: ModelDto = {
    ...models[1],
    reasoning_variants: [
      { id: 'default', label: 'Default' }, { id: 'medium', label: 'Medium' },
      { id: 'xhigh', label: 'XHigh' }, { id: 'persistent', label: 'Persistent' },
    ],
  };

  it('chooses a command-only effort and distinguishes provider default from inheritance', async () => {
    const { onSave } = renderPanel({ models: [models[0], reasoning] });
    await act(async () => { button(container, 'New command')?.click(); });
    await fillRequired();
    const field = selectField(container, 'command-model');
    expect(container.querySelector('#command-effort')).toBeNull();
    await act(async () => choose(field, 'test-model'));
    const effort = selectField(container, 'command-effort');
    expect(optionValues(effort)).toEqual([
      'test-model', 'test-model#default', 'test-model#medium', 'test-model#xhigh',
    ]);
    await act(async () => choose(effort, 'test-model#medium'));
    expect(field.value).toBe('test-model');
    expect(field.title).toBe('test-model#medium');
    expect(container.querySelector('#command-model-help')?.textContent).toContain('Medium');
    await act(async () => choose(field, models[0].id));
    expect(container.querySelector('#command-effort')).toBeNull();
    await act(async () => choose(field, 'test-model'));
    const reset = selectField(container, 'command-effort');
    expect(reset.value).toBe('test-model');
    await act(async () => choose(reset, 'test-model#default'));
    await act(async () => {
      container.querySelector('form.commands-form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(onSave).toHaveBeenCalledWith(expect.objectContaining({ model: 'test-model#default' }));
  });

  it('retains provider-qualified spelling and alias effort when editing a command', async () => {
    const route = 'anthropic/test-model#X_HIGH';
    const { onSave } = renderPanel({
      models: [reasoning],
      overview: overview([command({ name: 'inspect', model: route, subtask: true })], [], agents),
    });
    await act(async () => { button(container, 'Edit')?.click(); });
    expect(selectField(container, 'command-model').value).toBe('test-model');
    const effort = selectField(container, 'command-effort');
    expect(effort.value).toBe(route);
    expect(optionValues(effort)).toContain('anthropic/test-model#medium');
    await act(async () => { button(container, 'Save changes')?.click(); });
    expect(onSave).toHaveBeenCalledWith(expect.objectContaining({ model: route, subtask: true }));
  });

  it('creates a command with Agent, provider-grouped Model and save payload; subtask toggles agent options', async () => {
    const { onSave } = renderPanel();
    await act(async () => {
      button(container, 'New command')?.click();
    });
    await fillRequired();

    const agentSelect = selectField(container, 'command-agent');
    const modelSelect = selectField(container, 'command-model');
    // Default + Build + Plan + loaded primary agents; subagent-only excluded.
    expect(optionValues(agentSelect)).toEqual(['', 'build', 'plan', 'coach']);
    expect(container.textContent).toContain('Run this command with a specific agent.');
    // Session model + grouped catalog models.
    expect(optionValues(modelSelect)).toEqual(['', 'muse-ember-1.1', 'test-model']);
    const groups = Array.from(modelSelect.querySelectorAll('optgroup')).map(
      (group) => group.getAttribute('label'),
    );
    expect(groups).toEqual(['Muse', 'Anthropic']);
    expect(modelSelect.options[0]?.textContent).toContain('Session model');

    await act(async () => {
      choose(agentSelect, 'coach');
      choose(modelSelect, 'muse-ember-1.1');
    });
    const form = container.querySelector('form.commands-form') as HTMLFormElement;
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledWith({
      name: 't91cmd',
      description: 'Run with overrides',
      argument_hint: null,
      agent: 'coach',
      model: 'muse-ember-1.1',
      subtask: false,
      body: 'Review $ARGUMENTS',
      scope: 'project',
    });

    // New dialog: checking Run as subtask swaps Plan for Explore/General and
    // exposes subagent-only custom agents; saving carries agent + subtask.
    await act(async () => {
      button(container, 'New command')?.click();
    });
    await fillRequired();
    await act(async () => {
      input(container, 'command-subtask').click();
    });
    const subtaskAgent = selectField(container, 'command-agent');
    expect(optionValues(subtaskAgent)).toEqual(['', 'build', 'explore', 'general', 'coach', 'helper']);
    await act(async () => {
      choose(subtaskAgent, 'explore');
    });
    const subtaskForm = container.querySelector('form.commands-form') as HTMLFormElement;
    await act(async () => {
      subtaskForm.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(onSave).toHaveBeenLastCalledWith({
      name: 't91cmd',
      description: 'Run with overrides',
      argument_hint: null,
      agent: 'explore',
      model: null,
      subtask: true,
      body: 'Review $ARGUMENTS',
      scope: 'project',
    });
  });

  it('prefills the execution fields on edit, keeps unknown preserve notes and validates stale values', async () => {
    const { onSave } = renderPanel({
      overview: overview(
        [
          command({
            name: 'review2',
            agent: 'coach',
            model: 'muse-ember-1.1',
            subtask: true,
            extra_fields: ['color'],
          }),
        ],
        [],
        agents,
      ),
    });
    await act(async () => {
      button(container, 'Edit')?.click();
    });
    expect(selectField(container, 'command-agent').value).toBe('coach');
    expect(selectField(container, 'command-model').value).toBe('muse-ember-1.1');
    expect(input(container, 'command-subtask').checked).toBe(true);
    const extraNote = container.querySelector('#command-extra-note')?.textContent ?? '';
    expect(extraNote).toContain('Preserved frontmatter');
    expect(extraNote).toContain('color');
    expect(extraNote).not.toContain('agent');
    expect(extraNote).not.toContain('model');
    expect(extraNote).not.toContain('subtask');
    // Saving unchanged keeps every execution field (and only the unknown key
    // stays preserved).
    await act(async () => {
      button(container, 'Save changes')?.click();
    });
    expect(onSave).toHaveBeenCalledWith({
      name: 'review2',
      description: 'Review with the team checklist',
      argument_hint: '<focus>',
      agent: 'coach',
      model: 'muse-ember-1.1',
      subtask: true,
      body: 'Review the diff carefully: $ARGUMENTS',
      scope: 'project',
    });
  });

  it('blocks saving stale agent/model and plan+subtask inline; clearing fixes the save', async () => {
    const { onSave } = renderPanel({
      overview: overview(
        [command({ name: 'stale', agent: 'ghost', model: 'ghost-model', subtask: false })],
        [],
        agents,
      ),
    });
    await act(async () => {
      button(container, 'Edit')?.click();
    });
    const agentSelect = selectField(container, 'command-agent');
    const modelSelect = selectField(container, 'command-model');
    expect(agentSelect.value).toBe('ghost');
    expect(modelSelect.value).toBe('ghost-model');
    expect(container.textContent).toContain('not available in the current configuration');
    expect(container.textContent).toContain('not in the current catalog');
    await act(async () => {
      button(container, 'Save changes')?.click();
    });
    expect(onSave).not.toHaveBeenCalled();
    expect(container.querySelector('#command-agent-error')?.textContent).toContain('not loaded');
    expect(container.querySelector('#command-model-error')?.textContent).toContain('not in the current catalog');

    // Plan + subtask is rejected inline.
    await act(async () => {
      choose(modelSelect, '');
      choose(agentSelect, 'plan');
      input(container, 'command-subtask').click();
    });
    await act(async () => {
      button(container, 'Save changes')?.click();
    });
    expect(onSave).not.toHaveBeenCalled();
    expect(container.querySelector('#command-agent-error')?.textContent).toContain('cannot run as a subtask');
    expect(container.querySelector('#command-model-error')).toBeNull();

    // Unchecking subtask makes Plan valid again and saves the cleared model.
    await act(async () => {
      input(container, 'command-subtask').click();
      button(container, 'Save changes')?.click();
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledWith({
      name: 'stale',
      description: 'Review with the team checklist',
      argument_hint: '<focus>',
      agent: 'plan',
      model: null,
      subtask: false,
      body: 'Review the diff carefully: $ARGUMENTS',
      scope: 'project',
    });
  });
});
