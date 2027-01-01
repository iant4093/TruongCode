// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { RemoteStatus } from '../contract';
import { snapshot } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn(), status: vi.fn(), change: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLElement;
const scroll = Element.prototype.scrollIntoView;
const query = (selector: string) => container.querySelector<HTMLButtonElement>(selector);
const toggle = () => query('[role="switch"][aria-label="Keep screen active"]');
const click = async (selector: string) => act(async () => {
  const button = query(selector);
  expect(button, selector).toBeTruthy();
  button!.click();
});

function status(revision: string | null, active = false): RemoteStatus {
  return {
    running: Boolean(revision), screenRevision: revision, keepScreenActive: active,
    port: 38421, pairedClients: 0, pairingCode: revision ? '567890' : null, qrSvg: null,
    lan: { state: 'unavailable', url: null }, lastError: null,
    urls: { lan: null, mdns: null, loopback: 'http://127.0.0.1:38421', tailscale: null,
      directTailscale: null, preferredPairingUrl: null },
    mdns: { active: false, hostname: 'test.local', url: null, warning: null },
    tailscale: { available: false, connected: false, checked: true, machineName: null, tailnetUrl: null,
      tailscaleIp: null, serveEnabled: false, canChangeServe: false, error: null, guidance: null },
  };
}

beforeEach(async () => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  const workspace = snapshot();
  host.status.mockReset().mockResolvedValue(status('first'));
  host.change.mockReset();
  host.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return workspace;
      case 'remote_status': return host.status();
      case 'remote_set_screen_active': return host.change(args);
      case 'remote_stop': return status(null);
      case 'remote_start': return status('restarted');
      case 'get_home_overview': return { workspace_path: workspace.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('No host configured');
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(createElement(App)));
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', ctrlKey: true, cancelable: true }));
  });
  await act(async () => { await vi.dynamicImportSettled(); });
  await click('#settings-tab-server');
  await act(async () => { await vi.dynamicImportSettled(); });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = scroll;
  localStorage.clear();
  sessionStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('requires a local gesture and waits for native confirmation, then releases and resets across restart', async () => {
  expect(toggle()?.getAttribute('aria-checked')).toBe('false');
  expect(host.change).not.toHaveBeenCalled();
  expect(query('#remote-screen-hint')?.textContent).toContain('battery');
  let finish!: (result: RemoteStatus) => void;
  host.change.mockImplementationOnce(() => new Promise<RemoteStatus>(resolve => { finish = resolve; }));
  await act(async () => { toggle()!.focus(); toggle()!.click(); toggle()!.click(); });
  expect(host.change.mock.calls).toEqual([[{ revision: 'first', enable: true }]]);
  expect(toggle()?.disabled).toBe(true);
  expect(toggle()?.getAttribute('aria-checked')).toBe('false');
  const reads = host.status.mock.calls.length;
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(host.status).toHaveBeenCalledTimes(reads);
  await act(async () => { finish(status('second', true)); });
  expect(toggle()?.getAttribute('aria-checked')).toBe('true');
  expect(toggle()?.disabled).toBe(false);
  expect(document.activeElement).toBe(toggle());
  host.change.mockResolvedValueOnce(status('third'));
  await act(async () => { toggle()!.click(); });
  expect(host.change).toHaveBeenLastCalledWith({ revision: 'second', enable: false });
  expect(toggle()?.getAttribute('aria-checked')).toBe('false');
  host.change.mockResolvedValueOnce(status('fourth', true));
  await act(async () => { toggle()!.click(); });
  expect(toggle()?.getAttribute('aria-checked')).toBe('true');
  await click('.remote-stop-button');
  expect(toggle()).toBeNull();
  await click('.remote-start-button');
  expect(toggle()?.getAttribute('aria-checked')).toBe('false');
  expect(host.change).toHaveBeenCalledTimes(3);
});

it('keeps acquisition failures off and refuses late status after Disable', async () => {
  host.change.mockRejectedValueOnce('Display unavailable');
  await act(async () => { toggle()!.click(); });
  expect(toggle()?.getAttribute('aria-checked')).toBe('false');
  expect(query('.remote-error')?.textContent).toContain('Display unavailable');
  let finish!: (result: RemoteStatus) => void;
  host.status.mockImplementationOnce(() => new Promise<RemoteStatus>(resolve => { finish = resolve; }));
  await click('.remote-refresh');
  expect(toggle()?.disabled).toBe(true);
  await click('.remote-stop-button');
  await act(async () => { finish(status('old', true)); });
  expect(toggle()).toBeNull();
  expect(query('[data-pairing-code]')).toBeNull();
  expect(query('.remote-start-button')).toBeTruthy();
});
