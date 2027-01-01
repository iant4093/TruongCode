// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ArtifactLibrary } from '../components/ArtifactLibrary';
import type { ArtifactContent, ArtifactInfo } from '../contract';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), list: vi.fn(), read: vi.fn(), save: vi.fn(), copy: vi.fn(),
  close: vi.fn(), settings: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('../lib/clipboard', () => ({ copyToClipboard: host.copy }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const origin = { workspace: '/work/project', sessionId: 'first' };
const latest: ArtifactInfo = {
  id: 'site', title: '<img src="https://example.invalid">', version: 2, created_at: 10,
  updated_at: 11, file_count: 2, bytes: 63002, entry: 'index.html',
};
const second: ArtifactInfo = {
  ...latest, id: 'notes', version: 1, title: 'Notes', file_count: 1, entry: 'notes.txt', bytes: 4,
};
const source = '</textarea><script>throw Error()</script><iframe src="https://example.invalid"></iframe>' +
  '<a href="https://example.invalid">go</a>\n' + 'a'.repeat(62_000);
const files = { 'assets/lib.js': 'const x = 1;\r\n', 'index.html': source };
const revision: ArtifactContent = { info: latest, files };

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  localStorage.clear();
  Object.values(host).forEach((mock) => mock.mockReset());
  host.invoke.mockImplementation(async (name: string, args: object) => {
    if (name === 'list_artifacts') return host.list(args);
    if (name === 'read_artifact') return host.read(args);
    if (name === 'save_artifact_text') return host.save(args);
    throw new Error('Unexpected native request');
  });
  host.list.mockResolvedValue([latest, second]);
  host.read.mockResolvedValue(revision);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  localStorage.clear();
});

async function open(scope = origin, enabled = false) {
  await act(async () => root.render(createElement(StrictMode, null, createElement(ArtifactLibrary, {
    ...scope, enabled, onClose: host.close, onPreferences: host.settings,
  }))));
}

function deferred<T>() {
  let finish!: (value: T) => void;
  const promise = new Promise<T>((resolve) => { finish = resolve; });
  return { promise, finish };
}

const sourceArea = () => container.querySelector<HTMLTextAreaElement>('.artifact-source');
const button = (label: string) => Array.from(container.querySelectorAll('button')).find((item) =>
  item.textContent?.trim() === label || item.getAttribute('aria-label') === label)!;
