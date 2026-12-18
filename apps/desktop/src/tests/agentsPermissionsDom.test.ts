// @vitest-environment jsdom
// T85 DOM tests: Settings → Agents per-agent permission editor — policy selects,
// pattern rows, project narrowing (Allow disabled + hint, host payload drops
// allow), prefill/round-trip, inline validation, list summary badge and host
// save errors. Mock IPC only (the dialog calls the injected onSave).
import { act, createElement } from 'react';
import type { ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AgentsPanel } from '../components/AgentsPanel';
import type {
  AgentPermissionRule,
  CustomAgentInput,
  CustomAgentRow,
  ModelDto,
  SettingsOverview,
} from '../contract';
import { setFieldValue } from '../lib/fieldEdit';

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
];

function agent(overrides: Partial<CustomAgentRow> = {}): CustomAgentRow {
  return {
    name: 'coach',
    description: 'Coaches replies with a custom prompt',
    scope: 'global',
    mode: 'primary',
    model: null,
    tools: 'Full toolset except subagent',
    tools_mode: 'inherit',
    tools_list: [],
    temperature: null,
    steps: null,
    prompt: 'COACH_PROMPT\nAlways end replies with COACH_MARKER.',
    path: '/home/tester/.config/opencode-rs/agents/coach.md',
    overrides_global: false,
    shadowed: false,
    alias: false,
    hidden: false,
    extra_fields: [],
    permissions: [],
    ...overrides,
  };
}

