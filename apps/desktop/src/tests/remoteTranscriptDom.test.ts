// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import script from '../../remote-web/app.js?raw';
import markup from '../../remote-web/index.html?raw';

const id = '11111111-1111-4111-8111-111111111111';
const other = '22222222-2222-4222-8222-222222222222';
const turn = '33333333-3333-4333-8333-333333333333';
const first = '44444444-4444-4444-8444-444444444444';
const second = '55555555-5555-4555-8555-555555555555';
const third = '66666666-6666-4666-8666-666666666666';
const call = { type: 'tool_call', call_id: 'tool-a', name: 'read', arguments: { path: 'file.ts' } };
const result = { type: 'tool_result', call_id: 'tool-a', name: 'read', output: 'Synthetic output' };
const reason = { type: 'reasoning', text: 'Synthetic reasoning' };
const summary = { type: 'compaction', summary: 'Synthetic summary', compacted_up_to_message_id: first };
const text = (value: string) => ({ type: 'text', text: value });
const session = { id, title: 'Reading', mode: 'build', model_id: 'local', parent_id: null, created_at: 100 };
const message = (key: string, role: string, parts: object[]) =>
  ({ id: key, session_id: id, role, parts, created_at: 200 });
const request = message(first, 'user', [text('A first question')]);
const answer = message(second, 'assistant', [call, reason, summary]);
const output = message(third, 'tool', [result]);
const snapshot = {
  session, workspace_path: '/workspace', model_id: 'local', mode: 'build', agent: 'build', busy: true,
  active_turn_id: turn, running_session_id: id, running_session_ids: [id], messages: [request, answer],
};

let frame: HTMLIFrameElement;
afterEach(() => {
  frame.remove();
  localStorage.clear();
});

async function mount(initial: object = snapshot) {
  frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const browser = frame.contentWindow as Window & typeof globalThis;
  const doc = browser.document;
  doc.documentElement.innerHTML = markup;
  const root = doc.getElementById('transcript')!;
  const scroller = doc.getElementById('transcriptScroll')!;
  const detail = (kind = 'tool-row') => root.querySelector<HTMLDetailsElement>('details.' + kind)!;
  const disclose = (kind = 'tool-row') => {
    const node = detail(kind);
    const control = node.querySelector('summary')!;
    control.focus();
    control.click();
    expect(node.open).toBe(true);
    return node;
  };
  let state = initial;
  let pendingPermissions: object[] = [];
  const requests: string[] = [];
  let polls = 0;
  async function fetch(path: string) {
    if (path === '/api/auth/status') return Response.json({ authenticated: true });
    if (path === '/api/health') return Response.json({ ok: true });
    if (path === '/api/state') {
      polls++;
      return Response.json({ snapshot: state, pendingPermissions });
    }
    requests.push(path);
    if (path === '/api/auth/logout') return Response.json({ ok: true });
    throw new Error('Unexpected companion action');
  }
  new Function('window', 'document', 'fetch', 'Element', 'HTMLElement', script)(
    browser, doc, fetch, browser.Element, browser.HTMLElement,
  );
  await vi.waitFor(() => expect(root.querySelector('article')).not.toBeNull());
  async function poll(next: object, permissions: object[] = []) {
    const previous = polls;
    state = next;
    pendingPermissions = permissions;
    browser.dispatchEvent(new browser.Event('online'));
    await vi.waitFor(() => expect(polls).toBeGreaterThan(previous));
  }
  return { doc, browser, root, scroller, detail, disclose, poll, requests };
}

it('keeps a focused waiting tool open when its own result arrives and ignores detached toggles', async () => {
  const page = await mount();
  const before = page.disclose();
  expect(before.textContent).toContain('Running');
  const completed = { ...snapshot, messages: [request, answer, output] };
  await page.poll(completed);
  expect(page.detail().open).toBe(true);
  expect(page.detail().textContent).toContain('Synthetic output');
  expect(page.detail().querySelector('summary')).toBe(page.doc.activeElement);
  expect(before.isConnected).toBe(false);
  before.open = false;
  before.dispatchEvent(new page.browser.Event('toggle'));
  await page.poll({ ...completed, busy: false, active_turn_id: null });
  expect(page.detail().open).toBe(true);
  expect(page.detail().querySelector('summary')).toBe(page.doc.activeElement);
  expect(page.requests).toEqual([]);
});

