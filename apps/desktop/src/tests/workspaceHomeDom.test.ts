// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { effectiveKeymap } from '../lib/keymap';
import { WorkspaceModal } from '../components/WorkspaceModal';
import { ContextMenuHost, hideContextMenu } from '../components/ContextMenu';
import { homeFolderPath } from '../lib/workspaceHome';

const home = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/path', () => ({ homeDir: home }));

const submit = vi.fn();
const cancel = vi.fn();
const browse = vi.fn();
let root: Root;
let host: HTMLDivElement;
const input = () => host.querySelector<HTMLInputElement>('input')!;
const form = () => host.querySelector('form')!;
const confirm = () => host.querySelector<HTMLButtonElement>('button[type=submit]')!;
const render = (props?: Partial<ComponentProps<typeof WorkspaceModal>>) => act(async () => {
  root.render(createElement(WorkspaceModal, {
    currentPath: '/work/team', startAtHome: true, busy: false, error: null,
    onSubmit: submit, onCancel: cancel, onBrowse: browse, ...props,
  }));
});
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(navigator, 'platform', 'get').mockReturnValue('MacIntel');
  vi.clearAllMocks();
  home.mockReset();
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('accepts only a local absolute non-root home path on the matching platform', () => {
  expect(homeFolderPath('/Users/青 User/', false)).toBe('/Users/青 User');
  expect(homeFolderPath('C:\\Users\\Ada Lovelace\\', true)).toBe('C:/Users/Ada Lovelace');
  for (const path of [false, null, 8, {}, '/', '//share/home', '', 'Users/me', '/a/b\r', '/a/./b',
    '/a/../b', '/a/ b', '/a//', '/a\u202e', '\\\\server\\test', 'C:/', 'C:\\', 'C://', 'C:',
    'C:\\Users\\.', 'C:/Users/a.', 'C:/Users/name:other', 'C:/Users/*', 'C:\\Users\\x\\..']) {
    expect(homeFolderPath(path, true)).toBeNull();
    expect(homeFolderPath(path, false)).toBeNull();
  }
  expect(homeFolderPath('C:\\Users\\demo', false)).toBeNull();
  expect(homeFolderPath('/Users/demo', true)).toBeNull();
});

it('shows the current workspace until the editable home proposal is explicitly confirmed', async () => {
  let answer!: (value: string) => void;
  home.mockReturnValueOnce(new Promise(resolve => { answer = resolve; }));
  await render();
  expect(input().value).toBe('');
  expect(input().disabled && confirm().disabled).toBe(true);
  expect(document.activeElement).toBe(host.querySelector('[role=dialog]'));
  expect(host.querySelector('.workspace-current')?.textContent).toContain('/work/team');
  expect(host.textContent).toContain('private files');
  await act(async () => form().dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })));
  await act(async () => answer('/Users/demo/'));
  expect(input().value).toBe('/Users/demo');
  expect(input().selectionEnd).toBe(input().value.length);
  expect(input().selectionStart).toBe(0);
  expect(document.activeElement).toBe(input());
  for (const key of [{ repeat: true }, { isComposing: true }]) {
    const enter = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', ...key });
    input().dispatchEvent(enter);
    expect(enter.defaultPrevented).toBe(true);
  }
  expect(submit).not.toHaveBeenCalled();
  await act(async () => confirm().click());
  expect(submit).toHaveBeenCalledExactlyOnceWith('/Users/demo');
});