function overview(rows: CustomAgentRow[]): SettingsOverview {
  return {
    config_path: '/home/tester/.config/opencode-rs/config.toml',
    title_model: null,
    auto_resume: true,
    subagent_model: null,
    general_model: null,
    custom_agents: [],
    custom_agent_notices: [],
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

function textInput(scope: ParentNode, id: string): HTMLInputElement {
  const element = scope.querySelector<HTMLInputElement>(`#${id}`);
  expect(element, `#${id} should exist`).not.toBeNull();
  return element as HTMLInputElement;
}

function typeInto(scope: ParentNode, id: string, value: string) {
  const element = textInput(scope, id);
  act(() => setFieldValue(element, value, value.length));
}

function typePrompt(scope: ParentNode, value: string) {
  const element = scope.querySelector<HTMLTextAreaElement>('#agent-prompt');
  expect(element).not.toBeNull();
  act(() => setFieldValue(element as HTMLTextAreaElement, value, value.length));
}

function policySelect(scope: ParentNode, action: string): HTMLSelectElement {
  const element = scope.querySelector<HTMLSelectElement>(
    `[data-agent-permission-policy="${action}"]`,
  );
  expect(element, `policy select for ${action}`).not.toBeNull();
  return element as HTMLSelectElement;
}

function chooseSelect(element: HTMLSelectElement, value: string) {
  act(() => {
    element.value = value;
    element.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

function patternRows(scope: ParentNode): HTMLElement[] {
  return Array.from(scope.querySelectorAll<HTMLElement>('[data-agent-permission-row]'));
}

function patternInput(scope: ParentNode, index: number): HTMLInputElement {
  const row = scope.querySelector<HTMLElement>(`[data-agent-permission-row="${index}"]`);
  expect(row, `pattern row ${index}`).not.toBeNull();
  return row?.querySelector<HTMLInputElement>('.agents-permission-pattern-input') as HTMLInputElement;
}

function patternEffect(scope: ParentNode, index: number): HTMLSelectElement {
  const row = scope.querySelector<HTMLElement>(`[data-agent-permission-row="${index}"]`);
  expect(row, `pattern row ${index}`).not.toBeNull();
  return row?.querySelector<HTMLSelectElement>('.agents-permission-pattern-effect') as HTMLSelectElement;
}

function patternAction(scope: ParentNode, index: number): HTMLSelectElement {
  const row = scope.querySelector<HTMLElement>(`[data-agent-permission-row="${index}"]`);
  expect(row, `pattern row ${index}`).not.toBeNull();
  return row?.querySelector<HTMLSelectElement>('.agents-permission-pattern-action') as HTMLSelectElement;
}

function addPattern(scope: ParentNode) {
  const button = scope.querySelector<HTMLButtonElement>('[data-agent-permission-add]');
  expect(button, 'add pattern rule button').not.toBeNull();
  act(() => button?.click());
}

function clickButton(scope: ParentNode, selector: string) {
  const button = scope.querySelector<HTMLButtonElement>(selector);
  expect(button, selector).not.toBeNull();
  act(() => button?.click());
}

function submitWithShortcut(scope: ParentNode) {
  act(() => {
    scope
      .querySelector('form.agents-form')
      ?.dispatchEvent(
        new KeyboardEvent('keydown', {
          key: 'Enter',
          ctrlKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
  });
}

function renderPanel(rows: CustomAgentRow[], onSave = vi.fn(async (_input: CustomAgentInput) => null as string | null)) {
  const props: ComponentProps<typeof AgentsPanel> = {
    phase: 'ready',
    locked: false,
    overview: overview(rows),
    loading: false,
    error: null,
    models: MODELS,
    onRetry: vi.fn(),
    onSave,
    onDelete: vi.fn(async () => null),
  };
  act(() => {
    root.render(createElement(AgentsPanel, props));
  });
  return { onSave };
}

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

describe('AgentsPanel — per-agent permissions editor (T85)', () => {
  it('edits a global agent: action policy selects + pattern rows round-trip into the save payload', async () => {
    const { onSave } = renderPanel([]);
    clickButton(container, 'button.agents-add');
    // New agent defaults to Project: the narrowing hint is shown and Allow is disabled.
    expect(container.querySelector('[data-agent-permissions-narrow-hint]')?.textContent).toContain(
      'Project agents can only add Ask or Deny rules; Allow is available in global agents.',
    );
    expect(policySelect(container, 'shell').value).toBe('inherit');
    expect(Array.from(policySelect(container, 'shell').options).map((option) => option.value)).toEqual([
      'inherit',
      'allow',
      'ask',
      'deny',
    ]);
    expect(
      Array.from(policySelect(container, 'shell').options).find((option) => option.value === 'allow')
        ?.disabled,
    ).toBe(true);
    // Switch to Global: Allow becomes available and the project hint disappears.
    const globalRadio = container.querySelector<HTMLInputElement>(
      'input[name="agent-scope"][value="global"]',
    );
    act(() => globalRadio?.click());
    expect(container.querySelector('[data-agent-permissions-narrow-hint]')).toBeNull();
    expect(
      Array.from(policySelect(container, 'shell').options).find((option) => option.value === 'allow')
        ?.disabled,
    ).toBe(false);

    typeInto(container, 'agent-name', 'reviewer');
    typeInto(container, 'agent-description', 'Reviews changes safely');
    typePrompt(container, 'You review changes.');
    chooseSelect(policySelect(container, 'shell'), 'ask');
    chooseSelect(policySelect(container, 'edit'), 'deny');
    // Add pattern row 1: Shell `git *` → allow.
    addPattern(container);
    expect(patternRows(container)).toHaveLength(1);
    expect(patternAction(container, 0).value).toBe('shell');
    act(() => setFieldValue(patternInput(container, 0), 'git *', 5));
    chooseSelect(patternEffect(container, 0), 'allow');
    // Add pattern row 2: Read `**/*.env` → deny.
    addPattern(container);
    chooseSelect(patternAction(container, 1), 'read');
    act(() => setFieldValue(patternInput(container, 1), '**/*.env', 9));
    chooseSelect(patternEffect(container, 1), 'deny');
    // Add then remove a third row to prove remove works without touching others.
    addPattern(container);
    expect(patternRows(container)).toHaveLength(3);
    clickButton(container, '[data-agent-permission-row="2"] .agents-permission-remove');
    expect(patternRows(container)).toHaveLength(2);

    submitWithShortcut(container);
    await act(async () => {
      await Promise.resolve();
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    const payload = onSave.mock.calls[0]?.[0] as CustomAgentInput;
    expect(payload.scope).toBe('global');
    // Canonical action order: read, edit, … shell; policy `*` precedes patterns.
    expect(payload.permissions).toEqual([
      { action: 'read', pattern: '**/*.env', effect: 'deny' },
      { action: 'edit', pattern: '*', effect: 'deny' },
      { action: 'shell', pattern: '*', effect: 'ask' },
      { action: 'shell', pattern: 'git *', effect: 'allow' },
    ]);
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  it('project scope: Allow is disabled for selects and pattern rows, and switching to Project resets allow choices', () => {
    renderPanel([]);
    clickButton(container, 'button.agents-add');
    // Go Global, choose Allow for edit and add an Allow pattern row.
    const globalRadio = container.querySelector<HTMLInputElement>(
      'input[name="agent-scope"][value="global"]',
    );
    act(() => globalRadio?.click());
    chooseSelect(policySelect(container, 'edit'), 'allow');
    addPattern(container);
    chooseSelect(patternEffect(container, 0), 'allow');
    expect(policySelect(container, 'edit').value).toBe('allow');
    expect(patternEffect(container, 0).value).toBe('allow');

    // Back to Project: widening choices are reset, Ask/Deny choices survive.
    chooseSelect(policySelect(container, 'read'), 'ask');
    const projectRadio = container.querySelector<HTMLInputElement>(
      'input[name="agent-scope"][value="project"]',
    );
    act(() => projectRadio?.click());
    expect(container.querySelector('[data-agent-permissions-narrow-hint]')?.textContent).toContain(
      'Project agents can only add Ask or Deny rules',
    );
    expect(policySelect(container, 'edit').value).toBe('inherit');
    expect(policySelect(container, 'read').value).toBe('ask');
    expect(patternRows(container)).toHaveLength(0);
    // In Project, the Allow option is disabled on every policy select.
    for (const action of ['read', 'edit', 'glob', 'grep', 'shell', 'webfetch', 'subagent', 'mcp', 'browser']) {
      expect(
        Array.from(policySelect(container, action).options).find((option) => option.value === 'allow')
          ?.disabled,
        action,
      ).toBe(true);
    }
    // Add a fresh pattern row in Project: its Allow effect option is disabled.
    addPattern(container);
    expect(
      Array.from(patternEffect(container, 0).options).find((option) => option.value === 'allow')
        ?.disabled,
    ).toBe(true);
  });

  it('prefills an existing pattern map and preserves it when other fields change', async () => {
    const existing: AgentPermissionRule[] = [
      { action: 'edit', pattern: '*', effect: 'deny' },
      { action: 'shell', pattern: '*', effect: 'ask' },
      { action: 'shell', pattern: 'git *', effect: 'allow' },
      { action: 'webfetch', pattern: 'https://docs.rs/**', effect: 'allow' },
    ];
    const { onSave } = renderPanel([
      agent({
        permissions: existing,
        path: '/home/tester/.config/opencode-rs/agents/coach.md',
      }),
    ]);
    clickButton(container, 'button.agents-edit');
    expect(policySelect(container, 'edit').value).toBe('deny');
    expect(policySelect(container, 'shell').value).toBe('ask');
    expect(policySelect(container, 'webfetch').value).toBe('inherit');
    expect(patternRows(container)).toHaveLength(2);
    expect(patternInput(container, 0).value).toBe('git *');
    expect(patternEffect(container, 0).value).toBe('allow');
    expect(patternAction(container, 1).value).toBe('webfetch');
    expect(patternInput(container, 1).value).toBe('https://docs.rs/**');
    expect(patternEffect(container, 1).value).toBe('allow');
    // No project narrowing hint for a global row.
    expect(container.querySelector('[data-agent-permissions-narrow-hint]')).toBeNull();

    // Edit only the description: the whole permission map is sent back unchanged.
    typeInto(container, 'agent-description', 'Edited description');
    submitWithShortcut(container);
    await act(async () => {
      await Promise.resolve();
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect((onSave.mock.calls[0]?.[0] as CustomAgentInput).permissions).toEqual(existing);
  });

  it('shows inline validation for blank/invalid pattern rows and keeps the dialog open', async () => {
    const { onSave } = renderPanel([
      agent({ permissions: [{ action: 'shell', pattern: '*', effect: 'ask' }] }),
    ]);
    clickButton(container, 'button.agents-edit');
    addPattern(container);
    // Blank pattern row blocks save.
    submitWithShortcut(container);
    await act(async () => {
      await Promise.resolve();
    });
    expect(onSave).not.toHaveBeenCalled();
    expect(container.querySelector('#agent-permissions-error')?.textContent).toContain(
      'Rule 1: Enter a pattern for each permission rule',
    );
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    // Invalid glob shape is reported inline as well.
    act(() => setFieldValue(patternInput(container, 0), '[unclosed', 9));
    submitWithShortcut(container);
    await act(async () => {
      await Promise.resolve();
    });
    expect(onSave).not.toHaveBeenCalled();
    expect(container.querySelector('#agent-permissions-error')?.textContent).toContain(
      'not a valid permission pattern',
    );
    // Fixing the pattern clears the error and saves with the updated map.
    act(() => setFieldValue(patternInput(container, 0), 'git *', 5));
    chooseSelect(patternEffect(container, 0), 'allow');
    submitWithShortcut(container);
    await act(async () => {
      await Promise.resolve();
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    const payload = onSave.mock.calls[0]?.[0] as CustomAgentInput;
    expect(payload.permissions).toEqual([
      { action: 'shell', pattern: '*', effect: 'ask' },
      { action: 'shell', pattern: 'git *', effect: 'allow' },
    ]);
  });

  it('keeps a host save error inline (permissions not silently dropped)', async () => {
    const onSave = vi.fn(async (_input: CustomAgentInput) => '`[x` is not a valid permission pattern: bad glob' as string | null);
    renderPanel([agent()], onSave);
    clickButton(container, 'button.agents-edit');
    chooseSelect(policySelect(container, 'edit'), 'deny');
    submitWithShortcut(container);
    await act(async () => {
      await Promise.resolve();
    });
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.commands-form-error')?.textContent).toContain(
      'is not a valid permission pattern',
    );
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    expect(policySelect(container, 'edit').value).toBe('deny');
  });

  it('lists a concise permission summary badge and meta line only when permissions are set', () => {
    renderPanel([
      agent({
        name: 'guarded',
        permissions: [
          { action: 'edit', pattern: '*', effect: 'deny' },
          { action: 'shell', pattern: '*', effect: 'ask' },
          { action: 'shell', pattern: 'git *', effect: 'allow' },
        ],
      }),
      agent({ name: 'plain', permissions: [] }),
    ]);
    const guarded = container.querySelector<HTMLLIElement>('li.agents-row[data-agent-name="guarded"]');
    const plain = container.querySelector<HTMLLIElement>('li.agents-row[data-agent-name="plain"]');
    expect(guarded?.textContent).toContain('Permissions: 3 rules');
    expect(guarded?.querySelector('[data-agent-permission-summary]')?.textContent).toBe(
      'Permissions: Edit deny · Shell * ask + 1 pattern',
    );
    expect(plain?.textContent).not.toContain('Permissions: ');
    expect(plain?.querySelector('[data-agent-permission-summary]')).toBeNull();
    // The footnote no longer says permission is ignored.
    const footnote = container.querySelector('.agents-footnote')?.textContent ?? '';
    expect(footnote).not.toContain('ignored by the global permission engine');
    expect(footnote).toContain('per-agent');
    expect(footnote).toContain('project agents can only narrow');
  });
});
