// @vitest-environment jsdom
// T82 DOM tests: Settings → Agents list (project/global rows, shadowing,
// hidden/disabled rows, alias-folder read-only rows, reserved-name rows,
// notices, counts, empty/loading/error/retry/locked states) and the New/Edit/
// Delete dialogs (inline validation, host errors, mode/model/tools/temperature/
// steps/hidden controls, Cmd+Enter, focus trap, Escape, destructive confirm).
import { act, createElement } from 'react';
import type { ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AgentsPanel } from '../components/AgentsPanel';
import { getContextMenuRequest, openEditContextMenu } from '../components/ContextMenu';
import { AGENT_MODEL_MAX_CHARS, validateAgentModel } from '../lib/agents';
import type {
  CustomAgentInput,
  CustomAgentRow,
  ModelDto,
  SettingsOverview,
} from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { modelDisplayLabel } from '../lib/view';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MODELS: ModelDto[] = [
  {
    id: 'claude-sonnet-4-5',
    provider: 'anthropic',
    context_window: 200_000,
    max_output: 16_384,
    supports_thinking: true,
    supports_caching: true,
    reasoning_variants: [{ id: 'default', label: 'Default' }],
    input_cost_per_mtok: 3,
    output_cost_per_mtok: 15,
  },
  {
    id: 'gpt-5-mini',
    provider: 'openai',
    context_window: 128_000,
    max_output: 8_192,
    supports_thinking: false,
    supports_caching: false,
    reasoning_variants: [{ id: 'default', label: 'Default' }],
    input_cost_per_mtok: 0.2,
    output_cost_per_mtok: 0.8,
  },
];

function agent(overrides: Partial<CustomAgentRow> = {}): CustomAgentRow {
  return {
    name: 'coach',
    description: 'Coaches replies with a custom prompt',
    scope: 'project',
    mode: 'primary',
    model: null,
    tools: 'Only: read, glob, subagent',
    tools_mode: 'allow',
    tools_list: ['read', 'glob', 'subagent'],
    temperature: 0.3,
    steps: 9,
    prompt: 'COACH_PROMPT\nAlways end replies with COACH_MARKER.',
    path: '/work/.opencode/agents/coach.md',
    overrides_global: false,
    shadowed: false,
    alias: false,
    hidden: false,
    extra_fields: [],
    permissions: [],
    ...overrides,
  };
}

