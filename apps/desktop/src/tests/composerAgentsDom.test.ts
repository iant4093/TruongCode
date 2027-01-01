// @vitest-environment jsdom
// T65 DOM tests for the composer custom-primary agent picker and the `@`
// popup Agents group:
//  * picker hidden when no custom primary agents are loaded;
//  * visible with Build + custom primary options (name/description/model badge),
//    role=menu / menuitemradio, keyboard Arrow/Home/End/Enter/Esc, disabled
//    while busy / locked / Explore / pending;
//  * `@` popup Agents group selects the chat's agent (onAgent) without
//    inserting a stray `@token`, clears the typed query and closes the popup.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { domOverlayOpen } from '../lib/browser';
import { Composer } from '../components/Composer';
import type { AgentOption, ComposerSkill, HomeSession, ModelDto } from '../contract';
import { model } from './fixtures';
import { buildDesktopCommands } from '../lib/composer';
import { effectiveKeymap, type KeymapOverrides } from '../lib/keymap';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const COMMANDS = buildDesktopCommands(null);
const noop = () => {};

const AGENTS: AgentOption[] = [
  {
    name: 'coach',
    description: 'Coaches replies with a custom prompt',
    scope: 'project',
    mode: 'primary',
    model: null,
    tools: 'Only: read, glob, subagent',
  },
  {
    name: 'reviewer',
    description: 'Reviews diffs and reports findings',
    scope: 'global',
    mode: 'all',
    model: 'claude-sonnet-4-5',
    tools: 'Only: read, glob, grep',
  },
];

const SKILLS: ComposerSkill[] = [
  {
    id: 'release-notes',
    name: 'Release notes',
    description: 'Write release notes',
    scope: 'project',
    path: '.opencode/skills/release-notes/SKILL.md',
  },
];

const SESSIONS: HomeSession[] = [
  {
    id: '550e8400-e29b-41d4-a716-446655440000',
    parent_id: null,
    title: 'Release checklist',
    mode: 'build',
    model_id: 'test-model',
    workspace_path: '/work/demo',
    created_at: 1_700_000_000_000,
    updated_at: 1_700_000_000_500,
  },
];

