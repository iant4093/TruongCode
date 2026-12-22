// @vitest-environment jsdom
// T57 DOM-level test: the composer `/` popup lists a connected MCP prompt with
// its MCP badge and argument hint, selecting it calls onCommand with the MCP
// payload (never sends), and the inline MCP hint renders the prompt, usage and
// argument validation error under the textarea.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Composer } from '../components/Composer';
import type { ComposerCommand, ComposerMcpPrompt } from '../contract';
import { buildDesktopCommands } from '../lib/composer';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MCP_PROMPT: ComposerMcpPrompt = {
  connection: 'first-client', command: 'demo:review',
  server: 'demo',
  name: 'review',
  title: 'Code Review',
  description: 'Review a topic with the demo server',
  arguments: [
    { name: 'topic', description: 'What to review', required: true },
    { name: 'style', description: 'short or long', required: false },
  ],
  hint: '<topic> [style]',
};

const COMMANDS = buildDesktopCommands({
  commands: [],
  files: [],
  skills: [],
  mcp_prompts: [MCP_PROMPT],
});

const noop = () => {};

describe('Composer — MCP prompt picker (T57)', () => {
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

  function render(overrides: {
    value: string;
    onCommand?: (command: ComposerCommand) => void;
    onSend?: () => void;
    mcpPromptHint?: { title: string; usage: string; error: string | null } | null;
  }) {
    const onCommand = overrides.onCommand ?? vi.fn();
    const onSend = overrides.onSend ?? vi.fn();
    act(() => {
      root.render(
        createElement(Composer, {
          value: overrides.value,
          onChange: noop,
          busy: false,
          cancelling: false,
          statusText: '',
          canSend: true,
          locked: false,
          focusSignal: 0,
          mode: 'build',
          accessMode: 'ask',
          onAccessMode: noop,
          modelId: 'test-model',
          models: [],
          modelBusy: false,
          modelPickerOpen: false,
          onOpenModelPicker: noop,
          historyCount: 0,
          historyCursor: null,
          historySignal: 0,
          onHistoryNavigate: noop,
          reasoningEffort: null,
          reasoningVariants: [],
          reasoningPending: false,
          onReasoningEffort: noop,
          workspacePath: '/work/demo',
          projectMenuOpen: false,
          projectDisabled: false,
          onOpenProjectMenu: noop,
          worktreeLabel: 'Worktrees',
          worktreeTitle: '',
          worktreeActive: false,
          worktreeMenuOpen: false,
          worktreeDisabled: false,
          onOpenWorktreeMenu: noop,
          commands: COMMANDS,
          files: [],
          skills: [],
          sessions: [],
          onCommand,
          onAttachError: noop,
          onSend,
          onQueue: noop,
          onSteer: noop,
          queuedCount: 0,
          onCancel: noop,
          attachments: [],
          onAttachmentsChange: noop,
          quotes: [],
          onRemoveQuote: noop,
          onClearQuotes: noop,
          mcpPromptHint: overrides.mcpPromptHint ?? null,
        }),
      );
    });
    return { onCommand, onSend };
  }

  it('lists the MCP prompt in the slash popup with an MCP badge and selects it without sending', () => {
    const { onCommand, onSend } = render({ value: '/de' });
    const rows = Array.from(container.querySelectorAll('[role="option"]'));
    const mcpRow = rows.find((row) => (row.textContent ?? '').includes('/demo:review'));
    expect(mcpRow).toBeTruthy();
    expect(mcpRow?.getAttribute('aria-label')).toBe('/demo:review');
    expect(mcpRow?.getAttribute('aria-description')).toBe(
      'Review a topic with the demo server · MCP · <topic> [style]',
    );
    const text = mcpRow?.textContent ?? '';
    expect(text).toContain('MCP');
    expect(text).toContain('Review a topic with the demo server');
    expect(text).toContain('<topic> [style]');

    act(() => {
      (mcpRow as HTMLElement).click();
    });
    expect(onCommand).toHaveBeenCalledTimes(1);
    const picked = (onCommand as ReturnType<typeof vi.fn>).mock.calls[0]?.[0] as ComposerCommand;
    expect(picked.mcp).toEqual(MCP_PROMPT);
    expect(picked.name).toBe('demo:review');
    expect(onSend).not.toHaveBeenCalled();
  });

  it('renders the inline MCP hint with usage and a live argument error', () => {
    render({
      value: '/demo:review ',
      mcpPromptHint: {
        title: 'demo/review',
        usage: '/demo:review <topic> [style]',
        error: '/demo:review needs topic. Usage: /demo:review <topic> [style]',
      },
    });
    // The trailing space closes the slash popup; the hint takes over.
    expect(container.querySelectorAll('[role="option"]')).toHaveLength(0);
    const hint = container.querySelector('[data-testid="composer-mcp-hint"]');
    expect(hint).not.toBeNull();
    const text = hint?.textContent ?? '';
    expect(text).toContain('MCP');
    expect(text).toContain('demo/review');
    expect(text).toContain('/demo:review <topic> [style]');
    expect(text).toContain('needs topic');
    expect(container.querySelector('.composer-mcp-hint.is-error')).not.toBeNull();
  });

  it('shows a clean hint without an error once arguments validate', () => {
    render({
      value: '/demo:review "src/app.ts"',
      mcpPromptHint: {
        title: 'demo/review',
        usage: '/demo:review <topic> [style]',
        error: null,
      },
    });
    const hint = container.querySelector('[data-testid="composer-mcp-hint"]');
    expect(hint?.textContent ?? '').toContain('demo/review');
    expect(hint?.textContent ?? '').toContain('/demo:review <topic> [style]');
    expect(container.querySelector('.composer-mcp-hint.is-error')).toBeNull();
  });
});
