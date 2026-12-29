// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, SessionJobRow, WorkspaceSnapshot } from '../contract';
import { MESSAGE_ID, NOW, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn(), event: null as null | ((event: { payload: AgentEvent }) => void) }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, fn: typeof host.event) => {
    if (name === 'agent-event') host.event = fn;
    return () => {};
  },
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const chat = session();
const row: SessionJobRow = { id: 'sh_4cd31adf', notification_id: 'ad55d4b1-146b-4712-a537-404abff572aa',
  status: 'running', elapsed_ms: 1400, stopping: false };
const done = { ...row, id: 'sh_ee001199', notification_id: '62b8d81c-d24b-4800-9a27-ec9f53c03f34', status: 'exited' };
const output = { job: row, lines: ['Build completed', '<img onerror=alert(1)>'], clipped: true };
const target = { sessionId: chat.id, workspace: '/work/demo' };
const identity = { ...target, id: row.id, notificationId: row.notification_id };
const request = { id: 'ask', session_id: chat.id, action: 'shell', target: 'bash_output list' } as const;
const scroll = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollIntoView');
const list = vi.fn();
const read = vi.fn();
const stop = vi.fn();
const clipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
const writeText = vi.fn();
const copyButton = () => get('.jobs-copy');
const consent = { ...request, target: 'bash_output ' + row.id };
async function reviewLines() {
  await mount();
  await click(trigger());
  await click(get('.jobs-row'));
}
let root: Root;
let container: HTMLElement;
let active: WorkspaceSnapshot;
const get = (selector: string) => container.querySelector<HTMLButtonElement>(selector)!;
const trigger = () => get('.session-jobs-trigger');
const dialog = () => get('.session-jobs');
const refresh = () => get('[aria-label="Refresh jobs"]');
const close = () => get('[aria-label="Close background jobs"]');
const command = () => get('.palette-command-row[aria-label="Background jobs"]');
const button = (label: string) => Array.from(dialog().querySelectorAll('button')).find((element) => element.textContent === label)!;
async function click(element: HTMLElement) {
  await act(async () => element.click());
  if (container.querySelector('[data-dialog-status="loading"]')) {
    await act(async () => { await vi.dynamicImportSettled(); });
  }
}
const key = (key: string, extra: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra }));
});
const palette = () => key('k', { ctrlKey: true, shiftKey: true, code: 'KeyK' });
const emit = (payload: AgentEvent) => act(async () => host.event?.({ payload }));
const mount = () => act(async () => root.render(createElement(App)));

