// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import markup from '../../remote-web/index.html?raw';
import script from '../../remote-web/app.js?raw';

const id = '11111111-1111-4111-8111-111111111111';
const turn = '22222222-2222-4222-8222-222222222222';
const questionId = '33333333-3333-4333-8333-333333333333';
const createdAt = 300;
const session = { id, title: 'Primary chat', mode: 'plan', created_at: 100, parent_id: null, model_id: 'base' };
const snapshot = {
  session, sessions: [session], workspace_path: '/mock', model_id: 'local', agent: 'critic', mode: 'plan',
  busy: true, active_turn_id: turn, running_session_id: id, running_session_ids: [id],
};
const target = { chat: { session_id: id, workspace: '/mock', model: 'local', agent: 'critic' }, mode: 'plan', turn };
const prompt = {
  header: 'Plan', question: 'How should I proceed?',
  options: [{ label: 'Test', description: 'Check locally' }, { label: 'Review' }],
};
const pending = { id: questionId, session_id: id, created_at: createdAt, questions: [prompt] };
const initial = { snapshot, pendingQuestion: pending, pendingPermissions: [] };
const done = { snapshot, pendingQuestion: null, pendingPermissions: [] };
const receipt = { id: questionId, status: 'answered' };

let frame: HTMLIFrameElement;
afterEach(() => {
  frame.remove();
  localStorage.clear();
});

async function mount(start: object = initial) {
  frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const browser = frame.contentWindow as Window & typeof globalThis;
  const doc = browser.document;
  doc.documentElement.innerHTML = markup;
  let current = start;
  let polls = 0;
  let blocked: Promise<void> | undefined;
  const requests: { path: string; body: unknown }[] = [];
  let resolve!: (response: Response) => void;
  const fetch = async (path: string, init: RequestInit) => {
    if (path === '/api/auth/status') return Response.json({ authenticated: true });
    if (path === '/api/health') return Response.json({ ok: true });
    if (path === '/api/state') {
      polls++;
      if (blocked) await blocked;
      return Response.json(current);
    }
    requests.push({ path, body: JSON.parse(String(init.body)) });
    return new Promise<Response>((finish) => { resolve = finish; });
  };
  new Function('window', 'document', 'fetch', 'Element', 'HTMLElement', script)(
    browser, doc, fetch, browser.Element, browser.HTMLElement,
  );
  const button = (key: string) => doc.getElementById(key) as HTMLButtonElement;
  const fields = button('questionFields');
  const open = button('questionBtn');
  const overlay = button('questionOverlay');
  const input = () => doc.getElementById('promptInput') as HTMLTextAreaElement;
  const answer = (i = 0) => fields.querySelectorAll('textarea')[i];
  const edit = (field: HTMLTextAreaElement, value: string) => {
    field.value = value;
    field.dispatchEvent(new browser.Event('input', { bubbles: true }));
  };
  await vi.waitFor(() => expect(button('sidebarWorkspace').title).toBe('/mock'));
  async function settle(next: object, trigger: () => void) {
    const previous = polls;
    current = next;
    trigger();
    await vi.waitFor(() => expect(polls).toBeGreaterThan(previous));
  }
  return {
    browser, doc, button, input, requests, edit, answer, open, overlay, fields,
    submit: button('questionSubmit'), skip: button('questionSkip'), confirm: button('questionSkipConfirm'),
    option: (i: number) => fields.querySelectorAll('input')[i],
    holdRefresh() {
      let release!: () => void;
      blocked = new Promise<void>((done) => { release = done; });
      return release;
    },
    poll: (next: object) => settle(next, () => browser.dispatchEvent(new browser.Event('online'))),
    finish: (result: object, status = 200, next: object = done) =>
      settle(next, () => resolve(Response.json(result, { status }))),
  };
}