function overview(rows: CustomAgentRow[], notices: string[] = []): SettingsOverview {
  return {
    config_path: '/home/tester/.config/opencode-rs/config.toml',
    title_model: null,
    auto_resume: true,
    subagent_model: null,
    general_model: null,
    custom_agents: [],
    custom_agent_notices: notices,
    custom_agent_rows: rows,
    custom_commands: [],
    custom_command_notices: [],
    custom_skill_rows: [],
    custom_skill_notices: [],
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

function select(scope: ParentNode, id: string): HTMLSelectElement {
  const element = scope.querySelector<HTMLSelectElement>(`#${id}`);
  expect(element, `#${id} should exist`).not.toBeNull();
  return element as HTMLSelectElement;
}

function choose(scope: ParentNode, id: string, value: string) {
  const element = select(scope, id);
  element.value = value;
  element.dispatchEvent(new Event('change', { bubbles: true }));
}

function chooseRadio(scope: ParentNode, name: string, value: string) {
  const radio = scope.querySelector<HTMLInputElement>(`input[name="${name}"][value="${value}"]`);
  expect(radio, `${name}=${value}`).not.toBeNull();
  radio?.click();
}

function type(scope: ParentNode, id: string, value: string) {
  setFieldValue(input(scope, id), value, value.length);
}

function typePrompt(scope: ParentNode, value: string) {
  setFieldValue(textarea(scope, 'agent-prompt'), value, value.length);
}

function renderPanel(overrides: Partial<ComponentProps<typeof AgentsPanel>> = {}) {
  const onSave = vi.fn(async (_input: CustomAgentInput) => null as string | null);
  const onDelete = vi.fn(async (_name: string, _scope: string) => null as string | null);
  const onRetry = vi.fn();
  const props: ComponentProps<typeof AgentsPanel> = {
    phase: 'ready',
    locked: false,
    overview: overview([agent()]),
    loading: false,
    error: null,
    models: MODELS,
    onRetry,
    onSave,
    onDelete,
    ...overrides,
  };
  act(() => {
    root.render(createElement(AgentsPanel, props));
  });
  return { onSave, onDelete, onRetry, props };
}

let container: HTMLDivElement;
let root: Root;

describe('AgentsPanel — custom agents list (T82)', () => {
  beforeEach(() => {
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it('keeps the agent draft open when Ctrl+Enter confirms an IME candidate', () => {
    renderPanel();
    act(() => button(container, 'New agent')?.click());
    const field = textarea(container, 'agent-prompt');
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

  it('lists rows with mode/scope badges, model, tools, sampling, prompt preview, preserved fields and notices', () => {
    renderPanel({
      overview: overview(
        [
          agent({
            overrides_global: true,
            model: 'claude-sonnet-4-5',
            extra_fields: ['color'],
            permissions: [
              { action: 'edit', pattern: '*', effect: 'deny' },
              { action: 'shell', pattern: '*', effect: 'ask' },
              { action: 'shell', pattern: 'git *', effect: 'ask' },
            ],
          }),
          agent({
            scope: 'global',
            shadowed: true,
            description: 'Global coach',
            path: '/home/tester/.config/opencode-rs/agents/coach.md',
          }),
          agent({
            name: 'reviewer',
            mode: 'subagent',
            description: 'Reviews diffs',
            model: null,
            tools: 'Only: read, glob, grep',
            tools_mode: 'allow',
            tools_list: ['read', 'glob', 'grep'],
            temperature: null,
            steps: null,
            prompt: 'REVIEWER_PROMPT',
            path: '/work/.opencode/agents/reviewer.md',
          }),
          agent({
            name: 'helper',
            mode: 'all',
            description: 'Helper agent',
            tools: 'All except: write, bash',
            tools_mode: 'except',
            tools_list: ['write', 'bash'],
            hidden: true,
            prompt: 'HELPER_PROMPT',
            path: '/work/.opencode/agents/helper.md',
          }),
          agent({
            name: 'legacy',
            alias: true,
            description: 'Alias coach',
            prompt: 'LEGACY_ALIAS_PROMPT',
            path: '/work/.opencode/agent/legacy.md',
          }),
          agent({
            name: 'plan',
            description: 'Pre-existing plan file',
            prompt: 'PLAN_PROMPT',
            path: '/work/.opencode/agents/plan.md',
          }),
        ],
        [
          'skipped custom agent `broken`: `/work/.opencode/agents/broken.md`: frontmatter `description`: unterminated double-quoted value',
          'skipped custom agent `helper`: `/work/.opencode/agents/helper.md`: `hidden: true` disables this definition',
        ],
      ),
    });

    const rows = Array.from(container.querySelectorAll<HTMLLIElement>('li.agents-row'));
    expect(rows).toHaveLength(6);
    expect(
      rows.map((row) => `${row.dataset.agentScope}:${row.dataset.agentName}:${row.dataset.agentMode}`),
    ).toEqual([
      'project:coach:primary',
      'global:coach:primary',
      'project:reviewer:subagent',
      'project:helper:all',
      'project:legacy:primary',
      'project:plan:primary',
    ]);

    // Toolbar counts: 6 files · 4 active (coach, reviewer, legacy, plan; helper
    // is hidden and the global coach is shadowed) · 5 project · 1 global.
    const toolbar = container.querySelector('.commands-toolbar')?.textContent ?? '';
    expect(toolbar).toContain('6 files');
    expect(toolbar).toContain('4 active');
    expect(toolbar).toContain('5 project');
    expect(toolbar).toContain('1 global');

    const coach = rows[0] as HTMLLIElement;
    expect(coach.textContent).toContain('coach');
    expect(coach.textContent).toContain('Primary');
    expect(coach.textContent).toContain('Project');
    expect(coach.textContent).toContain('Overrides global');
    expect(coach.textContent).toContain('Preserves: color');
    expect(coach.textContent).toContain('Permissions: 3 rules');
    expect(coach.textContent).toContain('Permissions: Edit deny · Shell * ask + 1 pattern');
    expect(coach.textContent).toContain('Coaches replies with a custom prompt');
    expect(coach.textContent).toContain('COACH_PROMPT Always end replies with COACH_MARKER.');
    expect(coach.textContent).toContain(`Model: ${modelDisplayLabel(MODELS, 'claude-sonnet-4-5')}`);
    expect(coach.textContent).toContain('Tools: Only: read, glob, subagent');
    expect(coach.textContent).toContain('temperature 0.3 · steps 9');
    expect(coach.textContent).toContain('composer picker + @Agents');
    expect(coach.textContent).toContain('/work/.opencode/agents/coach.md');

    const globalCoach = rows[1] as HTMLLIElement;
    expect(globalCoach.textContent).toContain('Global');
    expect(globalCoach.textContent).toContain('Shadowed');
    expect(globalCoach.textContent).not.toContain('Overrides global');
    expect(globalCoach.textContent).toContain('Model: Automatic');

    const reviewer = rows[2] as HTMLLIElement;
    expect(reviewer.textContent).toContain('Subagent');
    expect(reviewer.textContent).toContain('subagent tool');
    expect(reviewer.textContent).toContain('REVIEWER_PROMPT');
    // Sampling summary is omitted when both fields are unset.
    expect(reviewer.textContent).not.toContain('temperature 0.3');

    const helper = rows[3] as HTMLLIElement;
    expect(helper.textContent).toContain('All');
    expect(helper.textContent).toContain('Hidden — not loaded');
    expect(helper.querySelector('[title*="disabled, disable, or hidden"]')).not.toBeNull();
    expect(helper.textContent).toContain('Tools: All except: write, bash');

    const legacy = rows[4] as HTMLLIElement;
    expect(legacy.textContent).toContain('Alias folder — read-only');
    expect(legacy.textContent).not.toContain('Shadowed');

    const plan = rows[5] as HTMLLIElement;
    expect(plan.textContent).toContain('Built-in name');

    // Edit/Delete availability: alias rows are read-only; reserved-name files
    // can be deleted; hidden rows stay editable.
    const rowFor = (name: string, scope = 'project') =>
      container.querySelector<HTMLLIElement>(
        `li.agents-row[data-agent-name="${name}"][data-agent-scope="${scope}"]`,
      ) as HTMLLIElement;
    expect(rowFor('coach').querySelector<HTMLButtonElement>('button.agents-edit')?.disabled).toBe(false);
    expect(rowFor('coach').querySelector<HTMLButtonElement>('button.agents-delete')?.disabled).toBe(false);
    expect(rowFor('helper').querySelector<HTMLButtonElement>('button.agents-edit')?.disabled).toBe(false);
    expect(rowFor('legacy').querySelector<HTMLButtonElement>('button.agents-edit')?.disabled).toBe(true);
    expect(rowFor('legacy').querySelector<HTMLButtonElement>('button.agents-delete')?.disabled).toBe(true);
    expect(rowFor('legacy').querySelector<HTMLButtonElement>('button.agents-edit')?.title).toContain(
      'alias folder',
    );
    expect(rowFor('plan').querySelector<HTMLButtonElement>('button.agents-edit')?.disabled).toBe(true);
    expect(rowFor('plan').querySelector<HTMLButtonElement>('button.agents-edit')?.title).toContain(
      'built-in agent name',
    );
    expect(rowFor('plan').querySelector<HTMLButtonElement>('button.agents-delete')?.disabled).toBe(false);

    const notices = container.querySelector('.commands-notices');
    expect(notices?.getAttribute('aria-label')).toBe('Agent loader notices');
    expect(notices?.textContent).toContain('Some agent files were skipped or disabled');
    expect(notices?.textContent).toContain('broken');
    expect(notices?.textContent).toContain('hidden: true');
    expect(notices?.querySelectorAll('li')).toHaveLength(2);

    // Honest refresh-policy footnote.
    expect(container.querySelector('.agents-footnote')?.textContent).toContain(
      'next turn always builds a fresh runtime',
    );
    expect(container.querySelector('.agents-footnote')?.textContent).toContain('falls back to Build');
    expect(container.querySelector('.agents-footnote')?.textContent).toContain('permission');
  });

  it('shows the empty state hint + New agent…, loading, error/retry, refresh error, phase and locked states', () => {
    const { onRetry } = renderPanel({ overview: overview([]) });
    expect(container.textContent).toContain('No custom agents yet');
    expect(container.textContent).toContain('.opencode/agents/<name>.md');
    const emptyAdd = button(container, 'New agent…');
    expect(emptyAdd).not.toBeNull();
    act(() => emptyAdd?.click());
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    expect(container.querySelector('#agent-dialog-title')?.textContent).toBe('New agent');
    act(() => button(container, 'Cancel')?.click());
    expect(container.querySelector('[role="dialog"]')).toBeNull();

    // Loading state.
    act(() => {
      root.render(
        createElement(AgentsPanel, {
          phase: 'ready',
          locked: false,
          overview: null,
          loading: true,
          error: null,
          models: MODELS,
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect(container.querySelector('[role="status"]')?.textContent).toContain('Loading custom agents');
    expect(container.textContent).not.toContain('No custom agents yet');

    // Error state with retry.
    act(() => {
      root.render(
        createElement(AgentsPanel, {
          phase: 'ready',
          locked: false,
          overview: null,
          loading: false,
          error: 'boom',
          models: MODELS,
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect(container.querySelector('[role="alert"]')?.textContent).toContain(
      'Could not load custom agents: boom',
    );
    act(() => button(container, 'Retry')?.click());
    expect(onRetry).toHaveBeenCalledTimes(1);

    // A refresh error keeps the last good list and shows a retry row.
    act(() => {
      root.render(
        createElement(AgentsPanel, {
          phase: 'ready',
          locked: false,
          overview: overview([agent()]),
          loading: false,
          error: 'stale refresh failed',
          models: MODELS,
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect(container.textContent).toContain('Could not refresh custom agents: stale refresh failed');
    expect(container.querySelectorAll('li.agents-row')).toHaveLength(1);

    // Locked (update installing): controls disabled, row still visible.
    act(() => {
      root.render(
        createElement(AgentsPanel, {
          phase: 'ready',
          locked: true,
          overview: overview([agent()]),
          loading: false,
          error: null,
          models: MODELS,
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect((button(container, 'New agent') as HTMLButtonElement).disabled).toBe(true);
    expect(
      (container.querySelector('button.agents-edit') as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(
      (container.querySelector('button.agents-delete') as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(container.textContent).toContain('Update installing — locked.');

    // Not-ready phase: no fake controls.
    act(() => {
      root.render(
        createElement(AgentsPanel, {
          phase: 'setup',
          locked: false,
          overview: null,
          loading: false,
          error: null,
          models: MODELS,
          onRetry,
          onSave: vi.fn(async () => null),
          onDelete: vi.fn(async () => null),
        }),
      );
    });
    expect(container.textContent).toContain('Finish setup to manage custom agents.');
    expect(container.querySelector('button.agents-add')).toBeNull();
  });

  it('creates an agent: validates inline, exposes every field and saves with Cmd+Enter', async () => {
    const { onSave } = renderPanel({ overview: overview([]) });
    act(() => button(container, 'New agent')?.click());
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(dialog.getAttribute('aria-modal')).toBe('true');
    expect(dialog.getAttribute('aria-labelledby')).toBe('agent-dialog-title');
    expect(container.querySelector('#agent-dialog-title')?.textContent).toBe('New agent');
    // Initial focus is the name field; Project + All + Inherit are defaults.
    expect(document.activeElement).toBe(input(container, 'agent-name'));
    expect(input(container, 'agent-name').disabled).toBe(false);
    expect(chooseRadio(container, 'agent-scope', 'project'));
    expect((container.querySelector('input[name="agent-scope"][value="project"]') as HTMLInputElement).checked).toBe(true);
    expect((container.querySelector('input[name="agent-mode"][value="all"]') as HTMLInputElement).checked).toBe(true);
    expect(select(container, 'agent-tools-mode').value).toBe('inherit');
    expect(input(container, 'agent-tools').disabled).toBe(true);
    expect(input(container, 'agent-tools').value).toBe('');
    expect(select(container, 'agent-model').options[0]?.textContent).toContain('Automatic');
    expect(Array.from(select(container, 'agent-model').options).map((option) => option.value)).toEqual([
      '',
      'claude-sonnet-4-5',
      'gpt-5-mini',
    ]);

    // Empty submit: inline errors, no host call.
    const form = container.querySelector('form.agents-form') as HTMLFormElement;
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    const alerts = Array.from(container.querySelectorAll('[role="alert"]')).map(
      (element) => element.textContent ?? '',
    );
    expect(alerts.join(' | ')).toContain('Enter an agent name.');
    expect(alerts.join(' | ')).toContain('Enter a short description');
    expect(alerts.join(' | ')).toContain('Enter the system prompt');
    expect(form.querySelector('#agent-name')?.getAttribute('aria-invalid')).toBe('true');
    expect(form.querySelector('#agent-description')?.getAttribute('aria-invalid')).toBe('true');
    expect(form.querySelector('#agent-prompt')?.getAttribute('aria-invalid')).toBe('true');
    expect(onSave).not.toHaveBeenCalled();

    // Reserved built-in name is an inline error; the other valid fields pass.
    await act(async () => {
      type(container, 'agent-name', 'plan');
      type(container, 'agent-description', 'Shadow the plan');
      typePrompt(container, 'Do things.');
    });
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('#agent-name-error')?.textContent).toContain('built-in agent name');
    expect(container.querySelector('#agent-description-error')).toBeNull();
    expect(container.querySelector('#agent-prompt-error')).toBeNull();
    expect(onSave).not.toHaveBeenCalled();

    // Invalid sampling/tool values are inline errors with focused fields.
    await act(async () => {
      type(container, 'agent-name', 'reviewer2');
      choose(container, 'agent-tools-mode', 'allow');
    });
    expect(input(container, 'agent-tools').disabled).toBe(false);
    await act(async () => {
      type(container, 'agent-tools', 'read, bad/tool');
      type(container, 'agent-temperature', '2.5');
      type(container, 'agent-steps', '0');
    });
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('#agent-tools-error')?.textContent).toContain('not a valid tool name');
    expect(container.querySelector('#agent-temperature-error')?.textContent).toContain('between 0 and 2');
    expect(container.querySelector('#agent-steps-error')?.textContent).toContain('between 1 and 100');
    expect(document.activeElement).toBe(input(container, 'agent-tools'));
    expect(onSave).not.toHaveBeenCalled();

    // Fill a complete valid agent: mode Primary, model, tools allowlist,
    // temperature, steps, hidden toggle and prompt.
    await act(async () => {
      chooseRadio(container, 'agent-mode', 'primary');
      type(container, 'agent-tools', 'read, glob, grep');
      type(container, 'agent-temperature', '0.7');
      type(container, 'agent-steps', '9');
      choose(container, 'agent-model', 'claude-sonnet-4-5');
      input(container, 'agent-hidden').click();
      typePrompt(container, 'You are a careful reviewer.\n\nReport findings with file paths.');
    });
    expect((container.querySelector('input[name="agent-mode"][value="primary"]') as HTMLInputElement).checked).toBe(true);
    expect(container.querySelector('#agent-mode-help')?.textContent).toContain('main chat agent');
    expect(container.querySelector('#agent-hidden')?.getAttribute('aria-describedby')).toBe('agent-hidden-hint');
    const hint = container.querySelector('#agent-hidden-hint')?.textContent;
    expect(hint).toContain('disabled: true');
    expect(hint).toContain('lower-priority agents with the same name');
    expect(container.textContent).toContain('9/32');
    expect(container.textContent).toContain('15/240');
    expect(container.textContent).toContain('61/32768 bytes');
    expect(container.querySelector('#agent-prompt-hint')?.textContent).toContain('32 KiB');
    // A different mode updates the help text.
    await act(() => {
      chooseRadio(container, 'agent-mode', 'subagent');
    });
    expect(container.querySelector('#agent-mode-help')?.textContent).toContain('subagent tool');
    await act(() => {
      chooseRadio(container, 'agent-mode', 'primary');
    });

    // Cmd+Enter triggers submit (Enter alone in the textarea is not intercepted).
    await act(async () => {
      form.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', metaKey: true, bubbles: true, cancelable: true }),
      );
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledWith({
      name: 'reviewer2',
      description: 'Shadow the plan',
      mode: 'primary',
      model: 'claude-sonnet-4-5',
      tools_mode: 'allow',
      tools: ['read', 'glob', 'grep'],
      permissions: [],
      temperature: 0.7,
      steps: 9,
      prompt: 'You are a careful reviewer.\n\nReport findings with file paths.',
      hidden: true,
      scope: 'project',
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();

    // Empty tool text normalizes to Inherit; Global scope is honored.
    act(() => button(container, 'New agent')?.click());
    await act(async () => {
      type(container, 'agent-name', 'helper');
      type(container, 'agent-description', 'Helps');
      typePrompt(container, 'Help.');
      choose(container, 'agent-tools-mode', 'allow');
      chooseRadio(container, 'agent-scope', 'global');
    });
    await act(async () => {
      container
        .querySelector('form.agents-form')
        ?.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
    expect(onSave).toHaveBeenCalledTimes(2);
    expect(onSave.mock.calls[1]?.[0]).toMatchObject({
      name: 'helper',
      scope: 'global',
      mode: 'all',
      tools_mode: 'inherit',
      tools: [],
      model: null,
      temperature: null,
      steps: null,
      hidden: false,
    });
  });

  it('scrolls the full focused option above pinned actions in the agent editor alone', () => {
    const { onSave } = renderPanel();
    act(() => button(container, 'New agent')!.click());
    const dialog = container.querySelector<HTMLElement>('.commands-editor')!;
    const actions = dialog.querySelector<HTMLElement>('.commands-dialog-actions')!;
    const radio = dialog.querySelector<HTMLInputElement>('input[name=agent-scope]:checked')!;
    const option = radio.closest('label')!;
    Object.defineProperty(dialog, 'currentCSSZoom', { value: 1.25 });
    dialog.getBoundingClientRect = () => new DOMRect(0, 40, 800, 375);
    actions.getBoundingClientRect = () => new DOMRect(0, 350, 800, 65);
    option.getBoundingClientRect = () => new DOMRect(0, 300, 390, 100);
    radio.getBoundingClientRect = () => new DOMRect(0, 305, 14, 14);
    container.scrollTop = 60;
    dialog.scrollTop = 20;
    radio.focus();
    expect(dialog.scrollTop).toBe(68);
    expect(container.scrollTop).toBe(60);
    expect(document.activeElement).toBe(radio);

    const prompt = dialog.querySelector<HTMLTextAreaElement>('#agent-prompt')!;
    prompt.getBoundingClientRect = () => new DOMRect(0, 120, 750, 200);
    prompt.closest('label')!.getBoundingClientRect = () => new DOMRect(0, 100, 750, 275);
    prompt.focus();
    expect(dialog.scrollTop).toBe(96);
    expect(container.scrollTop).toBe(60);
    expect(onSave).not.toHaveBeenCalled();
  });

  it('cycles checked mode and scope once and rechecks the tools control as it becomes enabled', () => {
    const { onSave } = renderPanel();
    act(() => button(container, 'New agent')!.click());
    const step = () => act(() => {
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    });
    input(container, 'agent-description').focus();
    step();
    expect(document.activeElement).toBe(container.querySelector('input[name=agent-mode]:checked'));
    step();
    expect(document.activeElement).toBe(container.querySelector('input[name=agent-scope]:checked'));
    step();
    expect(document.activeElement).toBe(select(container, 'agent-model'));
    const mode = select(container, 'agent-tools-mode');
    mode.focus();
    expect(input(container, 'agent-tools').disabled).toBe(true);
    step();
    expect(document.activeElement).toBe(container.querySelector('[data-agent-permission-policy]'));
    mode.focus();
    act(() => {
      mode.value = 'except';
      mode.dispatchEvent(new Event('change', { bubbles: true }));
    });
    step();
    expect(document.activeElement).toBe(input(container, 'agent-tools'));
    expect(onSave).not.toHaveBeenCalled();
  });

  it('keeps an unsaved prompt while the field menu owns Escape and retires that menu on unmount', () => {
    const { onSave } = renderPanel();
    act(() => button(container, 'New agent')!.click());
    const prompt = textarea(container, 'agent-prompt');
    prompt.focus();
    act(() => setFieldValue(prompt, 'First line\nSecond line', 4));
    act(() => openEditContextMenu(prompt, { x: 3, y: 4 }));
    expect(getContextMenuRequest()?.anchor).toBe(prompt);
    act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true })); });
    expect(prompt.isConnected).toBe(true);
    expect(prompt.value).toBe('First line\nSecond line');
    act(() => root.render(null));
    expect(getContextMenuRequest()).toBeNull();
    expect(onSave).not.toHaveBeenCalled();
  });

  it('edits with name/scope locked, prefilled fields, preserved-frontmatter note, inline host error, focus trap and Esc', async () => {
    const onSave = vi.fn(async (_input: CustomAgentInput) => 'Refusing to overwrite: it is a symlink.' as string | null);
    renderPanel({
      onSave,
      overview: overview([
        agent({
          overrides_global: true,
          extra_fields: ['color', 'top_p'],
          permissions: [
            { action: 'edit', pattern: '*', effect: 'deny' },
            { action: 'shell', pattern: '*', effect: 'ask' },
            { action: 'shell', pattern: 'git *', effect: 'deny' },
          ],
          model: 'claude-sonnet-4-5',
          hidden: true,
        }),
      ]),
    });
    const row = container.querySelector('li.agents-row') as HTMLLIElement | null;
    // The row is shown read-only for alias only; a hidden canonical row stays editable.
    expect(row?.querySelector<HTMLButtonElement>('button.agents-edit')?.disabled).toBe(false);
    act(() => (container.querySelector('button.agents-edit') as HTMLButtonElement).click());
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(container.querySelector('#agent-dialog-title')?.textContent).toBe('Edit agent coach');
    expect(input(container, 'agent-name').value).toBe('coach');
    expect(input(container, 'agent-name').disabled).toBe(true);
    expect(input(container, 'agent-description').value).toBe('Coaches replies with a custom prompt');
    expect(select(container, 'agent-model').value).toBe('claude-sonnet-4-5');
    expect((container.querySelector('input[name="agent-mode"][value="primary"]') as HTMLInputElement).checked).toBe(true);
    expect(select(container, 'agent-tools-mode').value).toBe('allow');
    expect(input(container, 'agent-tools').value).toBe('read, glob, subagent');
    expect(input(container, 'agent-temperature').value).toBe('0.3');
    expect(input(container, 'agent-steps').value).toBe('9');
    expect(input(container, 'agent-hidden').checked).toBe(true);
    expect(textarea(container, 'agent-prompt').value).toContain('COACH_PROMPT');
    // T85: permission map prefilled from the row (policy selects + patterns).
    expect(
      (container.querySelector('[data-agent-permission-policy="edit"]') as HTMLSelectElement).value,
    ).toBe('deny');
    expect(
      (container.querySelector('[data-agent-permission-policy="shell"]') as HTMLSelectElement).value,
    ).toBe('ask');
    expect(container.querySelectorAll('[data-agent-permission-row]')).toHaveLength(1);
    expect(
      (container.querySelector('[data-agent-permission-row="0"] .agents-permission-pattern-input') as HTMLInputElement)
        .value,
    ).toBe('git *');
    // Project rows show the narrowing hint.
    expect(container.querySelector('[data-agent-permissions-narrow-hint]')?.textContent).toContain(
      'Project agents can only add Ask or Deny rules',
    );
    expect((container.querySelector('input[name="agent-scope"][value="project"]') as HTMLInputElement).disabled).toBe(true);
    expect((container.querySelector('input[name="agent-scope"][value="global"]') as HTMLInputElement).disabled).toBe(true);
    expect((container.querySelector('input[name="agent-scope"][value="project"]') as HTMLInputElement).checked).toBe(true);
    // Initial focus is the description for an edit.
    expect(document.activeElement).toBe(input(container, 'agent-description'));
    // Preserved frontmatter + exact file path disclosed honestly.
    const note = container.querySelector('#agent-extra-note')?.textContent ?? '';
    expect(note).toContain('Preserved frontmatter');
    expect(note).toContain('color, top_p');
    expect(note).not.toContain('permission is not editable here');
    expect(container.querySelector('.commands-file-note')?.textContent).toContain(
      '/work/.opencode/agents/coach.md',
    );

    // Edit and submit; host error stays inline and the form remains editable.
    await act(async () => {
      type(container, 'agent-description', 'Edited description');
      type(container, 'agent-temperature', '0.7');
      input(container, 'agent-hidden').click();
      typePrompt(container, 'EDITED_PROMPT\nSecond line.');
      container
        .querySelector('form.agents-form')
        ?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true, cancelable: true }));
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave.mock.calls[0]?.[0]).toEqual({
      name: 'coach',
      description: 'Edited description',
      mode: 'primary',
      model: 'claude-sonnet-4-5',
      tools_mode: 'allow',
      tools: ['read', 'glob', 'subagent'],
      permissions: [
        { action: 'edit', pattern: '*', effect: 'deny' },
        { action: 'shell', pattern: '*', effect: 'ask' },
        { action: 'shell', pattern: 'git *', effect: 'deny' },
      ],
      temperature: 0.7,
      steps: 9,
      prompt: 'EDITED_PROMPT\nSecond line.',
      hidden: false,
      scope: 'project',
    });
    expect(container.querySelector('.commands-form-error')?.textContent).toContain(
      'Refusing to overwrite: it is a symlink.',
    );
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();

    // Focus trap: Shift+Tab from the first focusable wraps to the last; Tab from
    // the last wraps back to the first.
    const closeButton = dialog.querySelector<HTMLButtonElement>('button.commands-dialog-close') as HTMLButtonElement;
    closeButton.focus();
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true }),
      );
    });
    const saveButton = dialog.querySelector<HTMLButtonElement>('button.agents-save') as HTMLButtonElement;
    expect(document.activeElement).toBe(saveButton);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    });
    expect(document.activeElement).toBe(closeButton);

    // Escape closes the dialog.
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  const gateway = {
    ...MODELS[0], provider: 'gateway', id: 'vendor/deep/logic',
    release: { name: 'Logic', released: '2025-06-01' },
    reasoning_variants: [
      { id: 'default', label: 'Default' }, { id: 'medium', label: 'Medium' },
      { id: 'xhigh', label: 'Extra high' }, { id: 'persistent', label: 'Persistent' },
    ],
  } satisfies ModelDto;
  const route = 'gateway/' + gateway.id;
  const options = (field: HTMLSelectElement) => Array.from(field.options, option => option.value);
  const edit = () => act(() => container.querySelector<HTMLButtonElement>('button.agents-edit')!.click());
  const save = () => act(async () => container.querySelector<HTMLButtonElement>('button.agents-save')!.click());

  it('shows qualified model names and preserves the saved nested route and effort alias during other edits', async () => {
    const model = route + '#X_HIGH';
    const { onSave } = renderPanel({ models: [gateway], overview: overview([agent({ model })]) });
    expect(container.textContent).toContain('Logic · ' + gateway.id + ' · Extra high');
    edit();
    expect(select(container, 'agent-model').value).toBe(gateway.id);
    expect(select(container, 'agent-model').title).toBe(model);
    expect(container.querySelector('#agent-model-hint')?.textContent).not.toContain('not in the current catalog');
    const effort = select(container, 'agent-effort');
    expect(effort.value).toBe(model);
    expect(options(effort)).toEqual([route, route + '#default', route + '#medium', model]);
    act(() => type(container, 'agent-description', 'Different instructions'));
    await save();
    expect(onSave).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ model, description: 'Different instructions' }));
  });

  it.each(['', '#default', '#medium'])('saves the qualified agent choice separately for effort %s', async suffix => {
    const { onSave } = renderPanel({ models: [gateway], overview: overview([agent({ model: route + '#xhigh' })]) });
    edit();
    act(() => choose(container, 'agent-effort', route + suffix));
    expect(select(container, 'agent-model').title).toBe(route + suffix);
    expect(select(container, 'agent-effort').value).toBe(route + suffix);
    await save();
    expect(onSave).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ model: route + suffix }));
  });

  it('resets effort when switching models and omits unsupported and shadowed choices', async () => {
    const shadow = { ...MODELS[0], id: gateway.id + '#medium' };
    const { onSave } = renderPanel({ models: [gateway, shadow, MODELS[1]] });
    edit();
    expect(container.querySelector('#agent-effort')).toBeNull();
    act(() => choose(container, 'agent-model', gateway.id));
    expect(options(select(container, 'agent-effort'))).toEqual([gateway.id, gateway.id + '#default', gateway.id + '#xhigh']);
    act(() => choose(container, 'agent-effort', gateway.id + '#xhigh'));
    act(() => choose(container, 'agent-model', MODELS[1].id));
    expect(container.querySelector('#agent-effort')).toBeNull();
    act(() => choose(container, 'agent-model', gateway.id));
    expect(select(container, 'agent-effort').value).toBe(gateway.id);
    act(() => choose(container, 'agent-model', shadow.id));
    expect(select(container, 'agent-model').value).toBe(shadow.id);
    expect(container.querySelector('#agent-effort')).toBeNull();
    await save();
    expect(onSave).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ model: shadow.id }));
  });

  it.each(['#persistent', '#retired', '#high#medium'])('preserves unsupported %s until a valid effort is chosen', async suffix => {
    const model = route + suffix;
    const { onSave } = renderPanel({ models: [gateway], overview: overview([agent({ model })]) });
    edit();
    const effort = select(container, 'agent-effort');
    expect(effort.value).toBe(model);
    expect(effort.selectedOptions[0].disabled).toBe(true);
    expect(effort.getAttribute('aria-invalid')).toBe('true');
    expect(container.querySelector('#agent-model-error')?.textContent).toContain('Unsupported reasoning effort');
    act(() => type(container, 'agent-description', 'Keep my changes'));
    await save();
    expect(onSave).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(effort);
    expect(effort.value).toBe(model);
    act(() => choose(container, 'agent-effort', route + '#medium'));
    expect(container.querySelector('#agent-model-error')).toBeNull();
    await save();
    expect(onSave).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      description: 'Keep my changes', model: route + '#medium',
    }));
  });

  it.each([gateway.id, route + '#medium'])('keeps an ambiguous %s intact while warning that it cannot run', async model => {
    const { onSave } = renderPanel({
      models: [gateway, { ...gateway, provider: 'different' }], overview: overview([agent({ model })]),
    });
    expect(container.textContent).toContain('Duplicate model ID, unavailable to run');
    edit();
    expect(select(container, 'agent-model').title).toBe(model);
    expect(container.querySelector('#agent-model-hint')?.textContent).toContain('cannot run');
    expect(container.querySelector('#agent-model-hint')?.textContent).not.toContain('not in the current catalog');
    expect(container.querySelector('#agent-effort')).toBeNull();
    await save();
    expect(onSave).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ model }));
  });

  it('rechecks a stale route after a catalog refresh and keeps the qualified draft until correction', async () => {
    const model = route + '#medium';
    const { onSave, props } = renderPanel({ models: [gateway], overview: overview([agent({ model })]) });
    edit();
    act(() => type(container, 'agent-description', 'Still editing'));
    const withoutEffort = { ...gateway, reasoning_variants: MODELS[1].reasoning_variants };
    act(() => root.render(createElement(AgentsPanel, { ...props, models: [withoutEffort] })));
    expect(select(container, 'agent-effort').value).toBe(model);
    expect(options(select(container, 'agent-effort'))).toEqual([model, route]);
    await save();
    expect(onSave).not.toHaveBeenCalled();
    act(() => choose(container, 'agent-effort', route));
    expect(container.querySelector('#agent-effort')).toBeNull();
    await save();
    expect(onSave).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      model: route, description: 'Still editing',
    }));
  });

  it('disables routes that would change identity when trimmed or contain unsafe controls', () => {
    const models = [' padded', 'trailing ', 'nested/\u0080control'].map(id => ({ ...gateway, id }));
    renderPanel({ models });
    edit();
    expect(Array.from(select(container, 'agent-model').options, item => item.disabled)).toEqual([false, true, true, true]);
  });

  it('limits complete effort routes using the agent model character cap', () => {
    const id = 'a'.repeat(AGENT_MODEL_MAX_CHARS - '#xhigh'.length);
    renderPanel({ models: [{ ...gateway, id }], overview: overview([agent({ model: id })]) });
    edit();
    expect(options(select(container, 'agent-effort'))).toEqual([id, id + '#xhigh']);
  });

  it('keeps a missing provider route available with the existing fallback warning', async () => {
    const model = 'retired/' + gateway.id + '#medium';
    const { onSave } = renderPanel({ models: [gateway], overview: overview([agent({ model })]) });
    edit();
    expect(select(container, 'agent-model').title).toBe(model);
    expect(container.querySelector('#agent-model-hint')?.textContent).toContain('not in the current catalog');
    expect(container.querySelector('#agent-effort')).toBeNull();
    await save();
    expect(onSave).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ model }));
  });

  it('validates agent choices without trimming an ID or re-reading every route for each option', () => {
    const limit = 'x'.repeat(AGENT_MODEL_MAX_CHARS);
    let reads = 0;
    const rows = Array.from({ length: 250 }, (_, i) => ({
      ...MODELS[0], get id() { reads++; return 'route-' + i; },
    }));
    renderPanel({ models: [...rows, { ...MODELS[0], id: limit }, { ...MODELS[0], id: limit + 'y' }] });
    act(() => container.querySelector<HTMLButtonElement>('button.agents-edit')!.click());
    const field = select(container, 'agent-model');
    expect(field.options).toHaveLength(rows.length + 3);
    expect(reads).toBeLessThan(rows.length * 20);
    const [exact, long] = Array.from(field.options).slice(-2);
    expect(exact.value).toBe(limit);
    expect(exact.disabled).toBe(false);
    expect(long.value).toBe(limit + 'y');
    expect(long.disabled).toBe(true);
    expect(long.textContent).toContain(validateAgentModel(long.value));
    expect(long.title).toBe(validateAgentModel(long.value));
  });

  it('distinguishes equal release names and keeps literal model IDs on retired option collisions', async () => {
    const release = { name: '月明 3.1', released: '2025-06-01' };
    const exact = { ...MODELS[0], id: '__custom__:retired-model', release };
    const other = { ...exact, id: 'another-id' };
    const { onSave } = renderPanel({
      overview: overview([agent({ model: 'retired-model' })]),
      models: [exact, other, { ...exact, provider: 'second', release: { ...release, name: 'Later duplicate' } }],
    });
    act(() => container.querySelector<HTMLButtonElement>('button.agents-edit')!.click());
    const field = select(container, 'agent-model');
    expect(field.value).toBe('retired-model');
    expect(Array.from(field.options, (row) => row.value)).toEqual(['', exact.id, other.id, 'retired-model']);
    expect(field.options[1].textContent).toContain(release.name + ' · ' + exact.id);
    expect(field.options[2].textContent).toContain(release.name + ' · ' + other.id);
    expect(field.textContent).not.toContain('Later duplicate');
    act(() => choose(container, 'agent-model', exact.id));
    expect(field.value).toBe(exact.id);
    expect(field.title).toBe(exact.id);
    await act(async () => container.querySelector<HTMLButtonElement>('button.agents-save')!.click());
    expect(onSave).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ model: exact.id }));
  });

  it('offers Automatic, catalog models and a fallback option for an unknown saved model id', async () => {
    renderPanel({ overview: overview([agent({ model: 'retired-model' })]) });
    act(() => (container.querySelector('button.agents-edit') as HTMLButtonElement).click());
    const modelSelect = select(container, 'agent-model');
    const options = Array.from(modelSelect.options).map((option) => option.textContent ?? '');
    expect(options[0]).toContain('Automatic');
    expect(options.some((label) => label.includes(modelDisplayLabel(MODELS, 'claude-sonnet-4-5')))).toBe(true);
    const unknown = options.find((label) => label.includes('retired-model'));
    expect(unknown).toContain('not in catalog, falls back to Automatic');
    expect(modelSelect.value).toBe('__custom__:retired-model');
    expect(container.querySelector('#agent-model-hint')?.textContent).toContain('not in the current catalog');
    // Selecting Automatic clears the unknown id and its hint.
    await act(async () => {
      choose(container, 'agent-model', '');
    });
    expect(select(container, 'agent-model').value).toBe('');
    expect(container.querySelector('#agent-model-hint')?.textContent).not.toContain('not in the current catalog');
  });

  it('deletes with confirmation: alertdialog, initial focus on Cancel, inline error and success', async () => {
    let fail = true;
    const onDelete = vi.fn(async (_name: string, _scope: string) => {
      if (fail) return 'agent `coach` was not found in the project scope';
      return null;
    });
    renderPanel({ onDelete, overview: overview([agent({ overrides_global: true })]) });
    act(() => (container.querySelector('button.agents-delete') as HTMLButtonElement).click());
    const dialog = container.querySelector('[role="alertdialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(dialog.getAttribute('aria-modal')).toBe('true');
    expect(container.querySelector('#agent-delete-title')?.textContent).toContain('Delete agent “coach”?');
    expect(container.querySelector('#agent-delete-desc')?.textContent).toContain(
      '/work/.opencode/agents/coach.md',
    );
    expect(container.querySelector('#agent-delete-footnote')?.textContent).toContain(
      'The global coach definition (if any) becomes effective again.',
    );
    expect(container.querySelector('#agent-delete-footnote')?.textContent).toContain(
      'falls back to Build',
    );
    expect(document.activeElement).toBe(button(container, 'Cancel'));
    // No rows are hidden while the confirm is open; no delete yet.
    expect(onDelete).not.toHaveBeenCalled();

    // Cancel closes without deleting.
    act(() => button(container, 'Cancel')?.click());
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(onDelete).not.toHaveBeenCalled();

    // Confirm: the host error keeps the dialog open with the inline message.
    act(() => (container.querySelector('button.agents-delete') as HTMLButtonElement).click());
    await act(async () => {
      button(container, 'Delete agent')?.click();
    });
    expect(onDelete).toHaveBeenCalledWith('coach', 'project');
    expect(container.querySelector('.delete-inline-error')?.textContent).toContain(
      'was not found in the project scope',
    );
    expect(container.querySelector('[role="alertdialog"]')).not.toBeNull();

    // Retry succeeds: the parent closes the dialog.
    fail = false;
    await act(async () => {
      button(container, 'Delete agent')?.click();
    });
    expect(onDelete).toHaveBeenCalledTimes(2);
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
  });

  it('does not render alias or invalid-name rows as deletable/editable in the delete flow', () => {
    renderPanel({
      overview: overview([
        agent({ name: 'legacy', alias: true, path: '/work/.opencode/agent/legacy.md' }),
        agent({ name: 'BadName', path: '/work/.opencode/agents/BadName.md' }),
      ]),
    });
    const aliasRow = container.querySelector<HTMLLIElement>('li[data-agent-name="legacy"]') as HTMLLIElement;
    expect(aliasRow.querySelector<HTMLButtonElement>('button.agents-edit')?.disabled).toBe(true);
    expect(aliasRow.querySelector<HTMLButtonElement>('button.agents-delete')?.disabled).toBe(true);
    expect(aliasRow.querySelector<HTMLButtonElement>('button.agents-delete')?.title).toContain(
      'Alias-folder files are read-only here',
    );
    const badRow = container.querySelector<HTMLLIElement>('li[data-agent-name="BadName"]') as HTMLLIElement;
    expect(badRow.textContent).toContain('Invalid name');
    expect(badRow.querySelector<HTMLButtonElement>('button.agents-edit')?.disabled).toBe(true);
    expect(badRow.querySelector<HTMLButtonElement>('button.agents-delete')?.disabled).toBe(false);
  });
});
