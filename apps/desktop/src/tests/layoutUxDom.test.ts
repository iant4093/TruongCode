// @vitest-environment jsdom
// T61 DOM tests for the terminal toggle move: the composer toolbar no longer
// renders a terminal button, and the top-right session-actions Terminal toggle
// owns the label / pressed state / active tint / T54 keymap-driven shortcut &
// tooltip and forwards clicks to the toggle handler.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Composer } from '../components/Composer';
import { TerminalToggleButton } from '../components/TerminalToggleButton';
import { buildDesktopCommands } from '../lib/composer';
import { shortcutAria, shortcutHints } from '../lib/view';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const COMMANDS = buildDesktopCommands({
  commands: [],
  files: [],
  skills: [],
  mcp_prompts: [],
});

const noop = () => {};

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

describe('Composer — no terminal button (T61)', () => {
  function renderComposer() {
    act(() => {
      root.render(
        createElement(Composer, {
          value: '',
          onChange: noop,
          busy: false,
          cancelling: false,
          statusText: '',
          canSend: false,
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
          onCommand: noop,
          onAttachError: noop,
          onSend: noop,
          onQueue: noop,
          onSteer: noop,
          queuedCount: 0,
          onCancel: noop,
          attachments: [],
          onAttachmentsChange: noop,
          quotes: [],
          onRemoveQuote: noop,
          onClearQuotes: noop,
          mcpPromptHint: null,
          ariaShortcuts: { toggleTerminal: 'Meta+J Control+`' },
        }),
      );
    });
  }

  it('keeps the toolbar but renders no composer terminal button or terminal shortcut', () => {
    renderComposer();
    expect(container.querySelector('.composer-toolbar')).toBeTruthy();
    expect(container.querySelector('[aria-label="Add to prompt"]')).toBeTruthy();
    expect(container.querySelector('[data-testid="composer-terminal-button"]')).toBeNull();
    expect(container.querySelector('.composer-terminal')).toBeNull();
    expect(container.querySelector('[data-terminal-toggle]')).toBeNull();
    expect(container.querySelector('[aria-label="Show terminal"]')).toBeNull();
    expect(container.querySelector('[aria-label="Hide terminal"]')).toBeNull();
    // The terminal chord is no longer advertised anywhere inside the composer.
    const withTerminalShortcut = Array.from(container.querySelectorAll('[aria-keyshortcuts]')).filter(
      (node) => (node.getAttribute('aria-keyshortcuts') ?? '').includes('Meta+J'),
    );
    expect(withTerminalShortcut).toHaveLength(0);
  });
});

describe('TerminalToggleButton — top-right session action (T61)', () => {
  function renderButton(open: boolean, shortcut: string, ariaShortcut?: string) {
    const onToggle = vi.fn();
    act(() => {
      root.render(
        createElement(TerminalToggleButton, { open, shortcut, ariaShortcut, onToggle }),
      );
    });
    const button = container.querySelector<HTMLButtonElement>('[data-terminal-toggle]');
    if (button === null) throw new Error('Missing terminal toggle button');
    return { button, onToggle };
  }

  it('renders the closed state with label, pressed=false, hint and title', () => {
    const { button, onToggle } = renderButton(false, '⌘J', 'Meta+J Control+`');
    expect(button.className).toContain('icon-button');
    expect(button.className).toContain('topbar-action');
    expect(button.className).toContain('terminal-trigger');
    expect(button.className).not.toContain('is-active');
    expect(button.getAttribute('aria-label')).toBe('Show terminal');
    expect(button.getAttribute('aria-pressed')).toBe('false');
    expect(button.getAttribute('aria-keyshortcuts')).toBe('Meta+J Control+`');
    expect(button.getAttribute('title')).toBe('Show terminal (⌘J)');
    expect(button.querySelector('svg')).toBeTruthy();

    act(() => button.click());
    expect(onToggle).toHaveBeenCalledTimes(1);
  });

  it('renders the open state with the active tint, Hide label and pressed=true', () => {
    const { button } = renderButton(true, '⌘J', 'Meta+J Control+`');
    expect(button.className).toContain('is-active');
    expect(button.getAttribute('aria-label')).toBe('Hide terminal');
    expect(button.getAttribute('aria-pressed')).toBe('true');
    expect(button.getAttribute('title')).toBe('Hide terminal (⌘J)');
  });

  it('follows the effective T54 keymap for a rebound and an unbound terminal action', () => {
    const rebound = { toggleTerminal: ['Mod+Alt+J'] };
    const hints = shortcutHints(true, rebound);
    const aria = shortcutAria(true, rebound);
    expect(hints.terminal).toBe('⌥⌘J');
    expect(aria.toggleTerminal).toBe('Meta+Alt+J');
    const bound = renderButton(false, hints.terminal, aria.toggleTerminal);
    expect(bound.button.getAttribute('aria-keyshortcuts')).toBe('Meta+Alt+J');
    expect(bound.button.getAttribute('title')).toBe('Show terminal (⌥⌘J)');

    const unboundHints = shortcutHints(true, { toggleTerminal: [] });
    const unboundAria = shortcutAria(true, { toggleTerminal: [] });
    expect(unboundHints.terminal).toBe('');
    expect(unboundAria.toggleTerminal).toBeUndefined();
    const unbound = renderButton(false, unboundHints.terminal, unboundAria.toggleTerminal);
    expect(unbound.button.hasAttribute('aria-keyshortcuts')).toBe(false);
    expect(unbound.button.getAttribute('title')).toBe('Show terminal');
  });
});
