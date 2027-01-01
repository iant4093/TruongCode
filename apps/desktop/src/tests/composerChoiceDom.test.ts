// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as contract from '../contract';
import { Composer } from '../components/Composer';
import type { ComposerCommand } from '../contract';
import { buildDesktopCommands } from '../lib/composer';
import { effectiveKeymap } from '../lib/keymap';
import { model, session, SESSION_ID, SESSION_ID_2 } from './fixtures';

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
  const field = () => host.querySelector('textarea')!;
  function focusEnd() {
    const current = field();
    act(() => {
      current.focus();
      // jsdom leaves the caret before a pre-filled token. Match a typed one.
      current.setSelectionRange(current.value.length, current.value.length);
      current.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    });
  }
  const input = field();
  focusEnd();
  function key(key: string, modifiers: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, code: key, ...modifiers });
    act(() => { field().dispatchEvent(event); });
    return event.defaultPrevented;
  }
  const selected = () => host.querySelector<HTMLElement>('[role="option"][aria-selected="true"]');
  const unchanged = () => Object.entries(actions).forEach(([name, fn]) => expect(fn, name).not.toHaveBeenCalled());
  return { host, input, field, focusEnd, refresh, key, selected, unchanged, ...actions };
}

it.each(['Enter', 'Tab'])('cannot run /compact using %s after scrolling its option away', action => {
  const menu = buildDesktopCommands(null);
  const { host, key, selected, input, unchanged, onCommand } = mount({ value: '/', commands: menu });
  const list = host.querySelector<HTMLElement>('.composer-popup')!;
  const rows = [...list.querySelectorAll<HTMLElement>('[role="option"]')];
  expect(selected()?.getAttribute('aria-label')).toBe('/compact');
  vi.spyOn(list, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 70, 240, 60));
  rows.forEach((row, i) => vi.spyOn(row, 'getBoundingClientRect').mockImplementation(
    () => new DOMRect(0, 70 + i * 30 - list.scrollTop, 240, 30)));
  const point = { bubbles: true, clientX: 125, clientY: 73 };
  act(() => { list.dispatchEvent(new WheelEvent('wheel', { ...point, deltaY: 60 })); });
  list.scrollTop = 60;
  // Enter may arrive before the browser's scroll event. Exercise both orders.
  if (action === 'Tab') act(() => { list.dispatchEvent(new Event('scroll')); });
  expect(key(action)).toBe(true);
  act(() => { rows[2].dispatchEvent(new MouseEvent('mousemove', point)); });
  expect(selected()).toBeNull();
  expect(input.hasAttribute('aria-activedescendant')).toBe(false);
  expect(input.value).toBe('/');
  expect(list.scrollTop).toBe(60);
  key('ArrowDown', { isComposing: true });
  key('ArrowDown', { repeat: true });
  expect(key('Enter')).toBe(true);
  unchanged();
  const down = action === 'Tab';
  key(down ? 'ArrowDown' : 'ArrowUp');
  const index = down ? 2 : 3;
  expect(selected()).toBe(rows[index]);
  expect(input.getAttribute('aria-activedescendant')).toBe(rows[index].id);
  expect(key(action)).toBe(true);
  expect(onCommand).toHaveBeenCalledExactlyOnceWith(menu[index]);
});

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

