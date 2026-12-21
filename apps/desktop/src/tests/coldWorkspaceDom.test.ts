// @vitest-environment jsdom
import { act, createElement, useLayoutEffect, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FilesPanel, FileViewer } from '../components/DeferredPanels';

const modules = vi.hoisted(() => {
  function gate() {
    let finish!: () => void;
    const wait = new Promise<void>((resolve) => { finish = resolve; });
    return { finish, wait, started: vi.fn(), mounted: vi.fn() };
  }
  return { readers: gate(), files: gate() };
});
vi.mock('../components/WorkspaceReaders', async () => {
  modules.readers.started();
  await modules.readers.wait;
  return { WorkspaceReaders: {
    FileViewer({ path, initialWatchSeq, watchEvent }: ComponentProps<typeof FileViewer>) {
      useLayoutEffect(() => { modules.readers.mounted(path, initialWatchSeq, watchEvent?.seq); }, []);
      return createElement('div', null, path);
    },
  } };
});
vi.mock('../components/FilesPanel', async () => {
  modules.files.started();
  await modules.files.wait;
  return {
    FilesPanel({ workspacePath, open }: ComponentProps<typeof FilesPanel>) {
      useLayoutEffect(() => { modules.files.mounted(workspacePath); }, []);
      return createElement('div', { hidden: !open }, workspacePath);
    },
  };
});

let root: Root;
let node: HTMLDivElement;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(() => {
  act(() => root.unmount());
  node.remove();
  vi.unstubAllGlobals();
});

it('keeps file shortcuts available during a cold read, yields to approval and preserves a new file’s watch sequence', async () => {
  const close = vi.fn();
  const pick = vi.fn();
  const show = (path: string, seq: number, suspended = false) => act(async () => {
    root.render(createElement(FileViewer, {
      key: path, path, suspended, onClose: close, file: null, loading: true, error: null,
      editors: [], revealLabel: 'Reveal', onRetry: vi.fn(), onRefresh: async () => null,
      onOpenInEditor: vi.fn(), onReveal: vi.fn(), onOpenFile: vi.fn(),
      watchEvent: { seq, kind: 'changed' },
      tabs: {
        tabs: { workspace: '/demo', root: 'one', active: path, paths: [path], closed: [] },
        isMac: false, overrides: {}, onAction: vi.fn(), onNew: pick,
      },
    }));
  });
  function key(key: string, init: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
    act(() => { window.dispatchEvent(event); });
    return event.defaultPrevented;
  }
  await show('one.txt', 1);
  expect(document.activeElement).toBe(node.querySelector('.file-tabs [aria-selected=true]'));
  expect(key('p', { ctrlKey: true })).toBe(true);
  expect(pick).toHaveBeenCalledOnce();
  expect(key('Escape', { isComposing: true })).toBe(false);
  expect(key('Escape', { repeat: true })).toBe(true);
  expect(close).not.toHaveBeenCalled();
  await show('one.txt', 1, true);
  expect(node.querySelector('.file-viewer-layer[inert]')).not.toBeNull();
  expect(key('Escape')).toBe(false);
  expect(key('Tab')).toBe(false);
  expect(close).not.toHaveBeenCalled();
  await show('one.txt', 1);
  expect(key('Escape')).toBe(true);
  expect(close).toHaveBeenCalledOnce();
  await act(async () => root.render(null));
  expect(key('p', { ctrlKey: true })).toBe(false);
  await show('two.txt', 4);
  await show('two.txt', 5);
  await act(async () => { modules.readers.finish(); await vi.dynamicImportSettled(); });
  expect(modules.readers.started).toHaveBeenCalledOnce();
  expect(modules.readers.mounted).toHaveBeenCalledExactlyOnceWith('two.txt', 4, 5);
  expect(node.textContent).toBe('two.txt');
});

it('leaves a hidden tree cold and never mounts a cancelled workspace when its import resolves', async () => {
  const show = (workspacePath: string, open: boolean) => act(async () => {
    root.render(createElement(FilesPanel, {
      key: workspacePath, workspacePath, open, editors: [], activePath: null, revealLabel: 'Reveal',
      onClose: vi.fn(), onOpenFile: vi.fn(), onOpenInEditor: vi.fn(), onReveal: vi.fn(),
    }));
  });
  await show('/first', false);
  expect(modules.files.started).not.toHaveBeenCalled();
  expect(node.querySelector('#dock-panel-files[hidden][inert]')).not.toBeNull();
  await show('/first', true);
  expect(node.querySelector('[role=status]')?.textContent).toContain('Files');
  await show('/next', false);
  await act(async () => { modules.files.finish(); await vi.dynamicImportSettled(); });
  expect(modules.files.started).toHaveBeenCalledOnce();
  expect(modules.files.mounted).not.toHaveBeenCalled();
  await show('/next', true);
  await show('/next', false);
  expect(modules.files.mounted).toHaveBeenCalledExactlyOnceWith('/next');
  expect(node.firstElementChild?.hasAttribute('hidden')).toBe(true);
});