it('announces a question without stealing focus or saving the answers to a chat draft', async () => {
  const phone = await mount({ snapshot });
  expect(phone.open.hidden).toBe(true);
  const draft = phone.input();
  draft.focus();
  phone.edit(draft, 'Still writing');
  draft.setSelectionRange(2, 5, 'backward');
  await phone.poll(initial);
  expect(phone.open.hidden).toBe(false);
  expect(phone.overlay.hidden).toBe(true);
  expect(phone.doc.activeElement).toBe(draft);
  expect([draft.selectionStart, draft.selectionEnd, draft.selectionDirection]).toEqual([2, 5, 'backward']);
  expect(phone.button('stopBtn').hidden).toBe(false);
  expect(phone.fields.textContent).toBe('');
  phone.open.click();
  expect(phone.button('remoteApp').inert).toBe(true);
  expect(phone.fields.textContent).toContain('Check locally');
  phone.option(2).click();
  const custom = phone.answer();
  custom.focus();
  phone.edit(custom, 'Temporary reply');
  custom.setSelectionRange(1, 4);
  await phone.poll({ ...initial, snapshot: { ...snapshot, session: { ...session, title: 'Renamed' } } });
  expect(phone.answer()).toBe(custom);
  expect(phone.doc.activeElement).toBe(custom);
  expect([custom.selectionStart, custom.selectionEnd]).toEqual([1, 4]);
  phone.browser.document.dispatchEvent(new phone.browser.KeyboardEvent('keydown', { key: 'Escape' }));
  expect(phone.overlay.hidden).toBe(true);
  expect(phone.fields.childNodes).toHaveLength(0);
  expect(phone.doc.activeElement).toBe(phone.open);
  expect(phone.requests).toEqual([]);
  phone.open.click();
  expect(phone.answer().value).toBe('Temporary reply');
  phone.submit.click();
  expect(phone.requests).toEqual([{ path: '/api/question', body: {
    target, questionId, createdAt, action: 'answer', answers: [{ selected: [], custom: 'Temporary reply' }],
  } }]);
  await phone.finish({ ...done, questionResult: receipt });
  expect(phone.fields.childNodes).toHaveLength(0);
  expect(phone.overlay.hidden).toBe(true);
  expect(phone.input()).toBe(draft);
  expect(draft.value).toBe('Still writing');
  expect(phone.doc.body.textContent).not.toContain('Temporary reply');
  expect(Object.values(localStorage)).toEqual(['Still writing']);
});

it('validates every radio, checkbox and Unicode free answer before posting a single exact reply', async () => {
  const questions = [
    { ...prompt, custom: false }, { ...prompt, multiple: true },
    { question: 'Any final words?', options: [] },
  ];
  const phone = await mount({ ...initial, pendingQuestion: { ...pending, questions } });
  phone.open.click();
  expect(phone.fields.querySelectorAll('legend')).toHaveLength(3);
  expect(phone.fields.querySelectorAll('[type=checkbox]')).toHaveLength(3);
  phone.submit.click();
  expect(phone.doc.activeElement).toBe(phone.option(0));
  expect(phone.option(0).getAttribute('aria-describedby')).toBe('questionError');
  expect(phone.button('questionError').closest('fieldset')).toBe(phone.fields.querySelector('fieldset'));
  phone.option(0).click();
  expect(phone.option(0).hasAttribute('aria-invalid')).toBe(false);
  phone.option(1).click();
  phone.option(2).click();
  phone.option(3).click();
  phone.option(4).click();
  phone.edit(phone.answer(0), '  Custom choice  ');
  for (const bad of ['', '  \n ', 'No\u202Eflip', '🧱'.repeat(501), 'hidden\u0000']) {
    phone.edit(phone.answer(1), bad);
    phone.submit.click();
    expect(phone.button('questionError').textContent).toContain('Question 3');
    expect(phone.requests).toHaveLength(0);
  }
  const custom = '🧱'.repeat(500);
  phone.edit(phone.answer(1), custom);
  phone.submit.click();
  phone.submit.click();
  phone.confirm.click();
  phone.button('questionCloseBtn').click();
  expect(phone.overlay.hidden).toBe(false);
  expect(phone.requests).toEqual([{ path: '/api/question', body: {
    target, questionId, createdAt, action: 'answer', answers: [
      { selected: [1] }, { selected: [0, 1], custom: 'Custom choice' }, { selected: [], custom },
    ],
  } }]);
  await phone.finish({ ...done, questionResult: receipt });
  expect(phone.open.hidden).toBe(true);
  expect(phone.overlay.hidden).toBe(true);
});

it('requires an explicit Skip confirmation and sends no draft answers', async () => {
  const phone = await mount();
  phone.open.click();
  phone.option(2).click();
  phone.edit(phone.answer(), 'Do not send');
  phone.skip.click();
  phone.submit.click();
  expect(phone.confirm.hidden).toBe(false);
  phone.button('questionBack').click();
  expect(phone.answer().value).toBe('Do not send');
  phone.skip.click();
  const held = new phone.browser.KeyboardEvent('keydown', {
    key: 'Enter', bubbles: true, repeat: true, cancelable: true,
  });
  phone.confirm.dispatchEvent(held);
  expect(held.defaultPrevented).toBe(true);
  expect(phone.requests).toEqual([]);
  phone.confirm.click();
  expect(phone.requests).toEqual([{ path: '/api/question', body: {
    target, questionId, createdAt, action: 'skip',
  } }]);
  await phone.finish({ ...done, questionResult: { id: questionId, status: 'skipped' } });
  expect(phone.overlay.hidden).toBe(true);
  expect(phone.button('transcriptScroll')).toBe(phone.doc.activeElement);
});