it('leaves Escape and Tab to the path edit menu and requires a fresh Enter after Escape-up', async () => {
  const container = document.body.appendChild(document.createElement('div'));
  const menus = createRoot(container);
  const key = async (key: string, extras: KeyboardEventInit = {}, type = 'keydown') => {
    const event = new KeyboardEvent(type, { key, bubbles: true, cancelable: true, ...extras });
    await act(async () => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  try {
    await render({ startAtHome: false });
    act(() => menus.render(createElement(ContextMenuHost)));
    input().setSelectionRange(1, 5, 'backward');
    for (const [name, shiftKey] of [['Tab', false], ['Tab', true], ['Escape', false]] as const) {
      await key('F10', { shiftKey: true });
      expect(document.activeElement?.closest('#edit-context-menu')).toBeTruthy();
      expect(await key(name, { shiftKey })).toBe(true);
      expect(document.querySelector('#edit-context-menu')).toBeNull();
      expect(document.activeElement).toBe(input());
      expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 5, 'backward']);
    }
    expect(await key('Escape', { repeat: true })).toBe(true);
    expect(await key('Enter')).toBe(true);
    expect(await key('Enter', { repeat: true })).toBe(true);
    await key('Escape', {}, 'keyup');
    expect(await key('Enter')).toBe(false);
    await key('Escape', { isComposing: true });
    await key('Escape', { keyCode: 229 });
    expect(cancel).not.toHaveBeenCalled();
    expect(submit).not.toHaveBeenCalled();
    await key('Escape');
    expect(cancel).toHaveBeenCalledOnce();
  } finally {
    act(() => { hideContextMenu(); menus.unmount(); });
    container.remove();
  }
});

it('keeps a cancelled home lookup out of the next ordinary workspace dialog', async () => {
  let answer!: (value: string) => void;
  home.mockReturnValueOnce(new Promise(resolve => { answer = resolve; }));
  await render();
  await act(async () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })));
  expect(cancel).toHaveBeenCalledOnce();
  await act(async () => root.render(null));
  await render({ startAtHome: false });
  await act(async () => answer('/Users/stale'));
  expect(input().value).toBe('/work/team');
  expect(home).toHaveBeenCalledOnce();
  expect(submit).not.toHaveBeenCalled();
});

it('keeps native failure details private and protects a pending folder choice against Enter', async () => {
  home.mockRejectedValueOnce(new Error('/private/details'));
  await render();
  expect(host.textContent).not.toContain('/private/details');
  expect(host.querySelector('[role=alert]')?.textContent).toContain('Home folder unavailable');
  expect(input().value).toBe('');
  let answer!: (value: string) => void;
  browse.mockReturnValueOnce(new Promise(resolve => { answer = resolve; }));
  await act(async () => host.querySelector<HTMLButtonElement>('.workspace-browse')!.click());
  expect(input().disabled && confirm().disabled).toBe(true);
  await act(async () => form().dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })));
  await act(async () => answer('/work/safe'));
  expect(host.querySelector('[role=alert]')).toBeNull();
  expect(input().value).toBe('/work/safe');
  expect(submit).not.toHaveBeenCalled();
  await act(async () => confirm().click());
  expect(submit).toHaveBeenCalledExactlyOnceWith('/work/safe');
});

it.each([true, false])('honors the Add project shortcut and ignores repeated or composing keys (mac %s)', async mac => {
  const map = effectiveKeymap({}, mac);
  let resolve!: (value: string) => void;
  browse.mockReturnValueOnce(new Promise(answer => { resolve = answer; }));
  await render({ startAtHome: false, browseKeymap: map });
  const shortcut = async (init: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key: 'o', code: 'KeyO', ctrlKey: !mac, metaKey: mac,
      bubbles: true, cancelable: true, ...init });
    await act(async () => { input().dispatchEvent(event); });
  };
  expect(host.querySelector('button.workspace-browse')?.getAttribute('aria-keyshortcuts'))
    .toBe(mac ? 'Meta+O' : 'Control+O');
  for (const opts of [{ isComposing: true }, { repeat: true }, { shiftKey: true }, { key: 'Dead' }]) await shortcut(opts);
  expect(browse).not.toHaveBeenCalled();
  await shortcut();
  await shortcut();
  expect(browse).toHaveBeenCalledOnce();
  expect(input().disabled && confirm().disabled).toBe(true);
  await act(async () => resolve('/work/next'));
  expect(input().value).toBe('/work/next');
  expect(submit).not.toHaveBeenCalled();
  await act(async () => confirm().click());
  expect(submit).toHaveBeenCalledExactlyOnceWith('/work/next');
});