it.each(['Enter', 'Tab'])('keeps AltGraph+%s from running a selected slash command', action => {
  const { key, selected, input, unchanged, onCommand } = mount({ value: '/al' });
  const row = selected();
  expect(row?.getAttribute('aria-label')).toBe('/alpha');
  for (const physical of [false, true]) {
    const event = new KeyboardEvent('keydown', {
      key: action, code: action, ctrlKey: physical, altKey: physical, bubbles: true, cancelable: true,
    });
    Object.defineProperty(event, 'getModifierState', { value: (name: string) => name === 'AltGraph' });
    act(() => { input.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
    expect(input.value).toBe('/al');
    expect(document.activeElement).toBe(input);
    expect(selected()).toBe(row);
    unchanged();
  }
  expect(key(action)).toBe(true);
  expect(onCommand).toHaveBeenCalledExactlyOnceWith(commands[0]);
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
  const { refresh, selected, key, field, focusEnd, unchanged } = mount();
  for (const change of [
    { fileMentionOwner: 'generation-b' }, { sessionId: SESSION_ID_2 },
    { workspacePath: '/other' }, { historySignal: 1 }, { value: '@a' },
  ]) {
    const before = field();
    expect(key('ArrowDown'), JSON.stringify(change)).toBe(true);
    expect(selected()?.textContent, JSON.stringify(change)).toBe('beta');
    refresh({ files: [] });
    expect(selected()).toBeNull();
    refresh({ ...change, files });
    expect(selected()?.textContent).toBe('alpha');
    const newEditor = 'fileMentionOwner' in change || 'sessionId' in change || 'workspacePath' in change;
    expect(before.isConnected).toBe(!newEditor);
    if (newEditor) focusEnd();
  }
  expect(field().value).toBe('@a');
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

const ctrlN = { ctrlKey: true, code: 'KeyN' };
const ctrlP = { ctrlKey: true, code: 'KeyP' };

it.each([false, true])('respects transcript Find before dismissing a stale menu with Ctrl+G (Mac %s)', mac => {
  const { key, refresh, input, unchanged } = mount({
    sessionFindOpen: true, keymap: effectiveKeymap({}, mac),
  });
  key('ArrowDown');
  refresh({ files: [] });
  const ctrl = { ctrlKey: true, code: 'KeyG' };
  expect(key('g', ctrl)).toBe(false);
  refresh({ sessionFindOpen: false });
  expect(key('g', { ...ctrl, repeat: true })).toBe(true);
  expect(key('Escape', { repeat: true })).toBe(true);
  expect(key('g', { ...ctrl, altKey: true })).toBe(false);
  expect(key('g', { ...ctrl, shiftKey: true })).toBe(false);
  expect(input.getAttribute('aria-expanded')).toBe('true');
  expect(key('g', ctrl)).toBe(true);
  expect(input.getAttribute('aria-expanded')).toBe('false');
  expect(input.value).toBe('@');
  expect(document.activeElement).toBe(input);
  unchanged();
});

it.each(['@', '/', '/cd '])('navigates %s options with unbound macOS picker keys only', value => {
  const { input, key, selected, unchanged } = mount({
    value, keymap: effectiveKeymap({}, true),
    ...(value === '/cd ' && { files: ['a/index.ts', 'b/index.ts'], commands: buildDesktopCommands(null) }),
  });
  expect(input.getAttribute('aria-keyshortcuts')).toContain('Control+N Control+P');
  const first = selected()!;
  expect(key('n', ctrlN)).toBe(true);
  const next = selected()!;
  expect(next).not.toBe(first);
  expect(input.getAttribute('aria-activedescendant')).toBe(next.id);
  expect(key('з', ctrlP)).toBe(true);
  expect(selected()).toBe(first);
  expect(key('p', ctrlP)).toBe(true);
  expect(selected()).toBe(next);
  for (const keyName of ['ArrowUp', 'ArrowDown']) {
    for (const modifier of ['shiftKey', 'ctrlKey', 'altKey', 'metaKey']) {
      expect(key(keyName, { [modifier]: true })).toBe(false);
      expect(selected()).toBe(next);
    }
  }
  expect(key('n', { ...ctrlN, shiftKey: true })).toBe(false);
  expect(key('n', { ...ctrlN, isComposing: true })).toBe(false);
  expect(key('n', { ...ctrlN, keyCode: 229 })).toBe(false);
  expect(key('n', { ...ctrlN, altKey: true })).toBe(false);
  expect(selected()).toBe(next);
  expect(input.value).toBe(value);
  expect(document.activeElement).toBe(input);
  unchanged();
});

it('rejects a stale row, detached shortcut, held step and reassigned or Windows picker key', () => {
  const { input, key, selected, refresh, unchanged } = mount({ keymap: effectiveKeymap({ quickOpen: ['Ctrl+P'] }, true) });
  const first = selected();
  expect(input.getAttribute('aria-keyshortcuts')).not.toContain('Control+P');
  expect(key('p', ctrlP)).toBe(false);
  expect(key('n', ctrlP)).toBe(false);
  act(() => input.blur());
  expect(key('n', ctrlN)).toBe(false);
  act(() => input.focus());
  refresh({ keymap: effectiveKeymap({}, false) });
  expect(input.getAttribute('aria-keyshortcuts')).not.toMatch(/Control\+[NP]/);
  expect(key('n', ctrlN)).toBe(false);
  expect(key('p', ctrlP)).toBe(false);
  expect(selected()).toBe(first);
  refresh({ keymap: effectiveKeymap({}, true) });
  key('n', ctrlN);
  expect(selected()?.textContent).toBe('beta');
  refresh({ files: ['alpha'] });
  expect(key('n', { ...ctrlN, repeat: true })).toBe(true);
  expect(key('Enter')).toBe(true);
  expect(selected()).toBeNull();
  expect(key('ArrowUp', { shiftKey: true })).toBe(false);
  expect(key('n', ctrlN)).toBe(true);
  expect(selected()?.textContent).toBe('alpha');
  refresh({ files: [] });
  expect(input.getAttribute('aria-keyshortcuts')).not.toMatch(/Control\+[NP]/);
  expect(key('ArrowDown', { metaKey: true })).toBe(false);
  expect(key('p', ctrlP)).toBe(true);
  unchanged();
});

it.each(['/a', '/cd a'])('does not navigate or activate over a native %s selection', value => {
  const { input, key, unchanged } = mount({
    value, keymap: effectiveKeymap({}, true),
    ...(value === '/cd a' && { files: ['a/index.ts'], commands: buildDesktopCommands(null) }),
  });
  input.setSelectionRange(0, 2, 'backward');
  expect(key('n', ctrlN)).toBe(false);
  expect(key('ArrowUp')).toBe(false);
  expect(key('Tab')).toBe(true);
  expect(key('Enter')).toBe(true);
  expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([0, 2, 'backward']);
  expect(key('Escape')).toBe(true);
  expect(document.activeElement).toBe(input);
  expect(input.value).toBe(value);
  unchanged();
});

it('uses the active keymap in sent-prompt search, with no draft change or recall until accepted', () => {
  const { input, key, unchanged } = mount({
    value: '', keymap: effectiveKeymap({ quickOpen: ['Ctrl+P'] }, true),
    promptHistory: { entries: ['first', 'second'], current: () => true },
  });
  expect(key('ArrowUp', { shiftKey: true })).toBe(true);
  const field = document.querySelector<HTMLInputElement>('.prompt-history input')!;
  const send = (name: string, init: KeyboardEventInit) => {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: name, ...init });
    act(() => { field.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(field.getAttribute('aria-keyshortcuts')).toBe('Control+N');
  expect(send('n', ctrlN)).toBe(true);
  expect(input.placeholder).toBe('second');
  expect(send('p', ctrlP)).toBe(false);
  expect(send('ArrowUp', { shiftKey: true })).toBe(false);
  expect(input.placeholder).toBe('second');
  expect(input.value).toBe('');
  expect(send('Escape', {})).toBe(true);
  expect(document.activeElement).toBe(input);
  unchanged();
});

const exactToken = '@session:' + SESSION_ID_2;
const original = { ...session({ id: SESSION_ID_2, title: 'Exact chat' }), workspace_path: '/work' };
const impersonator = { ...original, id: '90000000-1111-4111-8111-111111111111', title: exactToken };

it('refuses a pasted token without its exact chat until Escape, including aliases, repeats and staged names', () => {
  const { key, host, input, selected, unchanged, onSend } = mount({
    value: exactToken, files: [exactToken.slice(1)], sessions: [impersonator],
    attachments: [{ id: 'draft', name: exactToken + '.png', media_type: 'image/png', size: 1, data: 'eA==', previewUrl: '' }],
  });
  expect(host.querySelector('.composer-popup')?.textContent).toContain('Press Esc to keep the token as text');
  expect(host.querySelector('[role=option]')).toBeNull();
  expect(input.getAttribute('aria-activedescendant')).toBeNull();
  for (const mods of [{}, { altKey: true }, { metaKey: true }, { ctrlKey: true }, { repeat: true }]) {
    expect(key('Enter', mods)).toBe(true);
  }
  expect(key('Tab')).toBe(true);
  expect(key('ArrowDown')).toBe(true);
  expect(key('Enter', { isComposing: true })).toBe(false);
  expect(key('Enter', { shiftKey: true })).toBe(false);
  expect(selected()).toBeNull();
  expect(input.value).toBe(exactToken);
  unchanged();
  expect(key('Escape')).toBe(true);
  expect(host.querySelector('.composer-popup')).toBeNull();
  expect(input.value).toBe(exactToken);
  expect(key('Enter', { repeat: true })).toBe(true);
  unchanged();
  expect(key('Enter')).toBe(true);
  expect(onSend).toHaveBeenCalledTimes(1);
});

it('keeps an exact token tied to the displayed owner through replacement and disappearance', () => {
  const { key, host, input, selected, unchanged, refresh, onChange } =
    mount({ value: exactToken, sessions: [impersonator, original] });
  expect(host.querySelectorAll('[role=option]')).toHaveLength(1);
  expect(selected()?.textContent).toContain('Exact chat');
  const newer = { ...original, created_at: original.created_at + 1 };
  refresh({ sessions: [impersonator, newer] });
  expect(selected()).toBeNull();
  expect(key('Enter')).toBe(true);
  refresh({ sessions: [impersonator] });
  refresh({ sessions: [original] });
  expect(selected()).toBeNull();
  expect(key('Tab')).toBe(true);
  expect(input.value).toBe(exactToken);
  unchanged();
  expect(key('ArrowDown')).toBe(true);
  expect(selected()?.textContent).toContain('Exact chat');
  expect(key('Enter')).toBe(true);
  expect(onChange.mock.calls[0]?.[0]).toBe(exactToken + ' ');
});

it('keeps an active-chat or ambiguous worker token literal and protects a pending follow-up', () => {
  const { key, host, unchanged, refresh } = mount({
    busy: true, value: exactToken, sessions: [original, { ...original, parent_id: SESSION_ID }, impersonator],
  });
  expect(host.querySelector('[role=option]')).toBeNull();
  expect(key('Enter')).toBe(true);
  expect(key('Enter', { altKey: true })).toBe(true);
  refresh({ sessionId: original.id, sessions: [original] });
  expect(host.querySelector('[role=option]')).toBeNull();
  expect(key('Enter', { ctrlKey: true })).toBe(true);
  unchanged();
});

describe('model names in ordinary chat prompts', () => {
  const release = { name: 'Atlas', released: '2025-04-02' };
  const first = model({ provider: 'local', id: 'atlas-v1', release });
  const second = model({ provider: 'gateway', id: 'vendor/atlas-v2', release });
  const options: Partial<Props> = {
    localContextEnabled: true, ownsDictation: () => true, value: 'Compare @atlas',
    models: [first, second], hiddenModelIds: [], files: [],
  };
  const row = (host: HTMLElement, i = 0) => host.querySelectorAll<HTMLElement>('[data-mention-kind="model"]')[i]!;
  const point = (target: Element, type: string, extras: MouseEventInit = {}) => act(() => {
    target.dispatchEvent(new MouseEvent(type, { button: 0, detail: type === 'click' ? 1 : 0, bubbles: true, ...extras }));
  });

  it.each(['Enter', 'Tab', 'click', 'assistive'])('uses only the reviewed descriptor on %s, even during a busy turn', action => {
    const picker = vi.fn();
    const { host, selected, key, onChange, unchanged, input, onSend, onQueue, onSteer, onCommand, onAgent } =
      mount({ ...options, busy: true, onOpenModelPicker: picker });
    const secondRow = row(host, 1);
    expect(secondRow.closest('[role="group"]')?.getAttribute('aria-label')).toBe('Models');
    expect(secondRow.getAttribute('aria-description')).toContain('plain text');
    const text = 'Model Atlas (gateway · vendor/atlas-v2)';
    expect(secondRow.querySelector('[data-catalog-text]')?.textContent).toBe(text);
    expect(key('Enter', { isComposing: true })).toBe(false);
    for (const mods of [{ altKey: true }, { repeat: true }, { ctrlKey: true }, { metaKey: true }]) {
      expect(key('Enter', mods)).toBe(true);
    }
    unchanged();
    if (action === 'click') {
      point(secondRow, 'pointerdown');
      point(secondRow, 'click');
    } else if (action === 'assistive') act(() => secondRow.click());
    else {
      key('ArrowDown');
      expect(selected()).toBe(secondRow);
      expect(input.getAttribute('aria-activedescendant')).toBe(secondRow.id);
      expect(key(action)).toBe(true);
    }
    expect(onChange).toHaveBeenCalledExactlyOnceWith('Compare ' + text + ' ');
    for (const fn of [picker, onSend, onQueue, onSteer, onCommand, onAgent]) expect(fn).not.toHaveBeenCalled();
  });

  it('keeps actionable matches first and a later reviewed model selected after ranking changes', () => {
    const { key, selected, refresh, host, onChange } = mount({ ...options, files: ['atlas.txt'] });
    expect(selected()?.dataset.mentionKind).toBe('file');
    expect(row(host).dataset.choiceIndex).toBe('1');
    key('ArrowUp');
    expect(selected()).toBe(row(host, 1));
    refresh({ models: [second, first], files: ['atlas.txt', 'atlas-v2.rs'] });
    expect(selected()).toBe(row(host));
    expect(selected()?.dataset.choiceIndex).toBe('2');
    key('Tab');
    expect(onChange).toHaveBeenCalledExactlyOnceWith('Compare Model Atlas (gateway · vendor/atlas-v2) ');
  });

  it.each(['hidden', 'removed', 'label', 'route', 'agent', 'model', 'busy'])(
    'retires a displayed default on a changed %s without falling through to a send or replacement', reason => {
      const { input, key, refresh, selected, unchanged, onChange } = mount(options);
      expect(selected()?.dataset.mentionKind).toBe('model');
      if (reason === 'hidden') refresh({ hiddenModelIds: [first.id] });
      if (reason === 'removed') refresh({ models: [], files: ['atlas.rs'] });
      if (reason === 'label') refresh({ models: [{ ...first, release: { ...release, name: 'Atlas Lite' } }] });
      if (reason === 'route') refresh({ models: [{ ...first, provider: 'new' }] });
      if (reason === 'agent') refresh({ agent: 'reviewer' });
      if (reason === 'model') refresh({ modelId: second.id });
      if (reason === 'busy') refresh({ busy: true });
      expect(selected()).toBeNull();
      expect(input.getAttribute('aria-activedescendant')).toBeNull();
      refresh(options);
      expect(selected()).toBeNull();
      for (const action of ['Tab', 'Enter']) expect(key(action)).toBe(true);
      unchanged();
      key('ArrowDown');
      key('Enter');
      expect(onChange).toHaveBeenCalledExactlyOnceWith('Compare Model Atlas (local · atlas-v1) ');
    });

  it.each(['owner', 'cancelled', 'history', 'hidden', 'modified', 'focus', 'text', 'range', 'metadata', 'review'])(
    'rejects stale model pointer activation after %s', reason => {
      let live = true;
      const copy = { ...first, release: { ...release } };
      const { host, input, refresh, unchanged } = mount({ ...options, models: [copy], ownsDictation: () => live });
      const target = row(host);
      point(target, 'pointerdown', { ctrlKey: reason === 'modified' });
      if (reason === 'owner') refresh({ fileMentionOwner: 'generation-b' });
      if (reason === 'history') refresh({ historySignal: 1 });
      if (reason === 'cancelled') point(target, 'pointercancel');
      if (reason === 'hidden') target.hidden = true;
      if (reason === 'focus') input.blur();
      if (reason === 'text') target.querySelector('[data-catalog-text]')!.textContent = 'Wrong route';
      if (reason === 'range') input.setSelectionRange(0, 1);
      if (reason === 'metadata') copy.release.name = 'Atlas Extra';
      if (reason === 'review') live = false;
      point(target, 'click');
      unchanged();
    });

  it('does not reinterpret builtins, paths, ranges or existing protected tokens', () => {
    const { host, refresh, focusEnd, unchanged } = mount(options);
    for (const value of ['/agent @atlas', '! @atlas', '@atlas#1', '@../atlas', '@/atlas', '@session:' + SESSION_ID_2]) {
      refresh({ value });
      focusEnd();
      expect(row(host), value).toBeUndefined();
    }
    refresh({ ...options, hiddenModelIds: [first.id, second.id] });
    focusEnd();
    expect(row(host)).toBeUndefined();
    unchanged();
  });
});

describe('project names in an ordinary chat', () => {
  const first = { path: '/local/private/opaque-alpha', name: 'Atlas client' };
  const second = { path: 'C:/releases/not-shown', name: 'Atlas server' };
  const rows = [first, second];
  const projectMentions = { rows, current: () => rows };
  const options: Partial<Props> = {
    localContextEnabled: true, ownsDictation: () => true, value: 'Compare @atlas',
    models: [model({ id: 'atlas', provider: 'local' })], projectMentions, files: [],
  };
  const point = (target: Element, type: string) => act(() => {
    target.dispatchEvent(new MouseEvent(type, { button: 0, detail: type === 'click' ? 1 : 0, bubbles: true }));
  });

  it.each(['Enter', 'Tab', 'pointer', 'assistive'])('inserts only the displayed name with %s', action => {
    const open = vi.fn();
    const { host, key, input, selected, onChange, unchanged, onQueue, onSteer, onSend, onAgent, onCommand } =
      mount({ ...options, onOpenProjectMenu: open, files: ['atlas.ts'], busy: true });
    const menu = host.querySelector('.composer-popup')!;
    expect(menu.innerHTML).not.toMatch(/opaque-alpha|not-shown|private|releases/);
    expect([...menu.querySelectorAll('[role="group"]')].map(e => e.getAttribute('aria-label')))
      .toEqual(['Files', 'Projects', 'Models']);
    expect(selected()?.dataset.mentionKind).toBe('file');
    key('ArrowDown');
    const choice = selected()!;
    expect(choice.dataset.mentionKind).toBe('project');
    expect(choice.getAttribute('aria-label')).toBe('Project “Atlas client”');
    expect(choice.getAttribute('aria-description')).toContain('plain text');
    expect(input.getAttribute('aria-activedescendant')).toBe(choice.id);
    expect(key('Enter', { isComposing: true })).toBe(false);
    for (const mods of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }, { repeat: true }]) {
      expect(key('Enter', mods)).toBe(true);
    }
    unchanged();
    if (action === 'pointer') {
      point(choice, 'pointerdown');
      point(choice, 'click');
    } else if (action === 'assistive') act(() => choice.click());
    else key(action);
    expect(onChange).toHaveBeenCalledExactlyOnceWith('Compare Project “Atlas client” ');
    for (const fn of [open, onQueue, onSteer, onSend, onAgent, onCommand]) expect(fn).not.toHaveBeenCalled();
  });

  it('follows the same displayed project across refreshes without taking a new default', () => {
    const { selected, key, refresh, onChange } = mount(options);
    expect(selected()?.getAttribute('aria-label')).toBe('Project “Atlas client”');
    const updated = [second, { ...first }];
    refresh({ files: ['atlas.md'], projectMentions: { rows: updated, current: () => updated } });
    expect(selected()?.dataset.choiceIndex).toBe('2');
    key('Enter');
    expect(onChange).toHaveBeenCalledExactlyOnceWith('Compare Project “Atlas client” ');
  });

  it.each(['removed', 'new owner', 'renamed', 'duplicate', 'unavailable'])(
    'drops implicit acceptance and the pending press after the reviewed project is %s', change => {
      const { selected, key, refresh, unchanged, host } = mount(options);
      const choice = selected()!;
      point(choice, 'pointerdown');
      const fresh = change === 'removed' ? [second]
        : change === 'new owner' ? [{ ...first, path: '/other' }, second]
        : change === 'renamed' ? [{ ...first, name: 'Atlas application' }, second]
        : [first, { ...second, name: 'ATLAS CLIENT' }];
      refresh({ projectMentions: change === 'unavailable' ? undefined : { rows: fresh, current: () => fresh } });
      expect(selected()).toBeNull();
      point(host.querySelector('[role="option"]')!, 'click');
      key('Enter');
      refresh({ projectMentions });
      key('Tab');
      unchanged();
    });

  it.each(['removed', 'new owner', 'duplicate', 'not current', 'text', 'cancelled'])(
    'validates current rows and reviewed text again at pointer release after %s', change => {
      let live: typeof rows | undefined = rows;
      const { selected, unchanged } = mount({ ...options, projectMentions: { rows, current: () => live } });
      const choice = selected()!;
      point(choice, 'pointerdown');
      if (change === 'removed') live = [second];
      if (change === 'new owner') live = [{ ...first, path: '/other' }, second];
      if (change === 'duplicate') live = [first, { ...second, name: first.name }];
      if (change === 'not current') live = undefined;
      if (change === 'text') choice.querySelector('[data-catalog-text]')!.textContent = 'Other project';
      if (change === 'cancelled') point(choice, 'pointercancel');
      point(choice, 'click');
      unchanged();
    });
});

describe('verified MCP skill mentions', () => {
  const item = { server: 'docs', id: 'docs:release' };
  const listing = { workspace_path: '/work', revision: SESSION_ID, items: [item] };
  const options: Partial<Props> = {
    value: 'Check @docs:', localContextEnabled: true, ownsDictation: () => true, mcpSkillSignal: 0,
  };
  const mock = () => vi.spyOn(contract, 'listMcpSkillMentions').mockResolvedValue(listing);
  const settle = () => act(async () => {});
  afterEach(() => vi.restoreAllMocks());

  it.each(['Enter', 'Tab', 'click'])('rechecks visible metadata and inserts one literal token via %s', async action => {
    const list = mock();
    const { selected, key, unchanged, onChange, onSend, onQueue, onSteer, input } = mount(options);
    await settle();
    expect(list).toHaveBeenCalledExactlyOnceWith('/work');
    const row = selected()!;
    expect(row.dataset.skillScope).toBe('mcp');
    expect(row.title).toContain('MCP skill from docs');
    expect(row.querySelector('.composer-popup-badge')?.textContent).toBe('MCP');
    expect(input.getAttribute('aria-activedescendant')).toBe(row.id);
    expect(key('Enter', { isComposing: true })).toBe(false);
    unchanged();
    if (action === 'click') act(() => row.click());
    else expect(key(action)).toBe(true);
    expect(key('Enter', { repeat: true })).toBe(true);
    await settle();
    expect(list).toHaveBeenCalledTimes(2);
    expect(onChange).toHaveBeenCalledExactlyOnceWith('Check @docs:release ', {
      draft: options.value, source: [], next: [],
    });
    expect(onSend).not.toHaveBeenCalled();
    expect(onQueue).not.toHaveBeenCalled();
    expect(onSteer).not.toHaveBeenCalled();
  });

  it.each(['reconnect', 'disabled', 'error', 'cross-project'])('drops stale %s choices without falling through', async reason => {
    const list = mock();
    const { selected, key, unchanged, host } = mount(options);
    await settle();
    if (reason === 'error') list.mockRejectedValueOnce(new Error('private'));
    else list.mockResolvedValueOnce({ ...listing, ...(reason === 'reconnect' ? { revision: SESSION_ID_2 }
      : reason === 'cross-project' ? { workspace_path: '/elsewhere' } : { revision: null, items: [] }) });
    expect(selected()?.dataset.skillId).toBe(item.id);
    key('Enter');
    await settle();
    expect(selected()).toBeNull();
    expect(host.textContent).not.toContain('private');
    expect(host.querySelector('[data-skill-scope="mcp"]')).toBeNull();
    expect(key('Enter')).toBe(true);
    expect(key('Tab')).toBe(true);
    unchanged();
  });

  it.each(['caret', 'focus', 'agent', 'owner', 'model', 'catalog', 'revision', 'composing', 'menu'])(
    'discards a late confirmation after a change in %s', async reason => {
      let current = true;
      const list = mock();
      const { selected, key, refresh, unchanged, input } = mount({ ...options, ownsDictation: () => current });
      await settle();
      let resolve!: (value: typeof listing) => void;
      list.mockReturnValueOnce(new Promise(done => { resolve = done; }));
      expect(selected()?.dataset.skillId).toBe(item.id);
      expect(key('Enter')).toBe(true);
      expect(list).toHaveBeenCalledTimes(2);
      if (reason === 'caret') input.setSelectionRange(0, 0);
      if (reason === 'focus') act(() => input.blur());
      if (reason === 'agent') refresh({ agent: 'observer' });
      if (reason === 'owner') refresh({ fileMentionOwner: 'other' });
      if (reason === 'model') refresh({ modelId: 'other' });
      if (reason === 'catalog') refresh({ mcpSkillSignal: 1 });
      if (reason === 'revision') current = false;
      if (reason === 'composing') act(() => { input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
      if (reason === 'menu') key('Escape');
      await act(async () => resolve(listing));
      unchanged();
      expect(input.value).toBe(options.value);
    });

  it('prefers an exact local skill and never rechecks a local selection', async () => {
    const list = mock();
    const { host, selected, key, onChange } = mount({
      ...options, skills: [{ id: item.id, name: 'Local', scope: 'project', path: 'SKILL.md', description: null }],
    });
    await settle();
    expect(selected()?.dataset.skillScope).toBe('project');
    expect(host.querySelector('[data-skill-scope="mcp"]')).toBeNull();
    expect(key('Tab')).toBe(true);
    expect(list).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenCalledExactlyOnceWith('Check @docs:release ');
  });

  it('retains no implicit activation when an event invalidates a highlighted skill', async () => {
    const list = mock();
    const { host, selected, key, refresh, unchanged } = mount(options);
    await settle();
    expect(selected()?.dataset.skillId).toBe(item.id);
    list.mockResolvedValue({ ...listing, revision: SESSION_ID_2 });
    refresh({ mcpSkillSignal: 1 });
    await settle();
    expect(selected()).toBeNull();
    expect(host.textContent).toContain('Suggestions changed');
    expect(key('Enter')).toBe(true);
    unchanged();
    key('ArrowDown');
    expect(selected()?.dataset.skillId).toBe(item.id);
  });

  it('reserves legacy skill: aliases for matching local skills even across separate inventory refreshes', async () => {
    mock().mockResolvedValue({ ...listing, items: [{ server: 'skill', id: 'skill:release' }] });
    const { host, selected, key, onChange } = mount({
      ...options, value: '@release', skills: [
        { id: 'release', name: 'Local', scope: 'global', path: 'SKILL.md', description: null },
      ],
    });
    await settle();
    expect(host.querySelector('[data-skill-scope="mcp"]')).toBeNull();
    expect(selected()?.dataset.skillScope).toBe('global');
    expect(key('Enter')).toBe(true);
    expect(onChange).toHaveBeenCalledExactlyOnceWith('@release ');
  });

  it('skips non-primary, unavailable and exact-session contexts', async () => {
    const list = mock();
    const { refresh, focusEnd, unchanged } = mount({ ...options, mcpSkillSignal: undefined });
    refresh({ ...options, ownsDictation: undefined });
    focusEnd();
    refresh({ ...options, value: exactToken });
    focusEnd();
    await settle();
    expect(list).not.toHaveBeenCalled();
    unchanged();
  });

  it('prevents sending while loading and discards a late list from an earlier editor', async () => {
    let resolve!: (value: typeof listing) => void;
    const list = mock().mockReturnValueOnce(new Promise(done => { resolve = done; }));
    const { host, key, unchanged, refresh, focusEnd, selected } = mount(options);
    expect(list).toHaveBeenCalledTimes(1);
    expect(host.querySelector('.composer-popup')?.textContent).toContain('Checking available skills');
    expect(key('Enter')).toBe(true);
    expect(key('Tab')).toBe(true);
    refresh({ sessionId: SESSION_ID_2, fileMentionOwner: 'other' });
    expect(list).toHaveBeenCalledTimes(1);
    list.mockResolvedValue({ ...listing, revision: SESSION_ID_2, items: [{ ...item, id: 'docs:other' }] });
    focusEnd();
    await settle();
    expect(selected()?.dataset.skillId).toBe('docs:other');
    await act(async () => resolve(listing));
    expect(selected()?.dataset.skillId).toBe('docs:other');
    expect(host.querySelector('[data-skill-id="docs:release"]')).toBeNull();
    unchanged();
  });

  it.each(['field', 'window', 'visibility'])('keeps an interrupted skill lookup paused on %s blur until a deliberate retry', async reason => {
    let resolve!: (value: typeof listing) => void;
    const list = mock().mockReturnValueOnce(new Promise(done => { resolve = done; }));
    const { input, key, host, focusEnd, selected, unchanged, onChange } = mount(options);
    const popup = () => host.querySelector('.composer-popup')?.textContent;
    expect(popup()).toContain('Checking available skills');
    act(() => {
      if (reason === 'field') input.blur();
      if (reason === 'window') window.dispatchEvent(new Event('blur'));
      if (reason === 'visibility') document.dispatchEvent(new Event('visibilitychange'));
    });
    act(() => input.focus());
    expect(popup()).toContain('Skill search paused');
    await act(async () => resolve(listing));
    act(() => input.blur());
    act(() => input.focus());
    expect(list).toHaveBeenCalledExactlyOnceWith('/work');
    expect(popup()).toContain('Press Esc to keep it as text');
    expect(selected()).toBeNull();
    expect(key('Tab')).toBe(true);
    expect(key('Enter')).toBe(true);
    expect(key('Enter', { repeat: true })).toBe(true);
    expect(key('Enter', { isComposing: true })).toBe(false);
    expect(key('Enter', { shiftKey: true })).toBe(false);
    unchanged();
    focusEnd();
    await settle();
    expect(list).toHaveBeenCalledTimes(2);
    expect(selected()?.dataset.skillId).toBe(item.id);
    expect(key('Enter')).toBe(true);
    await settle();
    expect(list).toHaveBeenCalledTimes(3);
    expect(onChange.mock.calls[0][0]).toBe('Check @docs:release ');
  });

  it.each(['editor', 'caret', 'edit'])('drops a paused skill lookup after a change in %s', reason => {
    const list = mock().mockReturnValue(new Promise(() => {}));
    const { input, field, host, refresh, key, onSend } = mount(options);
    act(() => input.blur());
    expect(host.textContent).toContain('Skill search paused');
    if (reason === 'editor') refresh({ fileMentionOwner: 'other' });
    if (reason === 'edit') refresh({ value: 'Plain text' });
    act(() => field().focus());
    if (reason === 'caret') {
      key('Home');
      act(() => {
        field().setSelectionRange(0, 0);
        field().dispatchEvent(new KeyboardEvent('keyup', { key: 'Home', bubbles: true }));
      });
    }
    expect(host.textContent).not.toContain('Skill search paused');
    expect(list).toHaveBeenCalledTimes(1);
    expect(key('Enter')).toBe(true);
    expect(onSend).toHaveBeenCalledOnce();
  });

  it('leaves completed empty skill lookups available for literal input after focus returns', async () => {
    const list = mock().mockResolvedValue({ ...listing, items: [] });
    const { input, host, key, onSend } = mount(options);
    await settle();
    act(() => window.dispatchEvent(new Event('blur')));
    act(() => input.blur());
    act(() => input.focus());
    expect(list).toHaveBeenCalledExactlyOnceWith('/work');
    expect(host.textContent).not.toContain('Skill search paused');
    expect(key('Enter')).toBe(true);
    expect(onSend).toHaveBeenCalledOnce();
  });

  it('only reopens remote suggestions after a paired caret movement in the active editor', async () => {
    const list = mock();
    const prefix = 'Check @docs:rel';
    const { field, key, selected, onChange, unchanged, refresh } = mount({ ...options, value: prefix + ' next' });
    function release() {
      act(() => {
        field().setSelectionRange(prefix.length, prefix.length);
        field().dispatchEvent(new KeyboardEvent('keyup', { key: 'ArrowLeft', bubbles: true }));
      });
    }
    release();
    key('ArrowLeft', { isComposing: true });
    release();
    expect(list).not.toHaveBeenCalled();
    key('ArrowLeft');
    refresh({ sessionId: SESSION_ID_2 });
    act(() => field().focus());
    release();
    expect(list).not.toHaveBeenCalled();
    unchanged();
    act(() => field().setSelectionRange(prefix.length + 1, prefix.length + 1));
    key('ArrowLeft');
    release();
    await settle();
    expect(list).toHaveBeenCalledExactlyOnceWith('/work');
    expect(selected()?.dataset.skillId).toBe('docs:release');
    key('ArrowDown');
    act(() => { field().dispatchEvent(new KeyboardEvent('keyup', { key: 'ArrowDown', bubbles: true })); });
    expect(list).toHaveBeenCalledTimes(1);
    expect(key('Enter')).toBe(true);
    await settle();
    expect(onChange.mock.calls[0][0]).toBe('Check @docs:release  next');
  });
});

it.each(['focus', 'caret', 'locked', 'owner'])('never replaces a stale local mention after a change in %s', reason => {
  let owns = true;
  const { key, input, unchanged, refresh, selected } = mount({ value: 'Look @al', ownsDictation: () => owns });
  expect(selected()?.dataset.mentionKind).toBe('file');
  const other = document.createElement('button');
  document.body.appendChild(other);
  try {
    if (reason === 'focus') act(() => other.focus());
    if (reason === 'caret') input.setSelectionRange(0, 0);
    if (reason === 'locked') refresh({ locked: true });
    if (reason === 'owner') owns = false;
    key('Enter');
    unchanged();
    expect(input.value).toBe('Look @al');
  } finally {
    other.remove();
  }
});