it('keeps an exact-owner failed answer editable without echoing host errors or accepting another receipt', async () => {
  const phone = await mount();
  phone.open.click();
  phone.option(2).click();
  const custom = phone.answer();
  phone.edit(custom, 'First secret');
  phone.submit.click();
  await phone.finish({ error: 'Rejected First secret' }, 409, initial);
  expect(phone.button('questionError').hidden).toBe(false);
  expect(phone.doc.body.textContent).not.toContain('First secret');
  expect(custom.value).toBe('First secret');
  phone.edit(custom, 'Edited reply');
  for (const questionResult of [undefined, { id: turn, status: 'answered' }, { ...receipt, status: 'skipped' }]) {
    phone.submit.click();
    await phone.finish({ ...done, questionResult }, 200, initial);
    expect(phone.overlay.hidden).toBe(false);
    expect(phone.answer()).toBe(custom);
    expect(phone.answer().value).toBe('Edited reply');
  }
  phone.submit.click();
  await phone.finish({ ...done, questionResult: receipt });
  expect(phone.requests).toHaveLength(5);
  expect(phone.requests[4].body).toMatchObject({ answers: [{ selected: [], custom: 'Edited reply' }] });
  expect(phone.overlay.hidden).toBe(true);
});

it('requires the primary session, running turn, narrow ordinary prompt and no competing permission', async () => {
  const phone = await mount(done);
  const badRequests = [
    { id: 'invalid' }, { session_id: turn }, { created_at: '300' }, { questions: [] },
    { call_id: 'from tool' }, { mcp: {} }, { questions: Array(9).fill(prompt) },
    ...[
      { secret: true }, { question: '' }, { question: 'Line\u2069' }, { header: 'a\nb' },
      { question: 'x'.repeat(501) }, { options: [{ label: ' ' }] }, { multiple: 1 },
      { custom: false, options: [] }, { options: [{ label: 'same' }, { label: 'same' }] },
      { options: [{ label: 'One', description: 'x'.repeat(201) }] },
    ].map((patch) => ({ questions: [{ ...prompt, ...patch }] })),
  ];
  for (const patch of badRequests) {
    await phone.poll({ ...initial, pendingQuestion: { ...pending, ...patch } });
    expect(phone.open.hidden).toBe(true);
  }
  for (const patch of [
    { busy: false }, { running_session_id: turn }, { running_session_ids: [] }, { active_turn_id: null },
    { activeTurnId: questionId }, { session: null }, { session: { ...session, id: turn } },
    { session: { ...session, parent_id: turn } }, { session: { ...session, parentId: turn } },
    { session: { ...session, created_at: null } }, { session: { ...session, workspace_path: '/elsewhere' } },
  ]) {
    await phone.poll({ ...initial, snapshot: { ...snapshot, ...patch } });
    expect(phone.open.hidden).toBe(true);
  }
  await phone.poll({ ...initial, pendingPermissions: [{}] });
  expect(phone.open.hidden).toBe(true);
  await phone.poll(initial);
  phone.open.click();
  phone.option(2).click();
  phone.edit(phone.answer(), 'Drop on permission');
  await phone.poll({ ...initial, pendingPermissions: [{ id: 'conflict', action: 'read', target: '/mock' }] });
  expect(phone.button('permissionOverlay').hidden).toBe(false);
  expect(phone.overlay.hidden).toBe(true);
  expect(phone.open.hidden).toBe(true);
  phone.submit.click();
  await phone.poll(initial);
  phone.open.click();
  expect(phone.answer().value).toBe('');
  expect(phone.requests).toEqual([]);
});

