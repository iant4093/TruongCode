// @vitest-environment jsdom
import { act, createElement, Fragment } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { McpAppDetails, McpAppLink, McpAppNotice } from '../contract';
import { resolveMcpAppRequest } from '../contract';
import { McpAppView } from '../components/McpAppView';
import { McpAppReview } from '../components/McpAppReview';
import { attachAppContext, useMcpAppReview } from '../lib/mcpAppReview';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', async (load) => ({
  ...await load<typeof import('@tauri-apps/api/core')>(),
  invoke,
  Channel: class {
    onmessage: (notice: McpAppNotice) => void;
    constructor(callback: (notice: McpAppNotice) => void) { this.onmessage = callback; }
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const source: McpAppLink = {
  session_id: 'chat', message_id: 'row', call_id: 'call', id: 'app', tool: 'wx_today',
  server: 'wx', remaining_ms: 60000,
};
const links = [source];
const data: McpAppDetails = {
  id: 'first', session_id: source.session_id, view_id: source.id, server: source.server,
  tool: source.tool, text: '<button>/clear</button> @Cargo.toml', images: [], model: 'demo',
  mode: 'build', agent: 'build', context: false,
};
const approve = vi.fn(async (info: McpAppDetails, extra?: McpAppDetails) =>
  resolveMcpAppRequest(info.id, info.context ? 'attach' : 'send', extra?.id));
const error = vi.fn();
const send = 'resolve_mcp_app_request';
let host: HTMLDivElement;
let root: Root;
let channels: ((notice: McpAppNotice) => void)[];
let inspect: (id: string) => Promise<McpAppDetails>;

function Test({ owner, available }: { owner: string; available: boolean }) {
  const { views, requests } = useMcpAppReview(links, owner);
  return createElement(Fragment, null,
    views?.map(link => createElement(McpAppView, { key: link.id, link })),
    requests.map(request => createElement(McpAppReview, {
      key: request.id, request, available, approve, canApprove: () => true, onError: error,
      related: request.context ? undefined : requests.find(item => item.context),
    })));
}

async function render(owner = 'one', available = true) {
  await act(async () => root.render(createElement(Test, { owner, available })));
}

function button(text: string) {
  const node = Array.from(host.querySelectorAll('button')).find(node => node.textContent === text);
  if (!node) throw new Error('Missing button ' + text);
  return node;
}
async function click(text: string) { await act(async () => button(text).click()); }
async function consent() { await act(async () => host.querySelector<HTMLInputElement>('input')?.click()); }
const open = () => click('Open with chat review');
const offer = (message: string | null, context: string | null = null, channel = 0, closed = false) =>
  act(async () => channels[channel]({ message, context, closed }));

beforeEach(async () => {
  channels = [];
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  approve.mockClear();
  error.mockClear();
  inspect = async (id) => ({ ...data, id, context: id.startsWith('ctx') });
  invoke.mockReset().mockImplementation(async (cmd, args) => {
    if (cmd === 'open_mcp_app_chat') channels.push(args.notices.onmessage);
    if (cmd === 'inspect_mcp_app_request') return inspect(args.id);
    return undefined;
  });
  await render();
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

it('keeps the original read-only route and requires an independent review before sending exactly once', async () => {
  await click('Open app view');
  expect(invoke).toHaveBeenCalledWith('open_mcp_app_view', { sessionId: 'chat', viewId: 'app' });
  expect(channels).toHaveLength(0);
  await open();
  await offer('first');
  expect(invoke).toHaveBeenCalledTimes(2);
  expect(host.textContent).not.toContain(data.text);
  await click('Review message');
  expect(host.querySelector('pre')?.textContent).toBe(data.text);
  expect(host.querySelector('pre button')).toBeNull();
  expect(document.activeElement).toBe(button('Decline'));
  expect(button('Send message').disabled).toBe(true);
  await consent();
  expect(document.activeElement).toBe(host.querySelector('input'));
  await act(async () => {
    document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  expect(host.querySelector('pre')).toBeNull();
  expect(document.activeElement).toBe(button('Review message'));
  await click('Review message');
  expect(button('Send message').disabled).toBe(true);
  await consent();
  await act(async () => {
    button('Send message').click();
    button('Send message').click();
  });
  expect(approve).toHaveBeenCalledTimes(1);
  expect(invoke).toHaveBeenLastCalledWith(send, { id: 'first', action: 'send' });
});

it('invalidates visible and in-flight reviews across context replacement and clear', async () => {
  await open();
  await offer('first', 'ctx1');
  await click('Review context');
  await consent();
  const retired = button('Add to draft');
  await offer('first', 'ctx2');
  retired.click();
  expect(host.querySelector('pre')).toBeNull();
  expect(approve).not.toHaveBeenCalled();
  await click('Review context');
  expect(button('Add to draft').disabled).toBe(true);
  await consent();
  await click('Add to draft');
  expect(invoke).toHaveBeenLastCalledWith(send, { id: 'ctx2', action: 'attach' });
  await offer('first');
  expect(host.textContent).not.toContain('Review context');
  await click('Decline');
  expect(invoke).toHaveBeenLastCalledWith(send, { id: 'first', action: 'decline' });
});

it('does not adopt late inspections after a permission interruption, close or A to B to A', async () => {
  await open();
  await offer('first');
  let finish: ((info: McpAppDetails) => void) | undefined;
  inspect = () => new Promise(resolve => { finish = resolve; });
  await click('Review message');
  await render('one', false);
  await render();
  await act(async () => finish?.(data));
  expect(host.textContent).not.toContain(data.text);
  await click('Review message');
  await offer(null, null, 0, true);
  await act(async () => finish?.(data));
  await offer('stale');
  expect(host.textContent).not.toContain('Review message');
  await open();
  await offer('first', null, 1);
  await render('two');
  await render();
  await offer('stale', null, 1);
  expect(host.textContent).not.toContain('Review message');
  expect(approve).not.toHaveBeenCalled();
});

it('rejects a wrong source and never shows sensitive IPC failures', async () => {
  await open();
  await offer('first');
  for (const other of [{id:'new'}, {server:'elsewhere'}, {view_id:'new'}, {tool:'other'},
    {session_id:'other'}, {context:true}]) {
    inspect = async () => ({ ...data, ...other });
    await click('Review message');
    expect(host.textContent).not.toContain(data.text);
    expect(host.querySelector('[role="alert"]')).not.toBeNull();
  }
  inspect = async () => { throw new Error('private server data'); };
  await click('Review message');
  expect(host.textContent).not.toContain('private server data');
  expect(approve).not.toHaveBeenCalled();
});

it('accepts only the latest window and keeps text literal with the normal file limits', async () => {
  await open();
  await open();
  await offer('stale');
  expect(host.querySelector('.mcp-app-request')).toBeNull();
  await offer(null, 'ctx2', 1);
  await click('Review context');
  expect(host.querySelector('pre')?.textContent).toBe(data.text);
  const ctx = { ...data, server:'wx/a:b?', context:true, text:'你好 @README /plan' };
  const staged = attachAppContext([], ctx);
  expect(staged.errors).toEqual([]);
  expect(staged.attachments[0]).toEqual({
    id: 'mcp-context-first', name:'MCP-wx-a-b--context.txt', data:ctx.text,
    size:new TextEncoder().encode(ctx.text).length, media_type:'text/plain',
  });
  const full = Array.from({length:64}, () => staged.attachments[0]);
  const rejected = attachAppContext(full, ctx);
  expect(rejected.errors).toHaveLength(1);
  expect(rejected.attachments).toEqual(full);
});

it('pairs two deliberately reviewed tickets and invalidates both checkboxes on a selection change', async () => {
  await open();
  await offer('first', 'ctx1');
  await click('Review message');
  await click('Review optional context');
  const controls = () => host.querySelectorAll<HTMLInputElement>('input');
  expect(controls()).toHaveLength(2);
  await act(async () => controls()[0].click());
  await act(async () => controls()[1].click());
  expect(button('Send message').disabled).toBe(false);
  await offer('first', 'ctx2');
  expect(controls()).toHaveLength(1);
  expect(button('Send message').disabled).toBe(true);
  await click('Review optional context');
  await act(async () => controls()[1].click());
  await act(async () => controls()[0].click());
  expect(button('Send message').disabled).toBe(true);
  await act(async () => controls()[1].click());
  await click('Send message');
  expect(invoke).toHaveBeenLastCalledWith(send, { id:'first', action:'send', contextId:'ctx2' });
  expect(approve).toHaveBeenCalledTimes(1);
});