const click = async (label: string) => act(async () => button(label).click());
const select = (name: string) => container.querySelector<HTMLSelectElement>('select[aria-label="Artifact ' + name + '"]')!;
async function change(name: string, value: string) {
  await act(async () => {
    const control = select(name);
    control.value = value;
    control.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

it('renders inert plain source when creation is off and copies or saves only the selected file on request', async () => {
  await open();
  expect(host.list.mock.calls).toEqual([[origin]]);
  expect(host.read.mock.calls).toEqual([[{ ...origin, id: 'site', version: 2 }]]);
  expect(host.copy).not.toHaveBeenCalled();
  expect(host.save).not.toHaveBeenCalled();
  expect(container.querySelector('img,iframe,script,a,object,embed')).toBeNull();
  expect(container.querySelector('.artifact-reader-head strong')?.textContent).toBe(latest.title);
  expect(select('file').value).toBe('index.html');
  expect(sourceArea()?.value).toBe(source);
  expect(sourceArea()?.readOnly).toBe(true);
  expect(sourceArea()?.wrap).toBe('soft');
  await click('Wrap lines');
  expect(sourceArea()?.wrap).toBe('off');
  await change('file', 'assets/lib.js');
  expect(sourceArea()?.wrap).toBe('soft');
  host.copy.mockResolvedValue(true);
  await click('Copy');
  expect(host.copy.mock.calls).toEqual([[files['assets/lib.js'], expect.any(Function), expect.any(HTMLElement), { exact: true }]]);
  expect(container.textContent).toContain('Copied file text');
  host.save.mockResolvedValue(true);
  await click('Save as text…');
  expect(host.save.mock.calls).toEqual([[{ ...origin, id: 'site', version: 2, path: 'assets/lib.js' }]]);
  expect(container.textContent).toContain('Saved as plain text');
  expect(host.read).toHaveBeenCalledTimes(1);
  expect(localStorage.length).toBe(0);
});

it('uses historical titles and entry files and rejects late reads after changing version or selection', async () => {
  await open();
  await change('file', 'assets/lib.js');
  const old = {
    info: { ...latest, title: 'Older draft', version: 1, entry: 'start.txt', file_count: 1 },
    files: { 'start.txt': 'history' },
  };
  host.read.mockResolvedValueOnce(old);
  const version = select('version');
  version.focus();
  await change('version', '1');
  expect(document.activeElement).toBe(version);
  expect(host.read).toHaveBeenLastCalledWith({ ...origin, id: 'site', version: 1 });
  expect(container.querySelector('.artifact-reader-head strong')?.textContent).toBe('Older draft');
  expect(select('file').value).toBe('start.txt');
  expect(sourceArea()?.value).toBe('history');
  const delayedLatest = deferred<ArtifactContent>();
  const delayedOld = deferred<ArtifactContent>();
  host.read.mockReturnValueOnce(delayedLatest.promise).mockReturnValueOnce(delayedOld.promise)
    .mockResolvedValueOnce({ info: second, files: { 'notes.txt': 'memo' } });
  await change('version', '2');
  expect(sourceArea()).toBeNull();
  await change('version', '1');
  await act(async () => delayedLatest.finish(revision));
  expect(sourceArea()).toBeNull();
  const items = container.querySelectorAll<HTMLButtonElement>('.artifact-item');
  await act(async () => {
    items[0]!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
  });
  expect(document.activeElement).toBe(items[1]);
  expect(items[1]?.getAttribute('aria-pressed')).toBe('true');
  expect(host.read).toHaveBeenLastCalledWith({ ...origin, id: 'notes', version: 1 });
  await act(async () => delayedOld.finish(old));
  expect(sourceArea()?.value).toBe('memo');
  expect(select('file').value).toBe('notes.txt');
});

it('clears loaded text during refresh and isolates same-id results across workspaces and chats', async () => {
  await open();
  const refresh = deferred<ArtifactInfo[]>();
  const otherProject = deferred<ArtifactContent>();
  host.list.mockReturnValueOnce(refresh.promise);
  await click('Refresh artifacts');
  expect(sourceArea()).toBeNull();
  host.read.mockReturnValueOnce(otherProject.promise);
  await open({ ...origin, workspace: 'D:\\work\\demo' });
  expect(host.read).toHaveBeenLastCalledWith({
    sessionId: 'first', workspace: 'D:\\work\\demo', id: 'site', version: 2,
  });
  await act(async () => refresh.finish([]));
  expect(container.textContent).not.toContain('No artifacts');
  host.list.mockResolvedValue([]);
  await open({ sessionId: 'second', workspace: 'D:\\work\\demo' }, true);
  await act(async () => otherProject.finish(revision));
  expect(sourceArea()).toBeNull();
  expect(container.textContent).toContain('No artifacts in this chat');
  expect(container.textContent).toContain('Build mode');
  expect(button('Open Preferences')).toBeUndefined();
  expect(host.read).toHaveBeenCalledTimes(2);
});

it('offers retries for failed and mismatched reads without exposing native details or invalid source', async () => {
  host.list.mockRejectedValueOnce(new Error('private path')).mockResolvedValueOnce([latest, latest]);
  host.read.mockResolvedValueOnce({ ...revision, info: { ...latest, id: 'other' } })
    .mockResolvedValueOnce({ ...revision, info: { ...latest, version: 1 } })
    .mockResolvedValueOnce({ ...revision, info: { ...latest, entry: 'constructor' } })
    .mockRejectedValueOnce(new Error('private path'));
  await open();
  expect(container.textContent).toContain('Could not list');
  expect(container.textContent).not.toContain('private path');
  await click('Retry');
  expect(host.read).not.toHaveBeenCalled();
  await click('Retry');
  for (let i = 0; i < 4; i++) {
    expect(container.textContent).toContain('Could not load this version');
    expect(container.textContent).not.toContain('private path');
    expect(sourceArea()).toBeNull();
    expect(button('Save as text…')).toBeUndefined();
    await click('Retry');
  }
  expect(sourceArea()?.value).toBe(source);
  expect(host.save).not.toHaveBeenCalled();
});

it('distinguishes canceled saves, failures, and stale completion notices', async () => {
  host.copy.mockResolvedValue(false);
  const writing = deferred<boolean>();
  host.save.mockResolvedValueOnce(false).mockRejectedValueOnce(new Error('private path'))
    .mockReturnValueOnce(writing.promise);
  await open();
  await click('Copy');
  expect(container.textContent).toContain('Could not copy');
  await click('Save as text…');
  expect(container.textContent).toContain('Save canceled');
  await click('Save as text…');
  expect(container.textContent).toContain('Choose a new .txt file');
  expect(container.textContent).not.toContain('private path');
  await click('Save as text…');
  expect(button('Saving…').disabled).toBe(true);
  expect(button('Copy').disabled).toBe(true);
  await change('file', 'assets/lib.js');
  await act(async () => writing.finish(true));
  expect(container.textContent).not.toContain('Saved as plain text');
  expect(button('Save as text…').disabled).toBe(false);
});

it.each(['file', 'version', 'workspace', 'chat', 'refresh', 'focus', 'blur', 'inactive'] as const)(
  'retires a pending artifact write and fallback on %s, even for identical returned content', async (changeTo) => {
    await open();
    const pending = deferred<boolean>();
    host.copy.mockReturnValueOnce(pending.promise).mockResolvedValue(true);
    const copy = button('Copy');
    copy.focus();
    await click('Copy');
    expect(host.copy).toHaveBeenCalledExactlyOnceWith(source, expect.any(Function), copy, { exact: true });
    const current = host.copy.mock.calls[0][1];
    expect(current()).toBe(true);
    expect(document.activeElement).toBe(copy);
    expect(copy.getAttribute('aria-disabled')).toBe('true');
    expect(copy.getAttribute('aria-busy')).toBe('true');
    expect(button('Save as text…').disabled).toBe(true);
    if (changeTo === 'file') {
      await change('file', 'assets/lib.js');
      await change('file', 'index.html');
    }
    if (changeTo === 'version') {
      host.read.mockResolvedValueOnce({ ...revision, info: { ...latest, version: 1 } });
      await change('version', '1');
      await change('version', '2');
    }
    if (changeTo === 'workspace') await open({ ...origin, workspace: '/other' });
    if (changeTo === 'chat') await open({ ...origin, sessionId: 'other' });
    if (changeTo === 'refresh') await click('Refresh artifacts');
    if (changeTo === 'focus') {
      sourceArea()!.focus();
      sourceArea()!.setSelectionRange(2, 10, 'backward');
    }
    if (changeTo === 'blur') {
      window.dispatchEvent(new Event('blur'));
      window.dispatchEvent(new Event('focus'));
    }
    if (changeTo === 'inactive') container.setAttribute('inert', '');
    expect(sourceArea()!.value).toBe(source);
    expect(current()).toBe(false);
    const focused = document.activeElement;
    await act(async () => pending.finish(changeTo === 'version' || changeTo === 'refresh'));
    expect(container.querySelector('.artifact-footer [role]')).toBeNull();
    expect(document.activeElement).toBe(focused);
    if (changeTo === 'focus') {
      expect([sourceArea()!.selectionStart, sourceArea()!.selectionEnd, sourceArea()!.selectionDirection])
        .toEqual([2, 10, 'backward']);
    }
    if (changeTo === 'inactive') {
      await click('Copy');
      expect(host.copy).toHaveBeenCalledOnce();
      container.removeAttribute('inert');
    }
    expect(button('Save as text…').disabled).toBe(false);
    await click('Copy');
    expect(host.copy).toHaveBeenCalledTimes(2);
    expect(container.textContent).toContain('Copied file text.');
    expect(host.save).not.toHaveBeenCalled();
  },
);

it('keeps Copy and Save mutually exclusive through repeated keyboard and assistive activations', async () => {
  await open();
  const copying = deferred<boolean>(), saving = deferred<boolean>();
  host.copy.mockReturnValueOnce(copying.promise).mockResolvedValue(true);
  host.save.mockReturnValueOnce(saving.promise);
  const copy = button('Copy'), save = button('Save as text…');
  copy.focus();
  await act(async () => {
    copy.click();
    copy.click();
    save.click();
  });
  expect(host.copy).toHaveBeenCalledOnce();
  expect(host.save).not.toHaveBeenCalled();
  expect(button('Copying…')).toBe(copy);
  expect(save.disabled).toBe(true);
  await act(async () => copying.finish(false));
  expect(copy.hasAttribute('aria-disabled')).toBe(false);
  expect(save.disabled).toBe(false);
  for (const key of ['Enter', ' ']) {
    const held = new KeyboardEvent('keydown', { key, repeat: true, bubbles: true, cancelable: true });
    copy.dispatchEvent(held);
    expect(held.defaultPrevented).toBe(true);
  }
  const next = new KeyboardEvent('keydown', { key: 'Tab', repeat: true, bubbles: true, cancelable: true });
  copy.dispatchEvent(next);
  expect(next.defaultPrevented).toBe(false);
  await act(async () => {
    save.click();
    copy.click();
    save.click();
  });
  expect(host.save).toHaveBeenCalledExactlyOnceWith({ ...origin, id: 'site', version: 2, path: 'index.html' });
  expect(host.copy).toHaveBeenCalledOnce();
  expect(copy.disabled).toBe(true);
  await act(async () => saving.finish(false));
  expect(container.textContent).toContain('Save canceled.');
  await click('Copy');
  expect(container.textContent).toContain('Copied file text.');
  expect(host.read).toHaveBeenCalledOnce();
});
