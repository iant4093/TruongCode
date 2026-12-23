// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { Composer } from '../components/Composer';
import type { ComposerCommand } from '../contract';
import { buildDesktopCommands } from '../lib/composer';
import { effectiveKeymap } from '../lib/keymap';
import { SESSION_ID, SESSION_ID_2 } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
type Props = ComponentProps<typeof Composer>;
const noop = () => {};
const command = (name: string, template = name): ComposerCommand =>
  ({ name, template, builtin: false, hint: null, description: name });
const commands = [command('alpha'), command('beta')];
const files = ['alpha', 'beta'];
let cleanup: () => void;
afterEach(() => cleanup?.());

function mount(initial: Partial<Props> = {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  cleanup = () => { act(() => root.unmount()); host.remove(); };
  const actions = {
    onCommand: vi.fn(), onChange: vi.fn(), onSend: vi.fn(), onSteer: vi.fn(), onQueue: vi.fn(),
    onHistoryNavigate: vi.fn(), onAgent: vi.fn(),
  };
  let props: Props = {
    value: '@', files, commands, skills: [], sessions: [], canSend: true, busy: false,
    locked: false, cancelling: false, statusText: '', focusSignal: 0, followUpBehavior: 'steer',
    sessionId: SESSION_ID, workspacePath: '/work', fileMentionOwner: 'generation-a',
    mode: 'build', agents: [], agent: 'build', agentPending: false, modePending: false,
    cycleAgentHint: '', accessMode: 'ask', onAccessMode: noop, modelId: 'test', models: [],
    modelBusy: false, modelPickerOpen: false, onOpenModelPicker: noop,
    historyCount: 1, historyCursor: null, historySignal: 0, reasoningEffort: null, reasoningVariants: [],
    reasoningPending: false, onReasoningEffort: noop, projectMenuOpen: false, projectDisabled: false,
    onOpenProjectMenu: noop, worktreeLabel: 'Worktrees', worktreeTitle: '', worktreeActive: false,
    worktreeMenuOpen: false, worktreeDisabled: false, onOpenWorktreeMenu: noop, onAttachError: noop,
    queuedCount: 0, onCancel: noop, attachments: [], onAttachmentsChange: noop, quotes: [],
    onRemoveQuote: noop, onClearQuotes: noop, ...actions, ...initial,
  };
  function refresh(changes: Partial<Props>) {
    props = { ...props, ...changes };
    act(() => root.render(createElement(Composer, props)));
  }
  refresh({});
  const input = host.querySelector('textarea')!;
  act(() => {
    input.focus();
    // jsdom leaves the caret before a pre-filled token. Match a typed one.
    input.setSelectionRange(input.value.length, input.value.length);
  });
  function key(key: string, modifiers: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, code: key, ...modifiers });
    act(() => { input.dispatchEvent(event); });
    return event.defaultPrevented;
  }
  const selected = () => host.querySelector<HTMLElement>('[role="option"][aria-selected="true"]');
  const unchanged = () => Object.entries(actions).forEach(([name, fn]) => expect(fn, name).not.toHaveBeenCalled());
  return { host, input, refresh, key, selected, unchanged, ...actions };
}

it('tracks a reviewed file across another group arriving and updates the active descendant', () => {
  const { key, selected, input, refresh, onChange } = mount();
  key('ArrowDown');
  expect(selected()?.textContent).toBe('beta');
  refresh({
    skills: [{ id: 'beta', path: 'p', scope: 'project', description: null, name: 'beta' }],
    files: ['beta', 'alpha'],
  });
  expect(selected()?.dataset.mentionKind).toBe('file');
  expect(selected()?.textContent).toBe('beta');
  expect(input.getAttribute('aria-activedescendant')).toBe(selected()?.id);
  expect(key('Enter')).toBe(true);
  expect(onChange.mock.calls[0]?.[0]).toBe('@beta ');
});