it('never reveals a replacement part or transfers focus to it at the same index', async () => {
  const page = await mount();
  for (const parts of [
    [{ ...call, call_id: 'another' }], [{ ...call, arguments: { path: 'changed' } }],
    [reason], [summary], [{ ...call, call_id: 'inserted' }, call],
  ]) {
    page.disclose();
    await page.poll({ ...snapshot, messages: [request, { ...answer, parts }] });
    expect(page.root.querySelector('details[open]')).toBeNull();
    expect(page.root.contains(page.doc.activeElement)).toBe(false);
    await page.poll(snapshot);
  }
  page.disclose('reasoning');
  page.disclose('compaction');
  await page.poll({ ...snapshot, messages: [request, { ...answer, parts: [
    call, { ...reason, text: 'Changed' }, { ...summary, summary: 'Another summary' },
  ] }] });
  expect(page.root.querySelector('details[open]')).toBeNull();
  expect(page.root.contains(page.doc.activeElement)).toBe(false);
});

it('does not carry a previous result into a replaced, removed or ambiguous message', async () => {
  const completed = { ...snapshot, messages: [request, answer, output] };
  const page = await mount(completed);
  for (const messages of [
    [request, { ...answer, created_at: 201 }, output],
    [request, { ...answer, createdAt: 201 }, output],
    [request, { ...answer, createdAt: null }, output],
    [request, { ...answer, sessionId: other }, output],
    [request, answer, { ...output, id: first }],
    [request, answer, { ...output, created_at: 202 }],
    [request, answer, { ...output, parts: [{ ...result, callId: 'conflict' }] }],
    [request, answer, { ...output, parts: [{ ...result, output: 'Replacement' }] }],
    [request, answer, answer, output],
    [request, answer, output, output],
    [request, answer],
    [request],
  ]) {
    page.disclose();
    await page.poll({ ...snapshot, messages });
    expect(page.root.querySelector('details[open]')).toBeNull();
    expect(page.root.contains(page.doc.activeElement)).toBe(false);
    await page.poll(completed);
    expect(page.detail().open).toBe(false);
  }
});

it('limits disclosures to a single chat generation, workspace and permission boundary', async () => {
  const page = await mount();
  for (const patch of [
    { workspace_path: '/other' },
    { session: { ...session, created_at: 101 } },
    { session: { ...session, parent_id: other } },
    { session: { ...session, id: other }, messages: snapshot.messages.map(row => ({ ...row, session_id: other })) },
  ]) {
    page.disclose();
    await page.poll({ ...snapshot, ...patch });
    expect(page.detail().open).toBe(false);
    expect(page.root.contains(page.doc.activeElement)).toBe(false);
    await page.poll(snapshot);
  }
  const child = { ...snapshot, session: { ...session, parent_id: other } };
  await page.poll(child);
  page.disclose('reasoning');
  await page.poll({ ...child, session: { ...child.session, id: turn },
    messages: snapshot.messages.map(row => ({ ...row, session_id: turn })) });
  expect(page.detail('reasoning').open).toBe(false);
  await page.poll(snapshot);
  page.disclose('compaction');
  await page.poll(snapshot, [{ id: 'permission', action: 'read', target: '/workspace' }]);
  expect(page.detail('compaction').open).toBe(false);
  expect(page.doc.getElementById('permissionOverlay')!.hidden).toBe(false);
  await page.poll(snapshot);
  expect(page.detail('compaction').open).toBe(false);
  expect(page.root.contains(page.doc.activeElement)).toBe(false);
  page.disclose('reasoning');
  page.doc.getElementById('logoutBtn')!.click();
  await vi.waitFor(() => expect(page.doc.getElementById('loginView')!.hidden).toBe(false));
  expect(page.root.childNodes).toHaveLength(0);
  expect(page.requests).toEqual(['/api/auth/logout']);
});