it('does not open a folder selector on an unbound chord or leak failed picker details', async () => {
  browse.mockRejectedValueOnce(new Error('/other/private/path'));
  await render({ startAtHome: false, browseKeymap: effectiveKeymap({ openProject: [] }, false) });
  expect(host.querySelector('button.workspace-browse')?.hasAttribute('aria-keyshortcuts')).toBe(false);
  await act(async () => {
    input().dispatchEvent(new KeyboardEvent('keydown', { key: 'o', code: 'KeyO', ctrlKey: true, bubbles: true }));
  });
  expect(browse).not.toHaveBeenCalled();
  await act(async () => host.querySelector<HTMLButtonElement>('button.workspace-browse')!.click());
  expect(browse).toHaveBeenCalledOnce();
  expect(input().value).toBe('/work/team');
  expect(host.querySelector('[role=alert]')?.textContent).toContain('Could not choose');
  expect(host.textContent).not.toContain('/other/private/path');
  expect(submit).not.toHaveBeenCalled();
});

it('cycles the ordinary folder actions even when native Tab skips buttons', async () => {
  await render({ startAtHome: false });
  const choose = host.querySelector('button.workspace-browse')!;
  const back = host.querySelector('.workspace-actions button')!;
  const tab = (shiftKey = false) => {
    const event = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true, shiftKey });
    document.activeElement!.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  };
  input().setSelectionRange(1, 5, 'backward');
  for (const target of [choose, back, confirm(), input()]) {
    tab();
    expect(document.activeElement).toBe(target);
  }
  expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([1, 5, 'backward']);
  await render({ startAtHome: false, turn: 'wait' });
  expect(confirm().disabled).toBe(true);
  tab(true);
  expect(document.activeElement).toBe(back);
  tab(true);
  expect(document.activeElement).toBe(choose);
  await render({ startAtHome: false, busy: true });
  tab();
  expect(document.activeElement).toBe(host.querySelector('[role=dialog]'));
  expect(browse).not.toHaveBeenCalled();
  expect(cancel).not.toHaveBeenCalled();
  expect(submit).not.toHaveBeenCalled();
});

it('keeps both draft choice and confirmation reachable without accepting implicit Enter', async () => {
  const folders = [{ label: 'notes', workspace: '/work/notes' }, { label: 'idea', workspace: '/work/idea' }];
  await render({ startAtHome: false, draftFolders: folders });
  const choices = [...host.querySelectorAll<HTMLButtonElement>('.workspace-draft-folder')];
  const tab = (options: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true, ...options });
    document.activeElement!.dispatchEvent(event);
    return event.defaultPrevented;
  };
  expect(document.activeElement).toBe(input());
  for (const options of [{ isComposing: true }, { altKey: true }, { ctrlKey: true }, { metaKey: true }]) {
    expect(tab(options)).toBe(false);
    expect(document.activeElement).toBe(input());
  }
  expect(tab({ shiftKey: true })).toBe(true);
  expect(document.activeElement).toBe(choices[1]);
  tab({ shiftKey: true });
  expect(document.activeElement).toBe(choices[0]);
  await act(async () => choices[0].click());
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('/work/notes');
  for (const options of [{}, { repeat: true }, { isComposing: true }]) {
    const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...options });
    input().dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  }
  tab();
  expect(document.activeElement).toBe(host.querySelector('.workspace-browse'));
  tab();
  expect(document.activeElement).toBe(host.querySelector('.workspace-actions .button'));
  tab();
  expect(document.activeElement).toBe(confirm());
  expect(submit).not.toHaveBeenCalled();
  await act(async () => confirm().click());
  expect(submit).toHaveBeenCalledExactlyOnceWith('/work/notes');
});

it('keeps Home review and a pending native folder choice separate from draft suggestions', async () => {
  const draftFolders = [{ label: 'notes', workspace: '/work/notes' }];
  home.mockResolvedValueOnce('/Users/home');
  await render({ draftFolders });
  expect(host.querySelector('.workspace-draft-folder')).toBeNull();
  expect(input().value).toBe('/Users/home');
  await act(async () => root.render(null));
  await render({ startAtHome: false, draftFolders });
  const folder = host.querySelector<HTMLButtonElement>('.workspace-draft-folder')!;
  let finish!: (value: string) => void;
  browse.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await act(async () => host.querySelector<HTMLButtonElement>('.workspace-browse')!.click());
  expect(folder.disabled).toBe(true);
  await act(async () => folder.click());
  expect(input().value).toBe('/work/team');
  await act(async () => finish('/chosen/folder'));
  expect(input().value).toBe('/chosen/folder');
  expect(folder.disabled).toBe(false);
  expect(submit).not.toHaveBeenCalled();
});