it('applies only the selected slash template after a reordered response', () => {
  const { key, refresh, onCommand } = mount({ value: '/' });
  key('ArrowDown');
  const latest = command('beta');
  refresh({ commands: [command('other'), command('alpha'), latest] });
  expect(key('Tab')).toBe(true);
  expect(onCommand).toHaveBeenCalledExactlyOnceWith(latest);
  expect(onCommand.mock.calls[0]?.[0]).toBe(latest);
});

it('blocks a changed route, repeated keys and unsolicited restoration until a fresh selection', () => {
  const { input, key, selected, refresh, unchanged, onCommand } = mount({ value: '/' });
  key('ArrowDown');
  refresh({ commands: [command('alpha'), command('beta', 'replacement')] });
  expect(input.getAttribute('aria-activedescendant')).toBeNull();
  expect(input.getAttribute('aria-expanded')).toBe('true');
  const notice = document.getElementById(input.getAttribute('aria-describedby')!);
  expect(notice?.textContent).toMatch(/Suggestions changed/);
  refresh({ commands });
  expect(key('ArrowUp', { repeat: true })).toBe(true);
  expect(key('Tab')).toBe(true);
  expect(key('Enter')).toBe(true);
  expect(selected()).toBeNull();
  unchanged();
  key('ArrowUp');
  expect(selected()?.getAttribute('aria-label')).toBe('/beta');
  key('Enter');
  expect(onCommand).toHaveBeenCalledExactlyOnceWith(commands[1]);
});

it.each([false, true])('never sends, queues, steers or recalls a draft after rows disappear (busy %s)', busy => {
  const { host, input, key, refresh, unchanged } = mount({
    busy, keymap: effectiveKeymap({ composerSend: ['F2'], composerQueue: ['F3'] }, false),
  });
  key('ArrowDown');
  refresh({ files: [] });
  expect(host.querySelector('.composer-popup')?.textContent).toMatch(/Suggestion unavailable/);
  expect(input.getAttribute('aria-activedescendant')).toBeNull();
  for (const name of ['Tab', 'ArrowDown', 'ArrowUp', 'Enter', 'F2', 'F3']) {
    expect(key(name)).toBe(true);
    expect(key(name, { repeat: true })).toBe(true);
  }
  expect(key('Enter', { isComposing: true })).toBe(false);
  expect(key('Enter', { shiftKey: true })).toBe(false);
  expect(key('Tab', { shiftKey: true })).toBe(false);
  expect(input.value).toBe('@');
  unchanged();
  expect(key('Escape')).toBe(true);
  expect(input.getAttribute('aria-expanded')).toBe('false');
  expect(key('Enter', { repeat: true })).toBe(true);
  unchanged();
});

it('keeps a cancelled composition bound to its prior menu and accepts a committed edit', () => {
  const { input, key, selected, refresh, unchanged, onChange } = mount();
  const ime = (type: string) => act(() => { input.dispatchEvent(new CompositionEvent(type, { bubbles: true })); });
  key('ArrowDown');
  ime('compositionstart');
  refresh({ files: [], value: '@仮' });
  expect(input.getAttribute('aria-expanded')).toBe('false');
  expect(key('Enter')).toBe(false);
  refresh({ value: '@' });
  input.setSelectionRange(1, 1);
  ime('compositionend');
  expect(key('Enter')).toBe(true);
  expect(selected()).toBeNull();
  unchanged();
  ime('compositionstart');
  refresh({ files: ['仮'], value: '@仮' });
  input.setSelectionRange(2, 2);
  ime('compositionend');
  expect(selected()?.textContent).toBe('仮');
  key('Enter');
  expect(onChange.mock.calls[0]?.[0]).toBe('@仮 ');
});