const code = text('Before the block.\n\n~~~ts\nconst ok = true;\n~~~');
const rich = { ...answer, parts: [code, ...answer.parts] };
const tail = (value: string) => message(other, 'assistant', [text(value)]);

it('keeps a reader’s range, open tools and nested scroll as another message streams', async () => {
  const idle = { ...snapshot, busy: false, active_turn_id: null, messages: [request, rich, output] };
  const page = await mount(idle);
  const details = page.disclose();
  const vertical = details.querySelectorAll('pre')[1];
  const horizontal = page.root.querySelector('pre')!;
  vertical.scrollTop = 125;
  horizontal.scrollLeft = 120;
  const selection = page.doc.getSelection()!;
  const range = page.doc.createRange();
  const article = details.closest('article')!;
  const anchor = article.querySelector('.md p')!.firstChild!;
  range.setStart(anchor, 0);
  range.setEnd(anchor, 6);
  selection.removeAllRanges();
  selection.addRange(range);

  await page.poll({ ...snapshot, messages: idle.messages });
  const typing = page.root.querySelector('.typing-row');
  expect(typing).not.toBeNull();
  for (const messages of [
    [...idle.messages, tail('A')], [...idle.messages, tail('A longer response')],
    [rich, output, tail('A longer response')], idle.messages,
  ]) {
    await page.poll({ ...snapshot, messages });
    expect(article.isConnected).toBe(true);
    expect(page.detail()).toBe(details);
    expect(details.open).toBe(true);
    expect(selection.anchorNode).toBe(anchor);
    expect(selection.toString()).toBe('Before');
    expect(vertical.scrollTop).toBe(125);
    expect(horizontal.scrollLeft).toBe(120);
    expect(page.root.querySelector('.typing-row')).toBe(typing);
  }
  await page.poll({ ...snapshot, messages: idle.messages, active_turn_id: other });
  expect(page.root.querySelector('.typing-row')).not.toBe(typing);
  expect(selection.anchorNode).toBe(anchor);
  await page.poll(idle);
  expect(page.root.querySelector('.typing-row')).toBeNull();
  expect(selection.toString()).toBe('Before');
  expect(page.requests).toEqual([]);
});

it('preserves Copy focus for a stable row and releases it on replacement or loss of ownership', async () => {
  const live = { ...snapshot, messages: [request, rich, output] };
  const page = await mount(live);
  const copy = () => page.root.querySelector<HTMLButtonElement>('[data-copy-code]')!;
  for (const patch of [
    { workspace_path: '/moved' },
    { session: { ...session, created_at: 150 } },
    { messages: [request, { ...rich, created_at: 201 }, output] },
    { messages: [request, rich, rich, output] },
    { messages: [request, { ...rich, parts: [text('~~~ts\nNew code\n~~~')] }, output] },
  ]) {
    const button = copy();
    button.focus();
    await page.poll({ ...live, messages: [...live.messages, tail('Streaming')] });
    expect(page.doc.activeElement).toBe(button);
    expect(copy()).toBe(button);
    await page.poll({ ...live, ...patch });
    expect(button.isConnected).toBe(false);
    expect(page.doc.activeElement).not.toBe(copy());
    await page.poll(live);
  }
  expect(page.requests).toEqual([]);
});

