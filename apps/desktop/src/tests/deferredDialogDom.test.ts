// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { DiagnosticsDialog, prepareWorkspaceDialogs } from '../components/DeferredDialogs';
import { createDiagnosticCapture, type DiagnosticAction } from '../lib/diagnostics';
import { initialState } from '../lib/workbench';

const host = vi.hoisted(() => ({
  invoke: vi.fn(),
  request: vi.fn(),
  loaded() {},
  fail() {},
}));

vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('../lib/deferredPanel', async () => {
  const { localFeature } = await import('../lib/localFeature');
  return {
    panel: (load: () => Promise<Record<string, unknown>>, url: string, key: string) =>
      localFeature(async (attempt) => {
        host.request(url, attempt);
        await new Promise<void>((done, fail) => {
          host.loaded = done;
          host.fail = () => fail(new Error('private loader error'));
        });
        return (await load())[key];
      }),
  };
});

const capture = createDiagnosticCapture(initialState(), {
  appVersion: '1.0.0', platform: 'mac', desktop: true, narrow: false, running: 0,
});
let root: Root;
let container: HTMLDivElement;
const close = vi.fn(() => root.render(null));
const focused = () => document.activeElement?.textContent;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  host.invoke.mockResolvedValue(null);
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

function open(action: DiagnosticAction) {
  return act(async () => root.render(createElement(StrictMode, null, createElement(DiagnosticsDialog, {
    action,
    capture,
    onRefresh: () => capture,
    onClose: close,
  }))));
}

function key(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...init });
  act(() => { document.activeElement?.dispatchEvent(event); });
  return event.defaultPrevented;
}

it('keeps a cold dialog cancellable, retries locally and discards superseded native actions', async () => {
  expect(host.request).not.toHaveBeenCalled();
  prepareWorkspaceDialogs();
  prepareWorkspaceDialogs();
  expect(host.invoke).not.toHaveBeenCalled();
  expect(container.childElementCount).toBe(0);
  await open('open');
  expect(host.request).toHaveBeenCalledExactlyOnceWith('__packaged_panel__/WorkspaceDialogs', 0);
  expect(container.querySelector('[role="dialog"]')?.getAttribute('aria-modal')).toBe('true');
  expect(focused()).toBe('Cancel');
  expect(key('Tab')).toBe(true);
  expect(focused()).toBe('Cancel');
  expect(key('Escape', { isComposing: true })).toBe(false);
  expect(close).not.toHaveBeenCalled();
  expect(key('Escape')).toBe(true);
  expect(close).toHaveBeenCalledTimes(1);
  expect(container.childElementCount).toBe(0);

  await open('save');
  expect(host.request).toHaveBeenCalledTimes(1);
  await act(async () => host.fail());
  expect(container.querySelector('[role="alert"]')?.textContent).toContain('Could not load');
  expect(container.textContent).not.toContain('private loader error');
  prepareWorkspaceDialogs();
  expect(host.request).toHaveBeenCalledTimes(1);
  expect(key('Tab', { shiftKey: true })).toBe(true);
  expect(focused()).toBe('Retry');
  expect(key('Tab')).toBe(true);
  expect(focused()).toBe('Cancel');
  expect(key('Tab')).toBe(true);
  expect(focused()).toBe('Retry');
  await act(async () => (document.activeElement as HTMLButtonElement).click());
  expect(host.request.mock.calls[1]).toEqual(['__packaged_panel__/WorkspaceDialogs', 1]);
  expect(focused()).toBe('Cancel');
  await act(async () => (document.activeElement as HTMLButtonElement).click());
  expect(close).toHaveBeenCalledTimes(2);
  expect(container.childElementCount).toBe(0);

  await open('inspect');
  await act(async () => { host.loaded(); await vi.dynamicImportSettled(); });
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Close diagnostics');
  expect(host.invoke).not.toHaveBeenCalled();
  expect(key('Escape')).toBe(true);
  await open('open');
  expect(host.request).toHaveBeenCalledTimes(2);
  expect(host.invoke.mock.calls).toEqual([['open_diagnostics_capture']]);
});
