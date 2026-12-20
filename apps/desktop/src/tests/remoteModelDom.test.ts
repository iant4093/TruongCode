// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import markup from '../../remote-web/index.html?raw';
import script from '../../remote-web/app.js?raw';

const id = '11111111-1111-4111-8111-111111111111';
const other = '22222222-2222-4222-8222-222222222222';
const owner = { session_id: id, workspace: '/work/home', agent: 'critic', model: 'deep' };
const variants = ['default', 'minimal', 'high'].map((value) => ({ id: value, label: value }));
const initial = {
  workspace_path: owner.workspace,
  model_id: 'deep',
  base_model_id: 'standard',
  agent: owner.agent,
  mode: 'build',
  busy: false,
  session: { id, title: 'Notes', parent_id: null as string | null } as {
    id: string;
    title: string;
    parent_id: string | null;
  } | null,
  models: [
    { id: 'deep', provider: 'local' },
    { id: 'standard', provider: 'local' },
  ],
  reasoning_effort: 'high' as string | null,
  reasoning_variants: variants,
  messages: [],
  sessions: [],
};
type Snapshot = typeof initial;
let frame: HTMLIFrameElement;

afterEach(() => {
  frame.remove();
  localStorage.clear();
});

async function mount(changes: Partial<Snapshot> = {}) {
  frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const browser = frame.contentWindow as Window & typeof globalThis;
  const doc = browser.document;
  doc.documentElement.innerHTML = markup;
  const button = (key: string) => doc.getElementById(key) as HTMLButtonElement;
  const posted: unknown[] = [];
  let snapshot = { ...initial, ...changes };
  let polls = 0;
  let staleResponse = false;
  const request = async (path: string, init: RequestInit) => {
    if (path === '/api/auth/status') return Response.json({ authenticated: true });
    if (path === '/api/health') return Response.json({ ok: true });
    if (path === '/api/state') polls++;
    else if (path === '/api/model') {
      const body = JSON.parse(String(init.body));
      posted.push(body);
      if (staleResponse)
        return Response.json({
          snapshot: { ...snapshot, session: { id: other, title: 'Unrelated' } },
        });
      if (Object.hasOwn(body, 'reasoningEffort'))
        snapshot = { ...snapshot, reasoning_effort: body.reasoningEffort };
      else
        snapshot = { ...snapshot, model_id: body.modelId, agent: 'build', reasoning_effort: null };
    } else throw new Error('Unexpected remote request');
    return Response.json({ snapshot, pendingPermissions: [] });
  };
  new Function('window', 'document', 'fetch', script)(browser, doc, request);
  await vi.waitFor(() => expect(button('variantChip').hidden).toBe(false));
  await vi.waitFor(() => expect(polls).toBeGreaterThan(0));
  async function change(patch: Partial<Snapshot>) {
    const previous = polls;
    snapshot = { ...snapshot, ...patch };
    browser.dispatchEvent(new browser.Event('online'));
    await vi.waitFor(() => expect(polls).toBeGreaterThan(previous));
  }
  const row = (attribute: string, value: string) =>
    doc.querySelector<HTMLButtonElement>('button[data-' + attribute + '="' + value + '"]')!;
  return {
    posted,
    button,
    row,
    change,
    stale: () => {
      staleResponse = true;
    },
  };
}

it('sends an explicit default from a custom primary and a scoped request on the next model pick', async () => {
  const { button, row, posted } = await mount();
  button('variantChip').click();
  row('effort-id', 'default').click();
  await vi.waitFor(() => expect(button('variantOverlay').hidden).toBe(true));
  expect(posted).toEqual([{ modelId: 'deep', reasoningEffort: null, target: owner }]);
  button('modelChip').click();
  row('model-id', 'standard').click();
  await vi.waitFor(() => expect(button('modelOverlay').hidden).toBe(true));
  expect(posted[1]).toEqual({ modelId: 'standard', target: owner });
});

it('binds a model pick to the unsent phone draft including the custom primary', async () => {
  const { button, row, posted } = await mount({ session: null });
  button('modelChip').click();
  row('model-id', 'deep').click();
  await vi.waitFor(() => expect(posted).toHaveLength(1));
  expect(posted[0]).toEqual({ modelId: 'deep', target: { ...owner, session_id: null } });
});

it('closes a stale sheet on a switch or busy turn, refuses detached taps and restores idle controls', async () => {
  const { button, row, posted, change } = await mount();
  button('modelChip').click();
  const old = row('model-id', 'standard');
  await change({ session: { id: other, title: 'Another', parent_id: null } });
  expect(button('modelOverlay').hidden).toBe(true);
  button('modelChip').click();
  old.click();
  expect(posted).toEqual([]);
  await change({ busy: true });
  expect(button('modelOverlay').hidden).toBe(true);
  expect(button('modelChip').disabled).toBe(true);
  expect(button('variantChip').disabled).toBe(true);
  await change({ busy: false });
  button('variantChip').click();
  await change({ agent: 'build' });
  expect(button('variantOverlay').hidden).toBe(true);
  expect(posted).toEqual([]);
  await change({ session: { id: other, title: 'Worker', parent_id: id } });
  expect(button('modelChip').disabled).toBe(true);
  expect(button('variantChip').disabled).toBe(true);
});

it('keeps the active draft if a reply describes a different chat', async () => {
  const { button, row, posted, stale } = await mount();
  const prompt = button('promptInput');
  prompt.value = 'Unsent on this phone';
  prompt.dispatchEvent(new Event('input', { bubbles: true }));
  stale();
  button('variantChip').click();
  row('effort-id', 'minimal').click();
  await vi.waitFor(() => expect(posted).toHaveLength(1));
  await vi.waitFor(() => expect(button('variantChip').disabled).toBe(false));
  expect(posted[0]).toEqual({ modelId: 'deep', reasoningEffort: 'minimal', target: owner });
  expect(prompt.value).toBe('Unsent on this phone');
});