it('reconciles system and tool rows without leaving stale statuses or consuming a result twice', async () => {
  const note = message(other, 'system', [text('System note')]);
  const page = await mount({ ...snapshot, messages: [note, request, output] });
  const system = page.root.querySelector('.msg-system');
  const standalone = page.root.querySelector('.msg-tool');
  expect(standalone).not.toBeNull();
  await page.poll({ ...snapshot, messages: [note, request, rich, output] });
  expect(page.root.querySelector('.msg-system')).toBe(system);
  expect(standalone!.isConnected).toBe(false);
  expect(page.root.querySelectorAll('.tool-row')).toHaveLength(1);
  expect(page.detail().textContent).toContain('Completed');
  await page.poll({ ...snapshot, messages: [note, request, rich] });
  expect(page.detail().textContent).toContain('Running');
  await page.poll({ ...snapshot, busy: false, active_turn_id: null, messages: [note, request, rich] });
  expect(page.root.querySelector('.msg-system')).toBe(system);
  expect(page.detail().textContent).toContain('No result recorded');
  expect(page.root.textContent).not.toContain('Synthetic output');
  expect(page.requests).toEqual([]);
});

async function mountedReader() {
  const current = { ...snapshot, messages: [request, rich, output, tail('Following text')] };
  const page = await mount(current);
  const jump = page.doc.getElementById('jumpLatest') as HTMLButtonElement;
  const reader = page.scroller;
  const article = page.detail().closest('article')!;
  const following = page.root.querySelector<HTMLElement>('[data-msg-key="m' + other + '"]')!;
  const shape = { width: 390, height: 300, reflow: 0, article: 240 };
  const offset = () => shape.reflow + (page.root.querySelector('.msg-user')?.textContent?.includes('Expanded') ? 420 :
    page.root.querySelector('.msg-user') ? 180 : 0);
  Object.defineProperties(reader, {
    clientWidth: { get: () => shape.width },
    clientHeight: { get: () => shape.height },
    scrollHeight: { get: () => 1300 + offset() },
    scrollTo: { value: ({ behavior }: ScrollToOptions) => {
      if (behavior !== 'smooth') reader.scrollTop = reader.scrollHeight - reader.clientHeight;
    } },
  });
  Object.defineProperties(article, {
    offsetParent: { value: reader }, offsetTop: { get: offset }, offsetHeight: { get: () => shape.article },
  });
  Object.defineProperties(following, {
    offsetParent: { value: reader }, offsetTop: { get: () => offset() + 260 }, offsetHeight: { value: 800 },
  });
  function readAt(top: number) {
    reader.scrollTop = top;
    reader.dispatchEvent(new page.browser.Event('scroll'));
  }
  await vi.waitFor(() => {
    readAt(212);
    expect(jump.hidden).toBe(false);
  });
  const expanded = { ...current, messages: [{ ...request, parts: [text('Expanded')] }, ...current.messages.slice(1)] };
  async function resize() {
    page.browser.dispatchEvent(new page.browser.Event('resize'));
    await new Promise(resolve => page.browser.requestAnimationFrame(resolve));
  }
  return { ...page, jump, reader, current, expanded, article, following, readAt, shape, resize };
}

it('tracks the visible article across rotations, including a layout scroll before resize', async () => {
  const page = await mountedReader();
  const offset = () => page.article.offsetTop - page.reader.scrollTop;
  expect(offset()).toBe(-32);
  Object.assign(page.shape, { width: 320, reflow: 180 });
  await page.resize();
  expect(offset()).toBe(-32);
  Object.assign(page.shape, { width: 670, height: 170, reflow: 40 });
  page.reader.dispatchEvent(new page.browser.Event('scroll'));
  expect(offset()).toBe(-32);
  await page.resize();
  expect(offset()).toBe(-32);
  Object.assign(page.shape, { width: 1000, article: 38 });
  await page.resize();
  expect(offset()).toBe(-18);
  expect(page.jump.hidden).toBe(false);
  expect(page.requests).toEqual([]);
});

