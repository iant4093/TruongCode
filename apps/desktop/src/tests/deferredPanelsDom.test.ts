// @vitest-environment jsdom
import { act, createElement, StrictMode, useLayoutEffect, useRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { prepareCommentViewer, TerminalPanel } from '../components/DeferredPanels';
import type { TerminalPanelProps } from '../components/TerminalPanel';
import { localFeature, useLocalFeature } from '../lib/localFeature';

const reader = vi.hoisted(() => {
  let finish!: () => void;
  const waiting = new Promise<void>(resolve => { finish = resolve; });
  return { finish, waiting, imported: vi.fn(), mounted: vi.fn() };
});
vi.mock('../components/WorkspaceReaders', async () => {
  reader.imported();
  await reader.waiting;
  return { WorkspaceReaders: { FileViewer: reader.mounted } };
});

const host = vi.hoisted(() => {
  let finish!: () => void;
  const waiting = new Promise<void>((resolve) => { finish = resolve; });
  return { finish, waiting, imported: vi.fn(), started: vi.fn(), disposed: vi.fn() };
});
vi.mock('../components/TerminalPanel', async () => {
  host.imported();
  await host.waiting;
  return {
    TerminalPanel({ workspacePath, open, terminalFontSize, onConnected }: TerminalPanelProps) {
      const original = useRef(workspacePath);
      useLayoutEffect(() => {
        onConnected?.();
        host.started(original.current);
        return () => { host.disposed(); };
      }, [onConnected]);
      return createElement('div', { 'data-live': open }, String(terminalFontSize));
    },
  };
});

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

it('prepares the local reader only on request without mounting a viewer or consuming a jump', async () => {
  const ready = vi.fn();
  expect(reader.imported).not.toHaveBeenCalled();
  const first = prepareCommentViewer().then(ready);
  const second = prepareCommentViewer().then(ready);
  await vi.waitFor(() => expect(reader.imported).toHaveBeenCalledOnce());
  expect(ready).not.toHaveBeenCalled();
  reader.finish();
  await Promise.all([first, second]);
  expect(ready).toHaveBeenCalledTimes(2);
  await prepareCommentViewer();
  expect(reader.imported).toHaveBeenCalledOnce();
  expect(reader.mounted).not.toHaveBeenCalled();
});

it('only opens the requested workspace, cancels cold starts and retains the first live terminal', async () => {
  const onClosePanel = vi.fn();
  const show = (extra: Partial<TerminalPanelProps & { blocked: boolean }> = {}) =>
    act(async () => root.render(createElement(TerminalPanel, {
      open: true, visible: true, blocked: false, workspacePath: '/one', shortcut: 'Ctrl+J',
      terminalFontSize: 13, onClosePanel, ...extra,
    })));
  await show({ open: false });
  await show({ visible: false });
  await show({ blocked: true });
  expect(host.imported).not.toHaveBeenCalled();
  expect(container.childElementCount).toBe(0);

  await show();
  expect(document.activeElement).toBe(container.querySelector('.terminal-placeholder'));
  expect(container.querySelector('[role="status"]')?.textContent).toContain('terminal');
  expect(host.started).not.toHaveBeenCalled();
  const escape = (isComposing: boolean) => document.activeElement!.dispatchEvent(
    new KeyboardEvent('keydown', { key: 'Escape', isComposing, bubbles: true, cancelable: true }));
  expect(escape(true)).toBe(true);
  expect(onClosePanel).not.toHaveBeenCalled();
  expect(escape(false)).toBe(false);
  expect(onClosePanel).toHaveBeenCalledOnce();
  await show({ open: false });
  await show();
  await show({ blocked: true });
  expect(container.childElementCount).toBe(0);
  await show({ workspacePath: '/two' });
  expect(onClosePanel).toHaveBeenCalledTimes(2);
  await show({ open: false, workspacePath: '/two' });
  const owner = { sessionId: 'one', createdAt: 42, parentId: null };
  for (const replacement of [{ ...owner, sessionId: 'two' }, { ...owner, createdAt: 43 }, null]) {
    const closes = onClosePanel.mock.calls.length;
    await show({ chat: owner });
    await show({ chat: { ...owner } });
    expect(onClosePanel).toHaveBeenCalledTimes(closes);
    await show({ chat: replacement });
    expect(onClosePanel).toHaveBeenCalledTimes(closes + 1);
    expect(container.childElementCount).toBe(0);
    await show({ open: false });
  }
  await act(async () => { host.finish(); await vi.dynamicImportSettled(); });
  expect(host.imported).toHaveBeenCalledOnce();
  expect(host.started).not.toHaveBeenCalled();
  expect(container.childElementCount).toBe(0);

  await show({ workspacePath: '/two', terminalFontSize: 18 });
  expect(host.started).toHaveBeenCalledExactlyOnceWith('/two');
  expect(container.textContent).toBe('18');
  await show({ open: false, workspacePath: '/two' });
  expect(container.querySelector('[data-live="false"]')).not.toBeNull();
  await show({ visible: false, workspacePath: '/two' });
  expect(host.disposed).not.toHaveBeenCalled();
  await show({ workspacePath: '/two', terminalFontSize: 16 });
  expect(container.textContent).toBe('16');
  expect(host.started).toHaveBeenCalledOnce();
  await act(async () => root.render(null));
  expect(host.disposed).toHaveBeenCalledOnce();
});

it('shares in-flight loads, waits for explicit retry and never mounts a canceled request', async () => {
  let complete!: (value: string) => void;
  const load = vi.fn(async (attempt: number) => {
    if (attempt === 0) throw new Error('Interrupted local load');
    return new Promise<string>((resolve) => { complete = resolve; });
  });
  const feature = localFeature(load);
  function Consumer({ enabled }: { enabled: boolean }) {
    const { Component, failed, retry } = useLocalFeature(feature, enabled);
    if (failed) return createElement('button', { onClick: retry }, 'Retry');
    return createElement('span', null, Component ?? 'Waiting');
  }
  const show = (enabled: boolean) =>
    act(async () => root.render(createElement(StrictMode, null, createElement(Consumer, { enabled }))));
  await show(false);
  expect(load).not.toHaveBeenCalled();
  await show(true);
  expect(load).toHaveBeenCalledExactlyOnceWith(0);
  expect(container.textContent).toBe('Retry');
  await act(async () => container.querySelector('button')!.click());
  expect(load.mock.calls).toEqual([[0], [1]]);
  expect(container.textContent).toBe('Waiting');
  await show(false);
  await act(async () => complete('Ready'));
  expect(container.textContent).toBe('Waiting');
  await show(true);
  expect(container.textContent).toBe('Ready');
  expect(load).toHaveBeenCalledTimes(2);
});