it('discards stale state on a new draft, owner, session, workspace or history restoration', () => {
  const { refresh, selected, key, input, unchanged } = mount();
  for (const change of [
    { fileMentionOwner: 'generation-b' }, { sessionId: SESSION_ID_2 },
    { workspacePath: '/other' }, { historySignal: 1 }, { value: '@a' },
  ]) {
    key('ArrowDown');
    refresh({ files: [] });
    expect(selected()).toBeNull();
    refresh({ ...change, files });
    expect(selected()?.textContent).toBe('alpha');
  }
  expect(input.value).toBe('@a');
  unchanged();
});

it('does not migrate a choice between identical tokens in the same draft', () => {
  const { input, key, selected, onChange } = mount({ value: '@ @' });
  key('ArrowDown');
  expect(selected()?.textContent).toBe('beta');
  act(() => { input.setSelectionRange(1, 1); input.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
  expect(selected()?.textContent).toBe('alpha');
  key('Enter');
  // applyMention inserts its own separator and preserves the entire suffix.
  expect(onChange.mock.calls[0]?.[0]).toBe('@alpha ' + ' @');
});

it('keeps native mention empty-state sends and untouched default choices', () => {
  const { key, refresh, selected, onSend } = mount();
  refresh({ files: ['different'] });
  expect(selected()?.textContent).toBe('different');
  refresh({ files: [] });
  expect(key('Enter')).toBe(true);
  expect(onSend).toHaveBeenCalledOnce();
});

it('guards a reviewed /cd directory even when a custom command shadows the builtin', () => {
  const { key, refresh, unchanged, onChange } = mount({
    value: '/cd ', commands: buildDesktopCommands(null), files: ['a/a', 'b/b'],
  });
  key('ArrowDown');
  refresh({ commands: [command('cd')] });
  expect(key('Tab')).toBe(true);
  expect(key('Enter')).toBe(true);
  unchanged();
  refresh({ commands: buildDesktopCommands(null) });
  key('ArrowUp');
  key('Tab');
  expect(onChange.mock.calls[0]?.[0]).toBe('/cd /work/b');
});

it('requires a new explicit selection after a formerly unique name becomes ambiguous', () => {
  const { key, refresh, unchanged, selected, onCommand } = mount({ value: '/' });
  key('ArrowDown');
  const first = command('beta', 'First'), second = command('beta', 'Second');
  refresh({ commands: [first, second] });
  expect(selected()).toBeNull();
  expect(key('Enter')).toBe(true);
  unchanged();
  key('ArrowDown');
  key('ArrowDown');
  expect(selected()?.getAttribute('aria-posinset')).toBe('2');
  key('Enter');
  expect(onCommand).toHaveBeenCalledExactlyOnceWith(second);
});

it('rejects a mouse press spanning a changed template and leaves assistive activation available', () => {
  const { host, refresh, selected, unchanged, onCommand } = mount({ value: '/' });
  const row = (index: number) => host.querySelectorAll<HTMLElement>('[role="option"]')[index]!;
  const pointer = (index: number, type: string, detail = 0) => act(() => {
    row(index).dispatchEvent(new MouseEvent(type, { clientX: 15, clientY: 18, detail, button: 0, bubbles: true }));
  });
  pointer(1, 'mousemove');
  expect(selected()?.getAttribute('aria-label')).toBe('/beta');
  pointer(1, 'pointerdown');
  const replacement = command('beta', 'Changed');
  refresh({ commands: [command('alpha'), replacement] });
  pointer(0, 'mousemove'); // The list moved underneath a stationary cursor.
  pointer(1, 'click', 1);
  expect(selected()).toBeNull();
  unchanged();
  act(() => row(1).click());
  expect(onCommand).toHaveBeenCalledExactlyOnceWith(replacement);
});

it('rechecks the same highlighted command after editing was temporarily locked', () => {
  const { key, refresh, selected, unchanged } = mount({ value: '/' });
  key('ArrowDown');
  refresh({ locked: true, commands: [] });
  refresh({ locked: false });
  expect(selected()).toBeNull();
  expect(key('Tab')).toBe(true);
  expect(key('Enter')).toBe(true);
  unchanged();
});
