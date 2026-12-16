// @vitest-environment jsdom
// T52 DOM-level tests: the read-only Custom subagents list under Settings →
// Models shows loaded definitions (name, description, scope, model override /
// Automatic, tool policy summary), the empty hint, and loader notices without
// disturbing the Title / Explore / General model selectors.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ModelsPanel } from '../components/SettingsPages';
import type { CustomAgentSetting, ModelDto } from '../contract';
import { DEFAULT_PREFERENCES } from '../lib/preferences';
import { modelDisplayName } from '../lib/format';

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

const CUSTOM_AGENTS: CustomAgentSetting[] = [
  {
    name: 'reviewer',
    description: 'Reviews diffs and reports findings',
    scope: 'project',
    model: null,
    tools: 'Only: read, glob, grep',
  },
  {
    name: 'writer',
    description: 'Writes release notes',
    scope: 'global',
    model: 'claude-sonnet-4-5',
    tools: 'Full toolset except subagent',
  },
];

const NOTICES = [
  'skipped custom agent `primary`: mode `primary` custom agents are not supported yet; only `subagent` and `all` definitions are invokable through the subagent tool',
];

function renderPanel(options?: {
  customAgents?: CustomAgentSetting[];
  notices?: string[];
}): { container: HTMLDivElement; root: Root } {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => {
    root.render(
      createElement(ModelsPanel, {
        models: MODELS,
        preferences: DEFAULT_PREFERENCES,
        onToggleModel: vi.fn(),
        onShowAllModels: vi.fn(),
        onSetProviderVisibility: vi.fn(),
        titleModel: null,
        titleModelReady: true,
        titleModelPending: false,
        titleModelError: null,
        subagentModel: null,
        subagentModelReady: true,
        subagentModelPending: false,
        subagentModelError: null,
        generalModel: null,
        generalModelReady: true,
        generalModelPending: false,
        generalModelError: null,
        modelBusy: false,
        locked: false,
        onSetTitleModel: vi.fn(),
        onSetSubagentModel: vi.fn(),
        onSetGeneralModel: vi.fn(),
        customAgents: options?.customAgents ?? CUSTOM_AGENTS,
        customAgentNotices: options?.notices ?? NOTICES,
      }),
    );
  });
  return { container, root };
}

describe('Settings → Models — Custom subagents list (T52)', () => {
  let mounted: { container: HTMLDivElement; root: Root } | null = null;

  beforeEach(() => {
    mounted = null;
  });

  afterEach(() => {
    if (mounted) {
      act(() => mounted?.root.unmount());
      mounted.container.remove();
      mounted = null;
    }
  });

  it('lists loaded agents with description, scope, model and tools summary and shows notices', () => {
    mounted = renderPanel();
    const section = mounted.container.querySelector('[data-testid="settings-custom-agents"]');
    expect(section).not.toBeNull();
    expect(section?.textContent).toContain('Custom subagents');
    expect(section?.textContent).toContain('2 loaded');

    const rows = Array.from(mounted.container.querySelectorAll('[data-custom-agent]'));
    expect(rows.map((row) => row.getAttribute('data-custom-agent'))).toEqual([
      'reviewer',
      'writer',
    ]);

    const reviewer = rows[0] as HTMLElement;
    expect(reviewer.textContent).toContain('reviewer');
    expect(reviewer.textContent).toContain('Reviews diffs and reports findings');
    expect(reviewer.textContent).toContain('Project');
    expect(reviewer.textContent).toContain('Model: Automatic');
    expect(reviewer.textContent).toContain('Tools: Only: read, glob, grep');

    const writer = rows[1] as HTMLElement;
    expect(writer.textContent).toContain('writer');
    expect(writer.textContent).toContain('Writes release notes');
    expect(writer.textContent).toContain('Global');
    expect(writer.textContent).toContain(`Model: ${modelDisplayName('claude-sonnet-4-5')}`);
    expect(writer.textContent).not.toContain('Model: Automatic');
    expect(writer.textContent).toContain('Tools: Full toolset except subagent');

    const notices = mounted.container.querySelector(
      '.settings-custom-agents-notices',
    ) as HTMLElement | null;
    expect(notices?.textContent).toContain('mode `primary` custom agents are not supported yet');
    expect(notices?.querySelectorAll('li')).toHaveLength(1);

    // The three role selectors are unchanged alongside the read-only list.
    for (const id of ['settings-title-model', 'settings-subagent-model', 'settings-general-model']) {
      const select = mounted.container.querySelector(`#${id}`) as HTMLSelectElement | null;
      expect(select, id).not.toBeNull();
      expect(select?.value).toBe('');
      expect(select?.options[0]?.textContent).toBe('Automatic');
    }
  });

  it('shows the add-a-markdown-file hint when no custom agents are loaded', () => {
    mounted = renderPanel({ customAgents: [], notices: [] });
    const section = mounted.container.querySelector('[data-testid="settings-custom-agents"]');
    expect(section?.textContent).toContain('0 loaded');
    expect(section?.textContent).toContain('Add .opencode/agents/<name>.md.');
    expect(mounted.container.querySelectorAll('[data-custom-agent]')).toHaveLength(0);
    expect(mounted.container.querySelector('.settings-custom-agents-notices')).toBeNull();
  });
});
