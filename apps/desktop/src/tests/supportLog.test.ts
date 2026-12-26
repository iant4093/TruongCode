// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { DiagnosticsDialog } from '../components/DiagnosticsDialog';
import { discardSupportLog, previewSupportLog, saveSupportLog } from '../contract';
import { captureJson, createDiagnosticCapture, type DiagnosticAction } from '../lib/diagnostics';
import { checkedSupportLog } from '../lib/supportLog';
import { initialState } from '../lib/workbench';

const host = vi.hoisted(() => ({ invoke: vi.fn(), refresh: vi.fn(), close: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const launch = createDiagnosticCapture({ ...initialState(), warnings: ['PRIVATE prompt'] }, {
  appVersion: '1.0.1', platform: 'windows', desktop: true, narrow: false, running: 0,
});
const live = { ...launch, version: '1.0.2', warnings: 3 };
const events = {
  turns_completed: 4, turns_cancelled: 0, turns_failed: 1, turns_at_step_limit: 0,
  tool_results: 12, tool_errors: 2, tool_previews: 1, context_compactions: 0,
  retry_network: 1, retry_rate_limit: 2, retry_server: 0, retry_other: 3,
};
const report = {
  format: 'truongcode.support.v1', architecture: 'arm64', debug_build: false,
  uptime_minutes: 27, capture: live, events,
};
const ticket = '1801d52a-afaa-441c-a403-789987654321';
const next = 'b73760c7-5e74-476c-8371-321987654321';
const contents = JSON.stringify(report, null, 2);
const valid = { ticket, contents };

let container: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  host.invoke.mockReset();
  host.refresh.mockReset().mockReturnValue(live);
  host.close.mockReset();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});
const button = (label: string) => Array.from(container.querySelectorAll('button')).find((item) =>
  item.textContent?.trim() === label || item.getAttribute('aria-label') === label)!;
const click = (label: string) => act(async () => button(label).click());
const file = () => container.querySelector('pre');
async function render(action: DiagnosticAction = 'support') {
  await act(async () => root.render(createElement(StrictMode, null, createElement(DiagnosticsDialog, {
    action, capture: launch, onRefresh: host.refresh, onClose: host.close,
  }))));
}

it('accepts only canonical local counters with the exact live snapshot and no extra bytes', () => {
  expect(checkedSupportLog(valid, live)).toEqual({ ...valid, events });
  for (const fields of [
    { format: 'other' }, { architecture: '/PRIVATE' }, { path: '/PRIVATE' },
    { capture: { ...live, session: 'PRIVATE' } }, { capture: launch },
    { capture: { ...live, runtime: 'preview' } }, { debug_build: 1 },
    { uptime_minutes: -1 }, { events: { ...events, extra: true } },
    { events: { ...events, retry_network: undefined } },
    ...[NaN, false, -1, 1.3, 0x100000000, 'PRIVATE'].map((value) => ({ events: { ...events, tool_results: value } })),
  ]) {
    const modified = JSON.stringify({ ...report, ...fields }, null, 2);
    expect(() => checkedSupportLog({ ticket, contents: modified }, live)).toThrow();
  }
  const hidden = vi.fn();
  for (const value of [
    { ...valid, extension: hidden }, { ticket: 'PRIVATE', contents },
    { ticket: ticket + '\n', contents }, { ticket, contents: ' '.repeat(4100) },
    { ticket, contents: 'PRIVATE' }, { ticket, contents: contents + '\n' },
    { ticket, contents: contents.replace('{\n', '{\n  "format": "PRIVATE",\n') },
    Object.defineProperty({ ticket }, 'contents', { get: hidden }),
    Object.defineProperty({ contents }, 'ticket', { get: hidden }),
  ]) expect(() => checkedSupportLog(value, live)).toThrow('Invalid support log preview.');
  expect(hidden).not.toHaveBeenCalled();
});

it('does not invoke the native host in preview, with a replay capture or invalid ticket', async () => {
  await expect(previewSupportLog({ ...live, runtime: 'preview' })).rejects.toThrow();
  await expect(saveSupportLog('PRIVATE')).rejects.toThrow();
  await expect(discardSupportLog('PRIVATE')).rejects.toThrow();
  vi.unstubAllGlobals();
  await expect(previewSupportLog(live)).rejects.toThrow();
  await expect(saveSupportLog(ticket)).rejects.toThrow();
  await discardSupportLog(ticket);
  expect(host.invoke).not.toHaveBeenCalled();
});

it('keeps cancellations separate in the preview and accepts only the exact native counters', async () => {
  const sample = (tool_cancellations: unknown) => ({
    ticket, contents: JSON.stringify({ ...report, events: { ...events, tool_cancellations } }, null, 2),
  });
  const data = sample(3);
  for (const bad of [0, 11, '3', null, -1, 0.1, 0x100000000]) {
    expect(() => checkedSupportLog(sample(bad), live)).toThrow('Invalid support log preview.');
  }
  expect(checkedSupportLog(data, live).events.tool_cancellations).toBe(3);
  host.invoke.mockResolvedValueOnce(data);
  await render();
  expect(container.textContent).toContain('Tool errors2 of 12');
  expect(container.textContent).toContain('Cancelled tools3');
  expect(file()?.textContent).toBe(data.contents);
});

it('previews once under strict mount and sends only the receipt for a deliberate save', async () => {
  host.invoke.mockResolvedValueOnce(valid).mockResolvedValueOnce(false).mockResolvedValueOnce(true);
  await render();
  expect(host.invoke.mock.calls).toEqual([['preview_support_log', { capture: captureJson(live) }]]);
  expect(button('Support log').getAttribute('aria-pressed')).toBe('true');
  expect(button('Snapshot').getAttribute('aria-pressed')).toBe('false');
  expect(document.activeElement).toBe(button('Close diagnostics'));
  for (const name of ['Close diagnostics', 'Snapshot', 'Support log', 'Refresh', 'Save log…']) {
    expect(button(name).getAttribute('tabindex')).toBe('0');
  }
  expect(file()?.tabIndex).toBe(0);
  expect(file()?.textContent).toBe(contents);
  expect(container.textContent).not.toContain(ticket);
  expect(container.textContent).not.toContain('PRIVATE');
  expect(container.textContent).toContain('2 of 12');
  expect(container.textContent).toContain('Provider retries6');
  expect(button('Copy JSON')).toBeUndefined();
  await click('Save log…');
  expect(container.textContent).toContain('Save canceled.');
  expect(file()?.textContent).toBe(contents);
  await click('Save log…');
  await click('Save log…');
  expect(container.textContent).toContain('Support log saved.');
  expect(button('Save log…').getAttribute('aria-disabled')).toBe('true');
  await click('Snapshot');
  expect(host.invoke.mock.calls.slice(1)).toEqual([
    ['save_support_log', { ticket }], ['save_support_log', { ticket }],
  ]);
});

it('keeps an opened snapshot separate and discards late responses when leaving the panel', async () => {
  let finish!: (data: typeof valid) => void;
  const fromFile = { ...launch, version: '9.9.9' };
  host.invoke.mockResolvedValueOnce(fromFile)
    .mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }))
    .mockResolvedValueOnce({ ticket: next, contents });
  await render('open');
  expect(container.textContent).toContain('9.9.9');
  await click('Support log');
  await click('Refresh');
  await click('Save log…');
  expect(file()).toBeNull();
  await click('Snapshot');
  expect(container.textContent).toContain('9.9.9');
  await click('Support log');
  await act(async () => finish(valid));
  expect(file()?.textContent).toBe(contents);
  expect(host.invoke.mock.calls).toEqual([
    ['open_diagnostics_capture'],
    ['preview_support_log', { capture: captureJson(live) }],
    ['preview_support_log', { capture: captureJson(live) }],
    ['discard_support_log', { ticket }],
  ]);
  await act(async () => root.render(null));
  expect(host.invoke.mock.calls.at(-1)).toEqual(['discard_support_log', { ticket: next }]);
});

