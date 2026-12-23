// @vitest-environment jsdom
// T60 DOM tests for the composer access-mode control and removal of the
// artificial Build/Plan flow: Ask default, 3-option radio menu with one-line
// descriptions, Accept all warning tint/dot, disabled while locked or on a
// legacy Explore session, and no Build/Plan dropdown or /plan /build slash
// commands in the composer UI.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Composer } from '../components/Composer';
import type { AccessMode } from '../lib/accessMode';
import { buildDesktopCommands } from '../lib/composer';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const COMMANDS = buildDesktopCommands(null);
const noop = () => {};

describe('Composer — per-chat access control (T60)', () => {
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

  interface Options {
    value?: string;
    accessMode?: AccessMode;
    mode?: 'build' | 'plan' | 'explore';
    locked?: boolean;
    lockedPlaceholder?: string;
    lockedStatus?: string;
    onAccessMode?: (next: AccessMode) => void;
  }

  function render(options: Options = {}): { onAccessMode: ReturnType<typeof vi.fn> } {
    const onAccessMode = vi.fn(options.onAccessMode ?? noop);
    const props = {
      value: options.value ?? '',
      onChange: noop,
      busy: false,
      cancelling: false,
      statusText: '',
      canSend: false,
      locked: options.locked ?? false,
      lockedPlaceholder: options.lockedPlaceholder,
      lockedStatus: options.lockedStatus,
      focusSignal: 0,
      mode: options.mode ?? 'build',
      accessMode: options.accessMode ?? 'ask',
      onAccessMode,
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
    };
    act(() => {
      root.render(createElement(Composer, props));
    });
    return { onAccessMode };
  }

  function trigger(): HTMLButtonElement | null {
    return container.querySelector<HTMLButtonElement>('[data-testid="composer-access-trigger"]');
  }

  function toolbarText(): string {
    return container.querySelector('.composer-toolbar')?.textContent ?? '';
  }

  it('shows Ask by default and has no Build/Plan dropdown, plan indicator or Show agent trace', () => {
    render();
    expect(trigger()?.textContent).toContain('Ask');
    expect(trigger()?.dataset.accessMode).toBe('ask');
    expect(trigger()?.getAttribute('aria-label')).toBe('Access mode: Ask');
    expect(trigger()?.getAttribute('aria-haspopup')).toBe('menu');
    expect(trigger()?.disabled).toBe(false);
    expect(container.querySelector('.composer-agent')).toBeNull();
    expect(container.querySelector('.composer-plan-indicator')).toBeNull();
    expect(toolbarText()).not.toContain('Build');
    expect(toolbarText()).not.toContain('Plan');
    // The control sits in the composer toolbar next to the model trigger.
    expect(trigger()?.closest('.composer-toolbar-main')).not.toBeNull();
    expect(container.querySelector('[data-testid="composer-model-button"]')).not.toBeNull();
  });

  it('opens a 3-option radio menu with labels + descriptions and applies a choice immediately', () => {
    const { onAccessMode } = render();
    act(() => {
      trigger()?.click();
    });
    const menu = container.querySelector('[role="menu"][aria-label="Access mode"]');
    expect(menu).not.toBeNull();
    const options = Array.from(
      container.querySelectorAll<HTMLButtonElement>('.composer-access-option'),
    );
    expect(options.map((option) => option.dataset.accessOption)).toEqual([
      'ask',
      'acceptEdits',
      'acceptAll',
    ]);
    expect(options.map((option) => option.getAttribute('aria-checked'))).toEqual([
      'true',
      'false',
      'false',
    ]);
    expect(options.map((option) => option.textContent)).toEqual([
      'AskPrompt before edits, shell and other actions.',
      'Accept editsAuto-allow file edits; still ask for shell and other actions.',
      'Accept allAuto-allow eligible actions. Paid classifications and one-time requests still ask. Deny rules still apply.',
    ]);
    act(() => {
      options[1]?.click();
    });
    expect(onAccessMode).toHaveBeenCalledTimes(1);
    expect(onAccessMode).toHaveBeenCalledWith('acceptEdits');
    // Choosing closes the menu; the App owns the rerender with the new mode.
    expect(container.querySelector('.composer-access-menu')).toBeNull();
  });

  it('marks Accept all with a warning tint/dot and checks the active radio', () => {
    render({ accessMode: 'acceptAll' });
    expect(trigger()?.textContent).toContain('Accept all');
    expect(trigger()?.dataset.accessMode).toBe('acceptAll');
    expect(trigger()?.closest('.composer-access')?.classList.contains('is-accept-all')).toBe(true);
    expect(container.querySelector('.composer-access-dot')).not.toBeNull();
    act(() => {
      trigger()?.click();
    });
    const options = Array.from(
      container.querySelectorAll<HTMLButtonElement>('.composer-access-option'),
    );
    expect(options.map((option) => option.getAttribute('aria-checked'))).toEqual([
      'false',
      'false',
      'true',
    ]);
    expect(trigger()?.getAttribute('title')).toContain('Auto-allow eligible actions. Paid classifications and one-time requests still ask. Deny rules still apply.');
  });

  it('keeps Accept edits as a quiet badge (label + shield-check icon, no warning tint/dot) (T74)', () => {
    render({ accessMode: 'acceptEdits' });
    expect(trigger()?.textContent).toContain('Accept edits');
    expect(trigger()?.dataset.accessMode).toBe('acceptEdits');
    expect(trigger()?.getAttribute('aria-label')).toBe('Access mode: Accept edits');
    expect(trigger()?.closest('.composer-access')?.classList.contains('is-accept-all')).toBe(false);
    expect(container.querySelector('.composer-access-dot')).toBeNull();
    expect(trigger()?.getAttribute('title')).toContain('Auto-allow file edits');
    // The badge itself is the quiet auto-accept status indicator (T74: no toast).
    expect(trigger()?.querySelector('svg')).not.toBeNull();
  });

  it('disables the control while the composer is locked (viewing another running session) and shows the T56 running note', () => {
    render({
      locked: true,
      lockedPlaceholder: 'A turn is running in another session…',
      lockedStatus: 'Turn running in “Other thread”',
    });
    expect(trigger()?.disabled).toBe(true);
    expect(container.querySelector<HTMLTextAreaElement>('.composer-input')?.placeholder).toBe(
      'A turn is running in another session…',
    );
    expect(container.querySelector('.composer-status')?.textContent).toContain(
      'Turn running in “Other thread”',
    );
    act(() => {
      trigger()?.click();
    });
    expect(container.querySelector('.composer-access-menu')).toBeNull();
  });

  it('keeps a legacy Explore session read-only: disabled control + Read-only note, no Plan indicator', () => {
    render({ mode: 'explore' });
    expect(trigger()?.disabled).toBe(true);
    expect(container.querySelector('.composer-readonly-note')?.textContent).toBe('Read-only');
    expect(trigger()?.getAttribute('title')).toBe('Explore subagent sessions run read-only');
    expect(container.querySelector('.composer-plan-indicator')).toBeNull();
    expect(container.querySelector('.composer-agent')).toBeNull();
  });

  it('supports keyboard navigation: ArrowDown opens and focuses the first radio, Escape closes and restores focus', async () => {
    render();
    const button = trigger();
    button?.focus();
    await act(async () => {
      button?.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }),
      );
      await new Promise((resolve) => setTimeout(resolve, 25));
    });
    expect(container.querySelector('.composer-access-menu')).not.toBeNull();
    const options = Array.from(
      container.querySelectorAll<HTMLButtonElement>('.composer-access-option'),
    );
    expect(document.activeElement).toBe(options[0]);
    await act(async () => {
      options[0]?.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }),
      );
    });
    expect(document.activeElement).toBe(options[1]);
    await act(async () => {
      options[1]?.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }),
      );
      await new Promise((resolve) => setTimeout(resolve, 25));
    });
    expect(container.querySelector('.composer-access-menu')).toBeNull();
    expect(document.activeElement).toBe(trigger());
  });

  it('offers no /plan or /build commands in the composer slash menu (still offers /compact and the rest)', () => {
    render({ value: '/' });
    const rows = Array.from(container.querySelectorAll('[role="option"]'));
    const texts = rows.map((row) => row.textContent ?? '');
    expect(rows.length).toBeGreaterThan(0);
    expect(texts.some((text) => text.includes('/compact'))).toBe(true);
    expect(texts.some((text) => text.includes('/cd') && text.includes('--reset'))).toBe(true);
    expect(texts.some((text) => /\/plan\b/.test(text))).toBe(false);
    expect(texts.some((text) => /\/build\b/.test(text))).toBe(false);
    // All desktop built-ins remain, none of them /plan or /build.
    expect(COMMANDS.map((command) => command.name)).toEqual([
      'compact',
      'undo',
      'redo',
      'new',
      'review',
      'init',
      'settings',
      'secret',
      'connect',
      'model',
      'agent',
      'rename',
      'export',
      'import',
      'open',
      'fork',
      'cd',
      'terminal',
      'mcp',
      'todos',
      'goal',
      'reload',
      'btw',
    ]);
  });
});