it('drops both answers and held presses on ownership, generation, turn or question changes', async () => {
  const phone = await mount();
  for (const change of [
    { snapshot: { ...snapshot, active_turn_id: questionId } },
    { snapshot: { ...snapshot, session: { ...session, created_at: 101 } } },
    { snapshot: { ...snapshot, agent: 'another' } },
    { snapshot: { ...snapshot, workspace_path: '/different' } },
    { snapshot: { ...snapshot, model_id: 'other' } },
    { pendingQuestion: { ...pending, created_at: 301 } },
    { pendingQuestion: { ...pending, id: turn } },
    { pendingQuestion: { ...pending, questions: [{ ...prompt, options: [...prompt.options].reverse() }] } },
  ]) {
    phone.open.click();
    phone.option(2).click();
    phone.edit(phone.answer(), 'From previous question');
    phone.submit.dispatchEvent(new phone.browser.Event('pointerdown'));
    await phone.poll({ ...initial, ...change });
    expect(phone.overlay.hidden).toBe(true);
    expect(phone.fields.childNodes).toHaveLength(0);
    phone.submit.click();
    phone.open.click();
    expect(phone.answer().value).toBe('');
    phone.button('questionCloseBtn').click();
    phone.open.dispatchEvent(new phone.browser.Event('pointerdown'));
    await phone.poll(initial);
    phone.open.click();
    expect(phone.overlay.hidden).toBe(true);
    expect(phone.requests).toEqual([]);
  }
});

it('treats markup as plain text and ignores held actions across changes, composition, blur and reconnect', async () => {
  const literal = '<img src="file:///mock"><a href="https://example.invalid">Open</a>';
  const same = { ...initial, pendingQuestion: { ...pending, questions: [
    { ...prompt, question: literal, options: [{ label: literal }] },
  ] } };
  const phone = await mount(same);
  phone.open.click();
  expect(phone.fields.textContent).toContain(literal);
  expect(phone.fields.querySelector('img,a')).toBeNull();
  phone.option(1).click();
  const input = phone.answer();
  input.dispatchEvent(new phone.browser.Event('compositionstart', { bubbles: true }));
  phone.edit(input, '書');
  phone.submit.click();
  expect(phone.submit.disabled).toBe(true);
  input.dispatchEvent(new phone.browser.Event('compositionend', { bubbles: true }));
  phone.submit.dispatchEvent(new phone.browser.Event('pointerdown'));
  phone.edit(input, '書籍');
  phone.submit.click();
  phone.submit.dispatchEvent(new phone.browser.Event('pointerdown'));
  phone.browser.dispatchEvent(new phone.browser.Event('blur'));
  phone.submit.click();
  phone.browser.dispatchEvent(new phone.browser.Event('offline'));
  expect(phone.submit.disabled).toBe(true);
  phone.submit.click();
  await phone.poll(same);
  expect(phone.submit.disabled).toBe(false);
  expect(phone.answer()).toBe(input);
  expect(phone.requests).toEqual([]);
  phone.submit.click();
  expect(phone.requests).toHaveLength(1);
  await phone.finish({ ...done, questionResult: receipt });
});

it('locks retry until a fresh poll confirms the request and clears the form when a new owner wins', async () => {
  const phone = await mount();
  phone.open.click();
  phone.option(0).click();
  const release = phone.holdRefresh();
  phone.submit.click();
  await phone.finish({ ...done, questionResult: { ...receipt, id: turn } });
  expect(phone.overlay.hidden).toBe(false);
  expect(phone.submit.disabled).toBe(true);
  phone.submit.click();
  expect(phone.requests).toHaveLength(1);
  release();
  await vi.waitFor(() => expect(phone.overlay.hidden).toBe(true));
  expect(phone.open.hidden).toBe(true);
  expect(phone.fields.childNodes).toHaveLength(0);
  expect(phone.requests).toHaveLength(1);
});

it('blocks accidental confirmation and a rapid second tap over the exposed Stop button', async () => {
  const phone = await mount();
  const tap = (button: HTMLButtonElement, x: number) => {
    button.dispatchEvent(new phone.browser.MouseEvent('click', {
      bubbles: true, cancelable: true, detail: 1, button: 0, clientX: x, clientY: 300,
    }));
  };
  phone.open.click();
  tap(phone.skip, 100);
  tap(phone.confirm, 104);
  expect(phone.requests).toHaveLength(0);
  expect(phone.confirm.hidden).toBe(false);
  tap(phone.confirm, 160);
  expect(phone.requests).toHaveLength(1);
  await phone.finish({ ...done, questionResult: { id: questionId, status: 'skipped' } });
  expect(phone.button('stopBtn').disabled).toBe(false);
  tap(phone.button('stopBtn'), 164);
  expect(phone.requests).toHaveLength(1);
});