it('hides native errors, clears stale files on refresh and serializes save and refresh', async () => {
  let fail!: (reason: Error) => void;
  host.invoke.mockResolvedValueOnce({ ticket, contents: 'PRIVATE' }).mockResolvedValueOnce(valid)
    .mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }))
    .mockResolvedValueOnce(null).mockRejectedValueOnce(new Error('PRIVATE path'));
  await render();
  expect(file()).toBeNull();
  expect(container.querySelector('[role=alert]')).not.toBeNull();
  await click('Refresh');
  expect(file()?.textContent).toBe(contents);
  await act(async () => {
    button('Save log…').click();
    button('Refresh').click();
    button('Save log…').click();
  });
  expect(host.invoke).toHaveBeenCalledTimes(3);
  await act(async () => fail(new Error('/PRIVATE/path')));
  expect(container.querySelector('[role=alert]')?.textContent).toContain('Could not save.');
  expect(container.textContent).not.toContain('PRIVATE');
  await click('Refresh');
  expect(host.invoke.mock.calls.slice(-2)).toEqual([
    ['discard_support_log', { ticket }], ['preview_support_log', { capture: captureJson(live) }],
  ]);
  expect(container.textContent).not.toContain('PRIVATE');
  expect(file()).toBeNull();
  expect(button('Save log…').getAttribute('aria-disabled')).toBe('true');
});