it('follows the bottom through a keyboard opening but yields to a deliberate reader scroll', async () => {
  const page = await mountedReader();
  const bottom = () => page.reader.scrollHeight - page.reader.clientHeight;
  page.readAt(bottom() - 48);
  page.shape.height = 130;
  await page.resize();
  expect(page.reader.scrollTop).toBe(bottom());
  expect(page.jump.hidden).toBe(true);
  Object.assign(page.shape, { height: 300, width: 600, reflow: 80 });
  page.reader.dispatchEvent(new page.browser.Event('wheel'));
  page.readAt(660);
  await page.resize();
  expect(page.reader.scrollTop).toBe(660);
  expect(page.jump.hidden).toBe(false);
  page.shape.width = 410;
  page.shape.reflow = 160;
  await page.resize();
  expect(page.reader.scrollTop).toBe(740);
  expect(page.requests).toEqual([]);
});

it('drops pending viewport corrections on permission, logout and changed chat generation', async () => {
  const page = await mountedReader();
  await page.poll(page.current, [{ id: 'pending', action: 'read', target: '/workspace' }]);
  expect(page.article.isConnected).toBe(false);
  Object.assign(page.shape, { width: 320, reflow: 180 });
  await page.resize();
  expect(page.reader.scrollTop).toBe(212);
  await page.poll({ ...page.current, session: { ...session, created_at: 333 } });
  expect(page.reader.scrollTop).toBe(page.reader.scrollHeight - page.reader.clientHeight);
  page.doc.getElementById('logoutBtn')!.click();
  await vi.waitFor(() => expect(page.root.childNodes).toHaveLength(0));
  page.reader.scrollTop = 0;
  page.shape.height = 100;
  await page.resize();
  expect(page.reader.scrollTop).toBe(0);
  expect(page.requests).toEqual(['/api/auth/logout']);
});

it('keeps a surviving visible article at its reading offset through growth, trim and prepending', async () => {
  const page = await mountedReader();
  const offset = () => page.article.offsetTop - page.reader.scrollTop;
  expect(offset()).toBe(-32);
  await page.poll(page.expanded);
  expect(offset()).toBe(-32);
  await page.poll({ ...page.current, messages: page.current.messages.slice(1) });
  expect(offset()).toBe(-32);
  await page.poll(page.current);
  expect(offset()).toBe(-32);
  expect(page.jump.hidden).toBe(false);
  expect(page.requests).toEqual([]);
});

it('never anchors to a replaced article or across an owner or permission change', async () => {
  const page = await mountedReader();
  page.readAt(398);
  const oldOffset = page.following.offsetTop - page.reader.scrollTop;
  await page.poll({ ...page.expanded, messages: [
    page.expanded.messages[0], { ...rich, created_at: 333 }, output, tail('Following text'),
  ] });
  expect(page.article.isConnected).toBe(false);
  expect(page.following.offsetTop - page.reader.scrollTop).toBe(oldOffset);
  const before = page.reader.scrollTop;
  await page.poll(page.current, [{ id: 'pending', action: 'read', target: '/workspace' }]);
  expect(page.following.isConnected).toBe(false);
  expect(page.reader.scrollTop).toBe(before);
  await page.poll({ ...page.current, session: { ...session, created_at: 333 } });
  expect(page.reader.scrollTop).toBe(page.reader.scrollHeight - page.reader.clientHeight);
});

it('follows near the bottom, completes an explicit jump, and lets a deliberate wheel cancel it', async () => {
  const page = await mountedReader();
  const bottom = () => page.reader.scrollHeight - page.reader.clientHeight;
  page.readAt(bottom() - 48);
  await page.poll(page.expanded);
  expect(page.reader.scrollTop).toBe(bottom());
  await vi.waitFor(() => {
    page.readAt(450);
    expect(page.jump.hidden).toBe(false);
  });
  page.jump.click();
  page.readAt(650);
  expect(page.jump.hidden).toBe(true);
  page.reader.dispatchEvent(new page.browser.Event('wheel'));
  expect(page.jump.hidden).toBe(false);
  await page.poll(page.current);
  expect(page.reader.scrollTop).toBe(410);
  page.jump.click();
  page.readAt(700);
  await page.poll(page.expanded);
  expect(page.reader.scrollTop).toBe(bottom());
  expect(page.jump.hidden).toBe(true);
  expect(page.requests).toEqual([]);
});