describe('Composer — custom primary agent picker + @agents (T65)', () => {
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
    models?: ModelDto[];
    modelId?: string;
    value?: string;
    onChange?: (next: string) => void;
    agents?: AgentOption[];
    agent?: string;
    onAgent?: (agentId: string) => void;
    busy?: boolean;
    statusText?: string;
    todo?: boolean;
    goal?: boolean;
    onBackgroundShells?: () => void;
    backgroundShellKey?: string;
    backgroundShellLaunch?: number | null;
    backgroundShellShortcut?: boolean;
    backgroundShellPending?: boolean;
    onCancel?: () => void;
    locked?: boolean;
    mode?: 'build' | 'plan' | 'explore';
    agentPending?: boolean;
    modePending?: boolean;
    cycleAgentHint?: string;
    files?: string[];
    skills?: ComposerSkill[];
    sessions?: HomeSession[];
    ariaShortcuts?: Record<string, string>;
    keys?: KeymapOverrides;
    canSend?: boolean;
    followUpBehavior?: 'queue' | 'steer';
  }

  function render(options: Options = {}) {
    const onAgent = vi.fn(options.onAgent ?? noop);
    const onChange = vi.fn(options.onChange ?? noop);
    const onSend = vi.fn(), onQueue = vi.fn(), onSteer = vi.fn();
    const props = {
      value: options.value ?? '',
      onChange,
      busy: options.busy ?? false,
      cancelling: false,
      statusText: options.statusText ?? '',
      goalIndicator: options.goal && createElement('button', { className: 'goal-indicator' }, 'Goal'),
      todoIndicator: options.todo && createElement('button', { className: 'todo-indicator' }, 'Tasks'),
      canSend: options.canSend ?? false,
      locked: options.locked ?? false,
      focusSignal: 0,
      mode: options.mode ?? 'build',
      agents: options.agents ?? [],
      agent: options.agent ?? 'build',
      onAgent,
      agentPending: options.agentPending ?? false,
      modePending: options.modePending ?? false,
      cycleAgentHint: options.cycleAgentHint ?? '',
      accessMode: 'ask' as const,
      onAccessMode: noop,
      modelId: options.modelId ?? 'test-model',
      models: options.models ?? [],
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
      files: options.files ?? [],
      skills: options.skills ?? [],
      sessions: options.sessions ?? [],
      onCommand: noop,
      onAttachError: noop,
      ariaShortcuts: options.ariaShortcuts,
      keymap: effectiveKeymap(options.keys ?? {}, false),
      followUpBehavior: options.followUpBehavior,
      onSend,
      onQueue,
      onSteer,
      queuedCount: 0,
      onBackgroundShells: options.onBackgroundShells,
      backgroundShellKey: options.backgroundShellKey,
      backgroundShellLaunch: options.backgroundShellLaunch,
      backgroundShellShortcut: options.backgroundShellShortcut,
      backgroundShellPending: options.backgroundShellPending,
      onCancel: options.onCancel ?? noop,
      attachments: [],
      onAttachmentsChange: noop,
      quotes: [],
      onRemoveQuote: noop,
      onClearQuotes: noop,
    };
    act(() => {
      root.render(createElement(Composer, props));
    });
    return { onAgent, onChange, onSend, onQueue, onSteer };
  }

  it('keeps a brief release name and its exact route after switching and drops stale metadata', () => {
    const release = { name: 'Nébuleuse 4', family: 'sky', released: '2025-03-04' };
    const first = model({ id: 'opaque-first', provider: 'openai', release });
    const second = model({ id: 'opaque-second', provider: 'openai', release });
    const button = () => container.querySelector<HTMLButtonElement>('[data-testid="composer-model-button"]')!;
    for (const modelId of [first.id, second.id]) {
      render({ models: [first, second], modelId });
      expect(button().textContent).toBe('OpenAI / ' + release.name);
      expect(button().getAttribute('aria-description')).toBe(modelId);
      expect(button().title).toBe('OpenAI / ' + release.name + ' · ' + modelId);
    }
    render({ models: [first, { ...second, release: undefined }], modelId: second.id });
    expect(button().title).toContain(second.id);
    expect(button().textContent).not.toContain(release.name);
    render({ models: [first], modelId: second.id });
    expect(button().title).not.toContain(release.name);
    expect(button().getAttribute('aria-description')).toBe(second.id);
  });

  it('lets supported engines fit a prompt without forced layout during edits, IME and resize', () => {
    const supports = vi.fn(() => true);
    vi.stubGlobal('CSS', { supports });
    try {
      render({ value: 'One' });
      const input = container.querySelector('textarea')!;
      const measured = vi.fn(() => 75);
      Object.defineProperty(input, 'scrollHeight', { get: measured });
      input.focus();
      act(() => { input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
      const { onSend } = render({ value: 'One\n日本語\nThree', canSend: true });
      input.setSelectionRange(4, 7, 'backward');
      act(() => {
        window.dispatchEvent(new Event('resize'));
        input.dispatchEvent(new KeyboardEvent('keydown', {
          bubbles: true, key: 'Enter', isComposing: true, cancelable: true,
        }));
        input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
      });
      expect(supports).toHaveBeenCalledWith('field-sizing', 'content');
      expect(input.hasAttribute('data-native-size')).toBe(true);
      expect(input.style.height).toBe('');
      expect(input.style.overflowY).toBe('');
      expect(measured).not.toHaveBeenCalled();
      expect(input.value).toBe('One\n日本語\nThree');
      expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([4, 7, 'backward']);
      expect(document.activeElement).toBe(input);
      expect(onSend).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('fits and shrinks older WebView fields when the dock changes width, ignoring height-only notifications', () => {
    let changeWidth!: (width: number) => void;
    const disconnected = vi.fn();
    class Resize {
      constructor(private callback: ResizeObserverCallback) {}
      observe(target: Element) {
        if (target.classList.contains('composer-card')) {
          changeWidth = (width) => {
            const entry = { target, contentRect: new DOMRect(0, 0, width, 200) } as ResizeObserverEntry;
            this.callback([entry], this);
          };
        }
      }
      unobserve() {}
      disconnect() { disconnected(); }
    }
    vi.stubGlobal('CSS', { supports: () => false });
    vi.stubGlobal('ResizeObserver', Resize);
    try {
      render({ value: 'Short' });
      const input = container.querySelector('textarea')!;
      expect(input.style.height).toBe('46px');
      expect(input.hasAttribute('data-native-size')).toBe(false);
      const measured = vi.fn(() => 96);
      Object.defineProperty(input, 'scrollHeight', { get: measured });
      input.focus();
      input.setSelectionRange(1, 4);
      act(() => changeWidth(430));
      expect(input.style.height).toBe('96px');
      expect(input.style.overflowY).toBe('hidden');
      act(() => changeWidth(430));
      expect(measured).toHaveBeenCalledOnce();
      measured.mockReturnValue(500);
      act(() => changeWidth(240));
      expect(input.style.height).toBe('192px');
      expect(input.style.overflowY).toBe('auto');
      expect([input.selectionStart, input.selectionEnd]).toEqual([1, 4]);
      measured.mockReturnValue(34);
      render({ value: 'S' });
      expect(input.style.height).toBe('46px');
      expect(input.style.overflowY).toBe('hidden');
      measured.mockReturnValue(73);
      act(() => { window.dispatchEvent(new Event('resize')); });
      expect(input.style.height).toBe('73px');
      act(() => root.render(null));
      expect(disconnected).toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  const trigger = () =>
    container.querySelector<HTMLButtonElement>('[data-testid="composer-agent-trigger"]');
  const menu = () => container.querySelector<HTMLElement>('[role="menu"][aria-label="Agent"]');
  const options = () =>
    Array.from(container.querySelectorAll<HTMLButtonElement>('[data-agent-option]'));

  async function flush() {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 25));
    });
  }

  it('keeps the built-in route reachable while protecting a missing saved name against accidental activation', async () => {
    const { onAgent } = render({ agents: [], agent: 'private-route', value: 'Draft' });
    const control = trigger()!;
    expect(control.getAttribute('aria-label')).toBe('Agent: Unavailable');
    expect(control.hasAttribute('data-agent')).toBe(false);
    act(() => { control.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true })); });
    await flush();
    expect(options().map(button => button.dataset.agentOption)).toEqual(['build']);
    expect(container.innerHTML).not.toContain('private-route');
    expect(options()[0].getAttribute('aria-checked')).toBe('false');
    expect(document.activeElement).toBe(options()[0]);
    for (const flags of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
      const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...flags });
      act(() => { options()[0].dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
      expect(onAgent).not.toHaveBeenCalled();
    }
    act(() => {
      options()[0].dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    expect(onAgent.mock.calls).toEqual([['build']]);
    expect(menu()).toBeNull();
  });

  it('hides the picker entirely when no custom primary agents are loaded', () => {
    render({ agents: [] });
    expect(trigger()).toBeNull();
    expect(container.querySelector('.composer-agent')).toBeNull();
    expect(menu()).toBeNull();
    // No fake Build control or mode drift: the toolbar still has the model
    // trigger and access control only.
    expect(container.querySelector('[data-testid="composer-model-button"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="composer-access-trigger"]')).not.toBeNull();
    expect(container.querySelector('.composer-toolbar')?.textContent ?? '').not.toContain('Agent');
  });

  it('shows Build + custom primary options with name, description and model badges', () => {
    render({
      agents: AGENTS,
      agent: 'build',
      cycleAgentHint: '⌘.',
      ariaShortcuts: { cycleAgent: 'Meta+.' },
    });
    const control = trigger();
    expect(control).not.toBeNull();
    expect(control?.textContent).toContain('Build');
    expect(control?.getAttribute('aria-label')).toBe('Agent: Build');
    expect(control?.getAttribute('aria-haspopup')).toBe('menu');
    expect(control?.getAttribute('aria-expanded')).toBe('false');
    expect(control?.getAttribute('aria-keyshortcuts')).toBe('Meta+.');
    expect(control?.getAttribute('data-agent')).toBe('build');
    expect(control?.title).toContain('Switch agent (⌘.)');
    expect(control?.disabled).toBe(false);
    // Picker sits in the composer toolbar before the model trigger.
    const main = control?.closest('.composer-toolbar-main');
    expect(main).not.toBeNull();
    const order = Array.from(main?.querySelectorAll('button') ?? []).map(
      (button) => button.getAttribute('data-testid') ?? button.className,
    );
    expect(order.indexOf('composer-agent-trigger')).toBeLessThan(
      order.indexOf('composer-model-button'),
    );

    act(() => control?.click());
    expect(control?.getAttribute('aria-expanded')).toBe('true');
    expect(menu()).not.toBeNull();
    const rows = options();
    expect(rows.map((row) => row.getAttribute('data-agent-option'))).toEqual([
      'build',
      'coach',
      'reviewer',
    ]);
    expect(rows.every((row) => row.getAttribute('role') === 'menuitemradio')).toBe(true);
    expect(rows.map((row) => row.getAttribute('aria-checked'))).toEqual(['true', 'false', 'false']);
    expect(rows[0]?.textContent).toContain('Build');
    expect(rows[0]?.textContent).toContain('Default');
    expect(rows[0]?.textContent).toContain('full toolset');
    expect(rows[1]?.textContent).toContain('coach');
    expect(rows[1]?.textContent).toContain('Automatic');
    expect(rows[1]?.textContent).toContain('Coaches replies with a custom prompt');
    expect(rows[2]?.textContent).toContain('reviewer');
    expect(rows[2]?.textContent).toContain('Claude Sonnet 4.5');
    expect(rows[2]?.textContent).toContain('Reviews diffs and reports findings');

    // Selecting a custom agent calls onAgent and closes the menu (App handles
    // the real persisted switch + effective model). Fresh mount so the new
    // spy is the one bound to the picker.
    act(() => root.unmount());
    root = createRoot(container);
    const { onAgent } = render({
      agents: AGENTS,
      agent: 'build',
      cycleAgentHint: '⌘.',
      ariaShortcuts: { cycleAgent: 'Meta+.' },
    });
    act(() => trigger()?.click());
    act(() => options()[1]?.click());
    expect(onAgent).toHaveBeenCalledTimes(1);
    expect(onAgent).toHaveBeenCalledWith('coach');
    expect(menu()).toBeNull();
  });

  it('marks the selected custom agent and supports Arrow/Home/End/Enter/Esc keyboard navigation', async () => {
    const { onAgent } = render({ agents: AGENTS, agent: 'reviewer', cycleAgentHint: '⌘.' });
    const control = trigger()!;
    expect(control.textContent).toContain('reviewer');
    expect(control.getAttribute('aria-label')).toBe('Agent: reviewer');
    expect(control.title).toContain('reviewer agent');

    // ArrowDown opens the menu and focuses the currently selected option.
    act(() => {
      control.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    });
    await flush();
    expect(menu()).not.toBeNull();
    expect(options()[2]?.getAttribute('aria-checked')).toBe('true');
    expect(document.activeElement).toBe(options()[2]);

    // ArrowDown wraps to Build; ArrowUp returns to reviewer; Home/End edges.
    act(() => {
      menu()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    });
    expect(document.activeElement).toBe(options()[0]);
    act(() => {
      menu()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'End', bubbles: true }));
    });
    expect(document.activeElement).toBe(options()[2]);
    act(() => {
      menu()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true }));
    });
    expect(document.activeElement).toBe(options()[1]);
    act(() => {
      menu()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Home', bubbles: true }));
    });
    expect(document.activeElement).toBe(options()[0]);

    // Enter activates the focused menuitemradio (coach after one ArrowDown).
    act(() => {
      menu()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
    });
    expect(document.activeElement).toBe(options()[1]);
    act(() => {
      menu()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    expect(onAgent).toHaveBeenCalledWith('coach');
    expect(menu()).toBeNull();

    // Esc closes without selecting and returns focus to the trigger.
    await flush();
    act(() => trigger()?.click());
    await flush();
    expect(menu()).not.toBeNull();
    act(() => {
      menu()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    await flush();
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(trigger());
    expect(onAgent).toHaveBeenCalledTimes(1);

    // Trigger ArrowUp opens with the selected option focused; Escape on the
    // trigger itself closes an open menu.
    act(() => {
      trigger()?.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true }));
    });
    await flush();
    expect(menu()).not.toBeNull();
    act(() => {
      trigger()?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    await flush();
    expect(menu()).toBeNull();
  });

  it('keeps a long agent list below window controls and hides the native page only while the menu is open', async () => {
    const name = 'workspace-implementation-review';
    container.className = 'workspace panel-shell';
    vi.spyOn(container, 'getBoundingClientRect').mockReturnValue(new DOMRect(200, 48, 280, 312));
    const { onAgent } = render({
      agents: [{ ...AGENTS[0], name, description: 'Long description '.repeat(12) }, ...AGENTS], agent: name,
    });
    const button = trigger()!;
    button.style.setProperty('--ui-zoom', '1.2');
    let rect = new DOMRect(352, 260, 32, 34);
    vi.spyOn(button, 'getBoundingClientRect').mockImplementation(() => rect);
    vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(480);
    vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(360);
    expect(button.getAttribute('aria-label')).toBe('Agent: ' + name);
    expect(domOverlayOpen(document)).toBe(false);
    act(() => button.click());
    await flush();
    expect(domOverlayOpen(document)).toBe(true);
    const style = menu()!.style;
    const pixels = (value: string) => Number.parseFloat(value) * 1.2;
    expect(pixels(style.left) + pixels(style.width)).toBeLessThan(480);
    expect(360 - pixels(style.bottom) - pixels(style.maxHeight)).toBeGreaterThan(48);
    expect(pixels(style.maxHeight)).toBeGreaterThan(140);
    expect(document.activeElement).toBe(options()[1]);
    rect = new DOMRect(16, 66, 32, 34);
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(style.bottom).toBe('');
    expect(pixels(style.top)).toBeGreaterThan(100);
    expect(pixels(style.top) + pixels(style.maxHeight)).toBeLessThan(360);
    act(() => { menu()!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    await flush();
    expect(domOverlayOpen(document)).toBe(false);
    expect(document.activeElement).toBe(button);
    expect(onAgent).not.toHaveBeenCalled();
  });

  it('reserves the shortcut row through tool updates and delayed shell actions without hiding goal or task controls', async () => {
    const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
    const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
    const css = readFileSync(resolve(expect.getState().testPath!, '../../styles/workbench.css'), 'utf8');
    const style = document.createElement('style');
    // jsdom has no container geometry. Apply the narrow layout to actual composer controls.
    const layout = (width: number) => {
      style.textContent = [...css.matchAll(/@container shell-status \(max-width: (\d+)px\) \{([\s\S]*?)\n\}/g)]
        .filter(([, limit]) => width <= Number(limit)).map(([, , rules]) => rules).join('\n');
    };
    layout(390);
    document.head.append(style);
    const hint = () => container.querySelector<HTMLElement>('.composer-hint')!;
    const status = () => container.querySelector<HTMLElement>('.composer-status')!;
    try {
      const value = 'Do not replace this draft';
      for (const statusText of ['Thinking…', 'Preparing tool call · 32 KiB', '2 agents running', 'Responding…']) {
        render({ value, busy: true, statusText });
        expect(getComputedStyle(hint()).flexBasis).toBe('100%');
        expect(hint().title).toBe(hint().textContent);
        expect(status().textContent).toBe(statusText);
        expect(status().querySelector('span:last-child')?.getAttribute('title')).toBe(statusText);
        expect(container.querySelector('textarea')?.value).toBe(value);
      }
      const shell = { onBackgroundShells: noop, backgroundShellLaunch: Date.now() - 2000 };
      render({ value, busy: true, ...shell });
      expect(getComputedStyle(hint()).flexBasis).toBe('100%');
      expect(container.querySelector('.background-shell-hint')?.getAttribute('aria-keyshortcuts')).toBe('Control+B');
      for (const controls of [{}, shell]) {
        render({ value, busy: true, todo: true, ...controls });
        expect(getComputedStyle(container.querySelector('.todo-indicator')!).flexGrow).toBe('1');
      }
      for (const options of [{ todo: true }, { goal: true }, { todo: true, goal: true }]) {
        render({ value, busy: true, ...options });
        expect(getComputedStyle(hint()).flexBasis).not.toBe('100%');
        expect(container.querySelectorAll('.goal-indicator, .todo-indicator, .background-shell-hint'))
          .toHaveLength(options.goal && options.todo ? 2 : 1);
      }
      for (const backgroundShellShortcut of [true, false]) {
        render({ value, busy: true, goal: true, todo: true, ...shell, backgroundShellShortcut });
        expect(getComputedStyle(hint()).display).toBe('none');
        const action = container.querySelector<HTMLElement>('.background-shell-hint')!;
        expect(action.getAttribute('aria-label')).toBe('Move to background');
        expect(action.querySelector('kbd')?.textContent).toBe(backgroundShellShortcut ? 'Ctrl+B' : undefined);
        expect(container.querySelectorAll('.goal-indicator, .todo-indicator')).toHaveLength(2);
        layout(300);
        expect(getComputedStyle(action.querySelector(backgroundShellShortcut ? 'kbd' : 'svg')!).display).not.toBe('none');
      }
    } finally {
      style.remove();
    }
  });

  it('delays only the hint, preserves a live deadline and never reuses a retired gesture', () => {
    vi.useFakeTimers();
    try {
      const hint = () => container.querySelector<HTMLButtonElement>('.background-shell-hint');
      const icon = () => container.querySelector<HTMLButtonElement>('[aria-label="Move commands to background"]');
      const advance = (ms: number) => act(() => { vi.advanceTimersByTime(ms); });
      const onBackgroundShells = vi.fn();
      const options = { busy: true, onBackgroundShells, backgroundShellKey: 'owner-a',
        backgroundShellLaunch: Date.now() - 300 };
      render(options);
      expect(icon()?.getAttribute('aria-keyshortcuts')).toBe('Control+B');
      advance(699);
      expect(hint()).toBeNull();
      render({ ...options, value: 'Preserved draft' });
      advance(1);
      const first = hint()!;
      expect(first.textContent).toContain('Move to background');
      expect(first.querySelector('kbd')?.textContent).toBe('Ctrl+B');
      expect(first.type).toBe('button');
      const staleIcon = icon()!;
      const next = { ...options, backgroundShellKey: 'owner-b', backgroundShellLaunch: null };
      render(next);
      expect(hint()).toBeNull();
      act(() => { first.click(); staleIcon.click(); });
      expect(onBackgroundShells).not.toHaveBeenCalled();
      advance(950);
      render({ ...next, locked: true });
      advance(400);
      expect(hint()).toBeNull();
      expect(icon()?.disabled).toBe(true);
      render({ ...next, backgroundShellShortcut: false });
      advance(999);
      expect(hint()).toBeNull();
      advance(1);
      expect(hint()?.querySelector('kbd')).toBeNull();
      expect(icon()?.title).not.toContain('Ctrl+B');
      expect(hint()?.hasAttribute('aria-keyshortcuts')).toBe(false);
      act(() => hint()!.click());
      expect(onBackgroundShells).toHaveBeenCalledTimes(1);
      render({ ...next, backgroundShellPending: true });
      expect(hint()?.disabled).toBe(true);
      expect(icon()?.disabled).toBe(true);
      render({ busy: false });
      expect(hint()).toBeNull();
      expect(icon()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(['steer', 'queue'] as const)('labels compact running controls and keeps %s separate from background and Stop', (behavior) => {
    const onBackgroundShells = vi.fn();
    const onCancel = vi.fn();
    const { onSend, onQueue, onSteer } = render({
      value: 'Follow up', agents: AGENTS, busy: true, followUpBehavior: behavior,
      onBackgroundShells, onCancel,
    });
    const controls = [...container.querySelectorAll<HTMLButtonElement>('.composer-actions button')];
    expect(controls.map(button => button.getAttribute('aria-label'))).toEqual([
      'Move commands to background', behavior === 'steer' ? 'Steer the running turn' : 'Queue follow-up', 'Stop',
    ]);
    expect(controls.every(button => button.type === 'button' && !button.disabled)).toBe(true);
    expect(controls[1].getAttribute('aria-keyshortcuts')).toContain('Enter');
    expect(controls[1].title.includes('continue in the background')).toBe(behavior === 'steer');
    expect(container.querySelector('.composer-model-trigger')?.getAttribute('aria-label')).toContain('Model:');
    expect(container.querySelector('.composer-access-trigger')?.getAttribute('aria-label')).toBe('Access mode: Ask');
    act(() => controls[0].click());
    expect(onBackgroundShells).toHaveBeenCalledTimes(1);
    expect(onQueue).not.toHaveBeenCalled();
    expect(onSteer).not.toHaveBeenCalled();
    expect(onCancel).not.toHaveBeenCalled();
    act(() => controls[1].click());
    expect(behavior === 'steer' ? onSteer : onQueue).toHaveBeenCalledTimes(1);
    expect(behavior === 'steer' ? onQueue : onSteer).not.toHaveBeenCalled();
    act(() => controls[2].click());
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onSend).not.toHaveBeenCalled();
  });

  it('disables the picker while busy, locked, pending or in a read-only Explore session', () => {
    const cases: Array<{ label: string; options: Options; title: string }> = [
      {
        label: 'busy',
        options: { busy: true },
        title: 'Finish the running turn before switching agents.',
      },
      {
        label: 'locked',
        options: { locked: true },
        title: 'The workspace is busy',
      },
      {
        label: 'explore',
        options: { mode: 'explore' },
        title: 'Explore sessions run read-only',
      },
      {
        label: 'agentPending',
        options: { agentPending: true },
        title: 'Switching agent…',
      },
      {
        label: 'modePending',
        options: { modePending: true },
        title: 'Switching mode…',
      },
    ];
    for (const entry of cases) {
      render({ agents: AGENTS, agent: 'build', ...entry.options });
      const control = trigger();
      expect(control, entry.label).not.toBeNull();
      expect(control?.disabled, entry.label).toBe(true);
      expect(control?.title, entry.label).toBe(entry.title);
      // A disabled trigger never opens the menu, even via click.
      act(() => control?.click());
      expect(menu(), entry.label).toBeNull();
      act(() => root.unmount());
      root = createRoot(container);
    }
  });

  it('renders the @ popup Agents group between Skills and Sessions, and selecting an agent sets it without a stray token', () => {
    const { onAgent, onChange } = render({
      value: '@',
      agents: AGENTS,
      files: ['README.md'],
      skills: SKILLS,
      sessions: SESSIONS,
    });
    const listbox = container.querySelector('[role="listbox"]');
    expect(listbox).not.toBeNull();
    expect(listbox?.getAttribute('aria-label')).toBe('Mention skills, agents, sessions and files');
    const sections = Array.from(container.querySelectorAll('.composer-popup-section-label')).map(
      (label) => label.textContent,
    );
    expect(sections).toEqual(['Skills', 'Agents', 'Sessions', 'Files']);

    const agentRows = Array.from(
      container.querySelectorAll<HTMLElement>('[data-mention-kind="agent"]'),
    );
    expect(agentRows.map((row) => row.getAttribute('data-agent-id'))).toEqual([
      'coach',
      'reviewer',
    ]);
    expect(agentRows[0]?.textContent).toContain('coach');
    expect(agentRows[0]?.textContent).toContain('Primary');
    expect(agentRows[0]?.textContent).toContain('Automatic');
    expect(agentRows[0]?.textContent).toContain('Coaches replies with a custom prompt');
    expect(agentRows[1]?.textContent).toContain('reviewer');
    expect(agentRows[1]?.textContent).toContain('All');
    expect(agentRows[1]?.textContent).toContain('Claude Sonnet 4.5');
    // Agents are real options in the flat keyboard list (`role=option`).
    expect(agentRows.every((row) => row.getAttribute('role') === 'option')).toBe(true);

    act(() => agentRows[0]?.click());
    expect(onAgent).toHaveBeenCalledTimes(1);
    expect(onAgent).toHaveBeenCalledWith('coach');
    expect(onChange).toHaveBeenCalledWith('');
    expect(onChange.mock.calls[0]?.[0] ?? '').not.toContain('@');
    // The popup closed after the selection.
    expect(container.querySelector('[role="listbox"]')).toBeNull();
  });

  it('removes the typed @query cleanly when an agent is chosen and keeps surrounding text', () => {
    const { onAgent, onChange } = render({
      value: 'explain @co',
      agents: AGENTS,
      files: ['README.md'],
    });
    const rows = Array.from(
      container.querySelectorAll<HTMLElement>('[data-mention-kind="agent"]'),
    );
    expect(rows.map((row) => row.getAttribute('data-agent-id'))).toEqual(['coach']);
    expect(container.querySelector('[role="listbox"]')?.getAttribute('aria-label')).toBe(
      'Mention skills, agents, sessions and files',
    );
    act(() => rows[0]?.click());
    expect(onAgent).toHaveBeenCalledWith('coach');
    expect(onChange).toHaveBeenCalledWith('explain');
    expect(String(onChange.mock.calls[0]?.[0] ?? '')).not.toContain('@co');
    expect(String(onChange.mock.calls[0]?.[0] ?? '')).toContain('explain');
    expect(container.querySelector('[role="listbox"]')).toBeNull();
  });

  function promptKey(key: string, options: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { key, code: key, bubbles: true, cancelable: true, ...options });
    act(() => { container.querySelector('textarea')!.dispatchEvent(event); });
    return event;
  }

  it('keeps native Shift+Enter and inserts a custom newline over exactly the selected text', () => {
    const { onChange, onSend } = render({ value: 'a🙂b', canSend: true,
      keys: { composerNewline: ['Shift+Enter', 'F3'] } });
    const input = container.querySelector('textarea')!;
    input.setSelectionRange(1, 3);
    expect(promptKey('Enter', { shiftKey: true }).defaultPrevented).toBe(false);
    expect(promptKey('F3').defaultPrevented).toBe(true);
    expect(onChange).toHaveBeenCalledExactlyOnceWith('a\nb');
    expect(onSend).not.toHaveBeenCalled();
  });

  it('keeps popup selection ahead of remapped submits and ignores pending composition and repeat', () => {
    const { onSend, onAgent } = render({ value: '@co', agents: AGENTS, canSend: true,
      keys: { composerSend: ['F2'] } });
    expect(promptKey('F2').defaultPrevented).toBe(true);
    promptKey('Enter', { repeat: true });
    promptKey('Enter', { isComposing: true });
    expect(onAgent).not.toHaveBeenCalled();
    promptKey('Enter');
    expect(onAgent).toHaveBeenCalledExactlyOnceWith('coach');
    expect(onSend).not.toHaveBeenCalled();
  });

  it.each(['queue', 'steer'] as const)('maps remapped submit and alternate to the %s behavior', (behavior) => {
    const { onSend, onQueue, onSteer } = render({ value: 'Follow up', busy: true, followUpBehavior: behavior,
      keys: { composerSend: ['F2'], composerQueue: ['F3'], composerSendMod: [] } });
    const input = container.querySelector('textarea')!;
    expect(input.title).toContain(behavior === 'queue' ? 'F2 queues · F3 steers' : 'F2 steers · F3 queues');
    expect(input.getAttribute('aria-keyshortcuts')).toBe('F2 F3 Shift+Enter');
    promptKey('Enter');
    promptKey('Enter', { altKey: true });
    promptKey('F2', { repeat: true });
    expect(onQueue).not.toHaveBeenCalled();
    expect(onSteer).not.toHaveBeenCalled();
    promptKey('F2');
    expect(behavior === 'queue' ? onQueue : onSteer).toHaveBeenCalledTimes(1);
    promptKey('F3');
    expect(onSteer).toHaveBeenCalledTimes(1);
    expect(onQueue).toHaveBeenCalledTimes(1);
    expect(onSend).not.toHaveBeenCalled();
  });

  it.each(['queue', 'steer'] as const)('prioritizes a busy follow-up independently of %s and preserves in-place delivery', (preference) => {
    const keys = { composerQueueFirst: ['F2'], composerInPlace: ['F3'] };
    const { onSend, onQueue, onSteer } = render({ value: 'Do this next', busy: true, followUpBehavior: preference, keys });
    promptKey('F2', { repeat: true });
    promptKey('F2', { isComposing: true });
    expect(onQueue).not.toHaveBeenCalled();
    promptKey('F2');
    expect(onQueue).toHaveBeenCalledExactlyOnceWith('first');
    expect(onSteer).not.toHaveBeenCalled();
    promptKey('F3');
    expect(preference === 'queue' ? onQueue : onSteer).toHaveBeenLastCalledWith('in-place');
    expect(onSend).not.toHaveBeenCalled();
  });

  it('does not turn either opt-in shortcut into an empty or locked send', () => {
    const keys = { composerQueueFirst: ['F2'], composerInPlace: ['F3'] };
    for (const props of [{ value: '' }, { value: 'Pending', locked: true }, { value: 'Busy', busy: true, locked: true }]) {
      const { onSend, onQueue, onSteer } = render({ ...props, canSend: true, keys });
      promptKey('F2');
      promptKey('F3');
      expect(onSend).not.toHaveBeenCalled();
      expect(onQueue).not.toHaveBeenCalled();
      expect(onSteer).not.toHaveBeenCalled();
    }
  });

  it('selects an @agent with Enter from the keyboard and never inserts an @token', () => {
    const { onAgent, onChange } = render({
      value: '@co',
      agents: AGENTS,
      files: ['README.md'],
    });
    const textarea = container.querySelector('textarea')!;
    expect(
      container.querySelector('[role="listbox"] [data-mention-kind="agent"]')?.getAttribute(
        'data-agent-id',
      ),
    ).toBe('coach');
    act(() => {
      textarea.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }),
      );
    });
    expect(onAgent).toHaveBeenCalledWith('coach');
    expect(onChange).toHaveBeenCalledWith('');
    expect(container.querySelector('[role="listbox"]')).toBeNull();
  });

  it('keeps skill/session/file mentions working alongside an Agents group', () => {
    const { onAgent, onChange } = render({
      value: '@release',
      agents: AGENTS,
      files: ['src/release.ts'],
      skills: SKILLS,
      sessions: SESSIONS,
    });
    const labels = Array.from(container.querySelectorAll('.composer-popup-section-label')).map(
      (label) => label.textContent,
    );
    expect(labels).toEqual(['Skills', 'Sessions', 'Files']);
    // Selecting a skill still inserts its @token (untouched T33 behavior).
    const skillRow = container.querySelector<HTMLElement>('[data-mention-kind="skill"]');
    act(() => skillRow?.click());
    expect(onAgent).not.toHaveBeenCalled();
    expect(onChange).toHaveBeenCalledWith('@release-notes ');
  });
});