function delayed<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'requestAnimationFrame', 'cancelAnimationFrame'] });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Object.defineProperty(Element.prototype, 'scrollIntoView', { value: vi.fn(), configurable: true });
  writeText.mockReset().mockResolvedValue(undefined);
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
  localStorage.clear();
  active = snapshot({ messages: [userMessage(MESSAGE_ID, 'What is running?', NOW)] });
  list.mockReset().mockResolvedValue([row, done]);
  read.mockReset().mockResolvedValue(output);
  stop.mockReset().mockResolvedValue({ ...row, stopping: true });
  host.invoke.mockReset().mockImplementation(async (name: string, args: unknown) => {
    switch (name) {
      case 'bootstrap': return active;
      case 'get_home_overview': return { workspace_path: active.workspace_path, sessions: [], projects: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'pending_questions': case 'pending_secret_requests': return [];
      case 'list_session_jobs': return list(args);
      case 'read_session_job': return read(args);
      case 'stop_session_job': return stop(args);
      case 'reply_permission': return true;
      default: throw new Error('Unavailable in preview');
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  if (scroll) Object.defineProperty(Element.prototype, 'scrollIntoView', scroll);
  else Reflect.deleteProperty(Element.prototype, 'scrollIntoView');
  if (clipboard) Object.defineProperty(navigator, 'clipboard', clipboard);
  else Reflect.deleteProperty(navigator, 'clipboard');
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(JSON.stringify(localStorage)).not.toContain(row.notification_id);
  expect(JSON.stringify(localStorage)).not.toContain('Build completed');
  localStorage.clear();
  expect(host.invoke.mock.calls.some(([name]) => [
    'cancel_turn', 'stop_session_turn', 'send_prompt', 'open_workspace_file', 'run_session_shell',
  ].includes(name))).toBe(false);
});

describe('Desktop background jobs', () => {
  it('loads only on demand, renders text literally, and restores keyboard focus without polling', async () => {
    await mount();
    trigger().focus();
    expect(list).not.toHaveBeenCalled();
    await click(trigger());
    expect(list.mock.calls).toEqual([[target]]);
    expect(dialog().textContent).toContain('1.4s');
    expect(dialog().textContent).toContain('Exited');
    expect(dialog().textContent).not.toContain(row.notification_id);
    expect(read).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(close());
    expect(trigger().closest('[inert]')).not.toBeNull();
    get('.jobs-row').focus();
    await key('ArrowRight');
    expect(document.activeElement).toBe(get('.jobs-row:last-child'));
    await key('Home');
    expect(document.activeElement).toBe(get('.jobs-row:first-child'));
    expect(read).not.toHaveBeenCalled();
    await click(get('.jobs-row'));
    expect(read.mock.calls).toEqual([[identity]]);
    expect(get('.jobs-output').textContent).toBe(output.lines.join('\n'));
    expect(dialog().querySelector('img')).toBeNull();
    expect(dialog().textContent).toContain('Some output is hidden');
    await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
    expect(list).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledTimes(1);
    await click(button('Refresh output'));
    expect(read).toHaveBeenCalledTimes(2);
    await key('Escape');
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(trigger());
    expect(stop).not.toHaveBeenCalled();
  });

  it('checks the reviewed lines again and copies once on a fresh gesture, including whitespace', async () => {
    const lines = ['  leading', '🔒', '', 'trailing ', ''];
    read.mockResolvedValue({ ...output, lines });
    await reviewLines();
    expect(copyButton().disabled).toBe(false);
    const start = copyButton();
    await act(async () => { start.click(); start.click(); });
    expect(read.mock.calls).toEqual([[identity], [identity]]);
    expect(writeText).not.toHaveBeenCalled();
    expect(dialog().textContent).toContain('only the lines shown');
    expect(document.activeElement).toBe(button('Cancel'));
    const confirm = button('Copy now');
    await act(async () => { confirm.click(); confirm.click(); });
    expect(writeText.mock.calls).toEqual([[lines.join('\n')]]);
    expect(dialog().textContent).toContain('Copied reviewed lines.');
    expect(document.activeElement).toBe(copyButton());
    expect(stop).not.toHaveBeenCalled();
  });

  it('limits O to the open dialog, respects composition, lets Escape cancel and expires a fresh check', async () => {
    await reviewLines();
    get('.jobs-output').focus();
    for (const extra of [{ repeat: true }, { metaKey: true }, { ctrlKey: true }, { isComposing: true },
      { keyCode: 229 }, { shiftKey: true }, { altKey: true }]) await key('o', extra);
    expect(read).toHaveBeenCalledTimes(1);
    await key('o');
    expect(button('Copy now')).toBeDefined();
    await key('o');
    await key('Escape');
    expect(document.activeElement).toBe(copyButton());
    await key('o');
    expect(read).toHaveBeenCalledTimes(3);
    await act(async () => { await vi.advanceTimersByTimeAsync(15_001); });
    expect(button('Copy now')).toBeUndefined();
    expect(dialog().textContent).toContain('Copy canceled');
    await key('Escape');
    await key('o');
    expect(read).toHaveBeenCalledTimes(3);
    expect(writeText).not.toHaveBeenCalled();
  });

  it('never renders a changed response, even transiently, or exposes a rejected read or clipboard error', async () => {
    await reviewLines();
    const seen: string[] = [];
    const observer = new MutationObserver((mutations) => {
      for (const mutation of mutations) {
        for (const node of [...mutation.addedNodes, ...mutation.removedNodes, mutation.target]) {
          seen.push(node.textContent ?? '');
        }
        seen.push(mutation.oldValue ?? '');
      }
    });
    observer.observe(container, { subtree: true, childList: true, characterData: true, characterDataOldValue: true });
    try {
      read.mockResolvedValueOnce({ ...output, lines: ['private replacement'] });
      await click(copyButton());
      expect(dialog().textContent).toContain('Output changed. Refresh');
      expect(get('.jobs-output')).toBeNull();
      expect(button('Copy now')).toBeUndefined();
      await click(refresh());
      await click(get('.jobs-row'));
      read.mockRejectedValueOnce(new Error('private host detail'));
      await click(copyButton());
      expect(dialog().textContent).toContain('Couldn’t verify');
      expect(writeText).not.toHaveBeenCalled();
      await click(refresh());
      await click(get('.jobs-row'));
      writeText.mockRejectedValueOnce(new Error('private clipboard detail'));
      await click(copyButton());
      await click(button('Copy now'));
      expect(dialog().textContent).toContain('Couldn’t copy output.');
      expect(writeText).toHaveBeenCalledTimes(1);
      expect(seen.join('')).not.toContain('private');
    } finally {
      observer.disconnect();
    }
  });

  it('never offers to stop the active turn from a manual job copy approval', async () => {
    Object.assign(active, { busy: true, running_session_id: chat.id, running_session_ids: [chat.id] });
    await reviewLines();
    const result = delayed<typeof output>();
    read.mockReturnValueOnce(result.promise);
    await click(copyButton());
    await emit({ type: 'permission_requested', request: { ...consent, id: MESSAGE_ID } });
    const allow = get('[data-decision=allow]');
    expect(allow).not.toBeNull();
    expect(get('.permission-stop')).toBeNull();
    await act(async () => {
      allow.focus();
      allow.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
    });
    expect(host.invoke.mock.calls.some(([cmd]) =>
      ['stop_session_turn', 'cancel_turn', 'reply_permission'].includes(cmd))).toBe(false);
    expect(stop).not.toHaveBeenCalled();
    await click(get('[data-decision=deny]'));
    await act(async () => { result.resolve(output); });
    expect(writeText).not.toHaveBeenCalled();
  });

  it('copies only after matching permission, even if the read completes before consent closes', async () => {
    await reviewLines();
    const result = delayed<typeof output>();
    read.mockReturnValueOnce(result.promise);
    await click(copyButton());
    await emit({ type: 'permission_requested', request: consent });
    await act(async () => { result.resolve(output); });
    expect(dialog()).toBeNull();
    expect(writeText).not.toHaveBeenCalled();
    await click(get('[data-decision=allow]'));
    expect(writeText).not.toHaveBeenCalled();
    await click(button('Copy now'));
    expect(writeText.mock.calls).toEqual([[output.lines.join('\n')]]);
  });

  it.each(['denied', 'other', 'queued'])('revokes the check after a %s permission, even on late success', async (kind) => {
    await reviewLines();
    const result = delayed<typeof output>();
    read.mockReturnValueOnce(result.promise);
    await click(copyButton());
    await emit({ type: 'permission_requested', request: kind === 'other' ? request : consent });
    if (kind === 'queued') await emit({ type: 'permission_requested', request: { ...request, id: 'queued' } });
    await click(get(kind === 'denied' ? '[data-decision=deny]' : '[data-decision=allow]'));
    if (kind === 'queued') await click(get('[data-decision=allow]'));
    await act(async () => { result.resolve(output); });
    expect(button('Copy now')).toBeUndefined();
    expect(writeText).not.toHaveBeenCalled();
  });

  it.each(['refresh', 'close', 'blur', 'pagehide', 'visibilitychange', 'cancel'])(
    'drops late reauthorization after %s even if the same view returns immediately', async (kind) => {
      await reviewLines();
      const result = delayed<typeof output>();
      read.mockReturnValueOnce(result.promise);
      await click(copyButton());
      expect(dialog().textContent).toContain('Checking output');
      if (kind === 'refresh') await click(refresh());
      else if (kind === 'cancel') await key('Escape');
      else if (kind === 'close') {
        await click(close());
        await click(trigger());
      } else await act(async () => {
        const target = kind === 'visibilitychange' ? document : window;
        target.dispatchEvent(new Event(kind));
        window.dispatchEvent(new Event('focus'));
      });
      await act(async () => { result.resolve(output); });
      expect(button('Copy now')).toBeUndefined();
      expect(writeText).not.toHaveBeenCalled();
    },
  );

  it('revokes on same-tick focus loss and refuses to transfer a late check to another job', async () => {
    await reviewLines();
    await act(async () => { copyButton().click(); window.dispatchEvent(new Event('blur')); });
    expect(button('Copy now')).toBeUndefined();
    await click(get('.jobs-row'));
    const prior = delayed<typeof output>();
    read.mockReturnValueOnce(prior.promise).mockResolvedValueOnce({ ...output, job: done, lines: ['Finished'] });
    await click(copyButton());
    await click(get('.jobs-row:last-child'));
    await act(async () => { prior.resolve(output); });
    expect(get('.jobs-output').textContent).toBe('Finished');
    expect(button('Copy now')).toBeUndefined();
    expect(writeText).not.toHaveBeenCalled();
  });

  it('revokes the checked output across owner replacement before a stale final gesture', async () => {
    Object.assign(active, { busy: true, running_session_id: chat.id, running_session_ids: [chat.id] });
    await reviewLines();
    await click(copyButton());
    const stale = button('Copy now');
    const changed = session({ created_at: chat.created_at + 1 });
    active = snapshot({ session: changed, sessions: [changed] });
    await emit({ type: 'turn_finished', session_id: chat.id, reason: 'completed', steps: 1 });
    expect(dialog()).toBeNull();
    await click(stale);
    expect(writeText).not.toHaveBeenCalled();
  });

  it('rejects a stale final click in the same tick as blur, and ignores a late clipboard result after reopen', async () => {
    await reviewLines();
    await click(copyButton());
    const stale = button('Copy now');
    await act(async () => { window.dispatchEvent(new Event('blur')); stale.click(); });
    expect(writeText).not.toHaveBeenCalled();
    await click(get('.jobs-row'));
    await click(copyButton());
    const pending = delayed<void>();
    writeText.mockReturnValueOnce(pending.promise);
    await click(button('Copy now'));
    expect(dialog().textContent).toContain('Copying output');
    await click(close());
    await click(trigger());
    await act(async () => { pending.resolve(); });
    expect(dialog().textContent).not.toContain('Copied');
    expect(writeText).toHaveBeenCalledTimes(1);
  });

  it('never copies placeholder text for empty output', async () => {
    read.mockResolvedValue({ ...output, lines: [] });
    await reviewLines();
    expect(copyButton().disabled).toBe(true);
    await key('o');
    expect(read).toHaveBeenCalledTimes(1);
    expect(writeText).not.toHaveBeenCalled();
  });

  it('also opens from the palette in a running chat without cancelling a turn', async () => {
    Object.assign(active, { busy: true, running_session_id: chat.id, running_session_ids: [chat.id] });
    await mount();
    await palette();
    expect(list).not.toHaveBeenCalled();
    await click(command());
    expect(dialog()).not.toBeNull();
    expect(list).toHaveBeenCalledTimes(1);
    await palette();
    expect(get('.palette-search-input')).toBeNull();
    await key('Escape');
    expect(dialog()).toBeNull();
  });

  it.each(['custom', 'draft', 'worker', 'plan'])('does not expose jobs in a %s view', async (kind) => {
    if (kind === 'custom') active.agent = 'custom';
    if (kind === 'draft') Object.assign(active, { session: null, messages: [] });
    if (kind === 'worker') {
      active.session = session({ parent_id: SESSION_ID_2 });
      active.sessions = [active.session, session({ id: SESSION_ID_2 })];
    }
    if (kind === 'plan') Object.assign(active, { mode: 'plan', session: session({ mode: 'plan' }) });
    await mount();
    expect(trigger()).toBeNull();
    await palette();
    expect(command()).toBeNull();
    expect(list).not.toHaveBeenCalled();
  });

  it('parks behind native consent, keeps an outstanding read, and revokes unsubmitted confirmation', async () => {
    const result = delayed<typeof output>();
    read.mockReturnValueOnce(result.promise);
    await mount();
    await click(trigger());
    await click(get('.jobs-row'));
    await emit({ type: 'permission_requested', request });
    expect(dialog()).toBeNull();
    expect(get('.permission-dialog')).not.toBeNull();
    await act(async () => { result.resolve(output); });
    expect(get('.jobs-output')).toBeNull();
    await click(get('[data-decision=allow]'));
    expect(get('.jobs-output').textContent).toContain('Build completed');
    await click(button('Stop…'));
    await emit({ type: 'permission_requested', request: { ...request, id: 'again' } });
    await click(get('[data-decision=deny]'));
    expect(button('Stop job')).toBeUndefined();
    expect(list).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledTimes(1);
    expect(stop).not.toHaveBeenCalled();
  });

  it('requires fresh confirmation, traps Tab, and sends the reviewed notification only once', async () => {
    await mount();
    await click(trigger());
    await click(get('.jobs-row'));
    const open = button('Stop…');
    open.focus();
    await click(open);
    expect(document.activeElement).toBe(button('Keep running'));
    await key('Tab');
    expect(document.activeElement).toBe(close());
    await key('Escape');
    expect(stop).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(button('Stop…'));
    await click(button('Stop…'));
    const confirm = button('Stop job');
    await act(async () => {
      confirm.click();
      confirm.click();
    });
    expect(stop.mock.calls).toEqual([[identity]]);
    expect(dialog().textContent).toContain('Stopping');
    expect(get('.jobs-output')).toBeNull();
    expect(button('Stop…')).toBeUndefined();
    expect(list).toHaveBeenCalledTimes(1);
  });

  it('does not stop a completed job or re-use old output during a failed refresh', async () => {
    read.mockResolvedValueOnce({ ...output, job: done });
    await mount();
    await click(trigger());
    await click(get('.jobs-row:last-child'));
    expect(button('Stop…')).toBeUndefined();
    list.mockRejectedValueOnce(new Error('private detail'));
    await click(refresh());
    expect(get('.jobs-output')).toBeNull();
    expect(get('.jobs-row')).toBeNull();
    expect(get('.jobs-placeholder[role=alert]')).not.toBeNull();
    expect(dialog().textContent).not.toContain('private detail');
    list.mockResolvedValueOnce([]);
    await click(refresh());
    expect(dialog().textContent).toContain('No background jobs');
    expect(stop).not.toHaveBeenCalled();
  });

  it('discards stale output after refresh and closing and reopening the same view', async () => {
    const previous = delayed<typeof output>();
    const another = delayed<typeof output>();
    read.mockReturnValueOnce(previous.promise).mockReturnValueOnce(another.promise);
    await mount();
    await click(trigger());
    await click(get('.jobs-row'));
    await click(refresh());
    await click(get('.jobs-row'));
    await act(async () => { previous.resolve(output); });
    expect(get('.jobs-output')).toBeNull();
    expect(dialog().textContent).toContain('Reading output');
    await click(close());
    await click(trigger());
    await act(async () => { another.resolve(output); });
    expect(get('.jobs-output')).toBeNull();
    expect(stop).not.toHaveBeenCalled();
    expect(list).toHaveBeenCalledTimes(3);
  });

  it('yields to a stop permission and clears the reviewed output on denial', async () => {
    const receipt = delayed<SessionJobRow>();
    stop.mockReturnValueOnce(receipt.promise);
    await mount();
    await click(trigger());
    await click(get('.jobs-row'));
    await click(button('Stop…'));
    await click(button('Stop job'));
    await emit({ type: 'permission_requested', request: { ...request, target: 'bash_kill ' + row.id } });
    expect(dialog()).toBeNull();
    await click(get('[data-decision=deny]'));
    expect(dialog().textContent).toContain('Requesting stop');
    await act(async () => { receipt.reject('Shell access was denied. No action taken.'); });
    expect(get('.jobs-placeholder[role=alert]').textContent).toContain('Shell access was denied');
    expect(get('.jobs-output')).toBeNull();
    expect(get('.jobs-row')).toBeNull();
    expect(stop.mock.calls).toEqual([[identity]]);
    expect(list).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledTimes(1);
  });

  it('prevents a second stop after reopening while a submitted request is unresolved', async () => {
    const receipt = delayed<SessionJobRow>();
    stop.mockReturnValueOnce(receipt.promise);
    await mount();
    await click(trigger());
    await click(get('.jobs-row'));
    await click(button('Stop…'));
    await click(button('Stop job'));
    await click(close());
    await click(trigger());
    await click(get('.jobs-row'));
    await click(button('Stop…'));
    expect(button('Stop job')).toBeUndefined();
    expect(dialog().textContent).toContain('already pending');
    await act(async () => { receipt.resolve({ ...row, stopping: true }); });
    expect(stop).toHaveBeenCalledTimes(1);
    expect(dialog().textContent).toContain('already pending');
  });

  it.each(['workspace', 'session', 'custom', 'lifetime'])('discards a read after a %s change', async (kind) => {
    const result = delayed<typeof output>();
    read.mockReturnValueOnce(result.promise);
    Object.assign(active, { busy: true, running_session_id: chat.id, running_session_ids: [chat.id] });
    await mount();
    await click(trigger());
    await click(get('.jobs-row'));
    const changed = kind === 'session' ? session({ id: SESSION_ID_2 }) :
      kind === 'lifetime' ? session({ created_at: chat.created_at + 1 }) : chat;
    active = snapshot({ session: changed, sessions: [changed],
      workspace_path: kind === 'workspace' ? '/work/new' : target.workspace,
      agent: kind === 'custom' ? 'custom' : 'build' });
    await emit({ type: 'turn_finished', session_id: chat.id, reason: 'completed', steps: 1 });
    await act(async () => { result.resolve(output); });
    expect(dialog()).toBeNull();
    expect(container.textContent).not.toContain('Build completed');
    expect(stop).not.toHaveBeenCalled();
  });
});
