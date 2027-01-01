// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import script from '../../remote-web/app.js?raw';
import markup from '../../remote-web/index.html?raw';

const id = '11111111-1111-4111-8111-111111111111';
const first = '22222222-2222-4222-8222-222222222222';
const second = '33333333-3333-4333-8333-333333333333';
const third = '44444444-4444-4444-8444-444444444444';
const text = (value: string) => ({ type: 'text', text: value });
const message = (key: string, role: string, parts: object[]) =>
  ({ id: key, session_id: id, role, parts, created_at: 200 });
const request = message(first, 'user', [text('First hint. Submit a[b] and [caption](https://local.test/address-marker)')]);
const answer = message(second, 'assistant', [
  text('Second **hint** here.\n\n~~~rust\nlet code_marker = 1;\n~~~'),
  { type: 'reasoning', text: 'reasoning-marker' },
  { type: 'compaction', summary: 'summary-marker', compacted_up_to_message_id: first },
  { type: 'tool_call', call_id: 'tool-a', name: 'read', arguments: { path: 'metadata-marker' } },
  { type: 'tool_call', call_id: 'tool-b', name: 'question', arguments: {} },
]);
const output = message(third, 'tool', [
  { type: 'tool_result', call_id: 'tool-a', name: 'read', output: 'read-marker', is_error: false },
  { type: 'tool_result', call_id: 'tool-b', name: 'question', output: 'question-marker', is_error: false },
  { type: 'tool_result', call_id: 'missing', name: 'read', output: 'orphan-marker', is_error: false },
]);
const session = { id, title: 'title-marker', mode: 'build', model_id: 'local', parent_id: null, created_at: 100 };
const snapshot = {
  session, workspace_path: '/workspace', model_id: 'local', mode: 'build', agent: 'build', busy: false,
  messages: [request, answer, output],
};

let frame: HTMLIFrameElement;
afterEach(() => {
  frame.remove();
  localStorage.clear();
});

async function mount(initial: object = snapshot, supportsHighlights = true, nativeSegments = true) {
  frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const browser = frame.contentWindow as Window & typeof globalThis;
  const doc = browser.document;
  doc.documentElement.innerHTML = markup;
  const highlights = new Map<string, Set<Range>>();
  if (supportsHighlights) {
    Object.defineProperty(browser, 'CSS', { value: { highlights } });
    Object.defineProperty(browser, 'Highlight', {
      value: class extends Set<Range> { constructor(...ranges: Range[]) { super(ranges); } },
    });
  }
  const el = (key: string) => doc.getElementById(key)!;
  const root = el('transcript');
  const field = () => el('chatFindInput') as HTMLInputElement;
  const count = () => el('chatFindCount').textContent;
  const active = () => Array.from(highlights.get('tc-find-current') || [])[0];
  const click = (key: string) => el(key).click();
  const key = (value: string, options: KeyboardEventInit = {}) => {
    const event = new browser.KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true, ...options });
    doc.activeElement!.dispatchEvent(event);
    return event.defaultPrevented;
  };
  const input = (target: HTMLInputElement | HTMLTextAreaElement, value: string) => {
    target.value = value;
    target.dispatchEvent(new browser.Event('input', { bubbles: true }));
  };
  const query = (value: string) => { input(field(), value); return count(); };
  const toggle = (details: HTMLDetailsElement, open: boolean) => {
    details.open = open;
    details.dispatchEvent(new browser.Event('toggle'));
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
    throw new Error('Unexpected paired action');
  }
  // The blank iframe has an opaque origin. Supply the same synthetic origin
  // as the paired page so Markdown links render with actual href attributes.
  class PairedUrl extends URL {
    constructor(input: string, base: string) { super(input, base === 'null' ? 'https://local.test' : base); }
  }
  new Function('window', 'document', 'fetch', 'Element', 'HTMLElement', 'URL', 'Intl', script)(
    browser, doc, fetch, browser.Element, browser.HTMLElement, PairedUrl, nativeSegments ? browser.Intl : {},
  );
  await vi.waitFor(() => expect(el('sessionTitle').textContent).toBe('title-marker'));
  async function poll(next: object, permissions: object[] = []) {
    const previous = polls;
    state = next;
    pendingPermissions = permissions;
    browser.dispatchEvent(new browser.Event('online'));
    await vi.waitFor(() => expect(polls).toBeGreaterThan(previous));
  }
  const draft = el('promptInput') as HTMLTextAreaElement;
  return { doc, browser, el, root, draft, field, key, input, query, toggle, click, count, highlights, active, poll, requests };
}

it('cycles visible literal matches and returns the unchanged backward draft selection', async () => {
  const page = await mount();
  const { key, field, draft, query, active, el, count } = page;
  draft.focus();
  page.input(draft, 'unsent-marker');
  draft.setSelectionRange(1, 6, 'backward');
  const stored = JSON.stringify(localStorage);
  expect(key('f', { ctrlKey: true })).toBe(true);
  expect(page.doc.activeElement).toBe(field());
  expect(el('controlBar').hidden).toBe(true);
  expect(el('findBtn').getAttribute('aria-expanded')).toBe('true');
  expect(query('hint')).toBe('1/2');
  expect(el('chatFindCount').getAttribute('aria-label')).toBe('1 of 2');
  expect(active().startContainer.textContent).toContain('First');
  expect(key('Enter')).toBe(true);
  expect(count()).toBe('2/2');
  expect(active().startContainer.parentElement?.tagName).toBe('STRONG');
  for (const command of ['Enter', 'F3', 'ArrowUp', 'g']) {
    expect(key(command, { shiftKey: true, metaKey: command === 'g' })).toBe(true);
    expect(count()).toBe('1/2');
    expect(key('ArrowDown')).toBe(true);
    expect(count()).toBe('2/2');
  }
  expect(key('g', { ctrlKey: true })).toBe(true);
  expect(count()).toBe('1/2');
  expect(key('f', { metaKey: true })).toBe(true);
  expect([field().selectionStart, field().selectionEnd]).toEqual([0, 4]);
  expect(query('a[b]')).toBe('1/1');
  expect(query('code_marker')).toBe('1/1');
  expect(query('second HINT here')).toBe('1/1');
  expect(active().toString()).toBe('Second hint here');
  expect(key('Escape')).toBe(true);
  expect(page.doc.activeElement).toBe(draft);
  expect([draft.value, draft.selectionStart, draft.selectionEnd, draft.selectionDirection])
    .toEqual(['unsent-marker', 1, 6, 'backward']);
  expect(el('controlBar').hidden).toBe(false);
  expect(page.highlights.size).toBe(0);
  expect(JSON.stringify(localStorage)).toBe(stored);
  expect(page.requests).toEqual([]);
});

it('indexes only rendered chat text, disclosed summaries and confirmed ordinary tool output', async () => {
  const { root, draft, input, click, query, count, toggle, highlights, el, requests } = await mount();
  input(draft, 'unsent-marker');
  const article = root.querySelector('article')!;
  const contents = article.innerHTML;
  click('findBtn');
  expect(article.querySelector('a')?.getAttribute('href')).toBe('https://local.test/address-marker');
  expect(query('caption')).toBe('1/1');
  for (const term of ['summary-marker', 'read-marker', 'reasoning-marker']) expect(query(term)).toBe('0');
  const details = Array.from(root.querySelectorAll('details'));
  expect(details.every(detail => !detail.open)).toBe(true);
  details.forEach(detail => toggle(detail, true));
  for (const term of ['title-marker', 'unsent-marker', 'address-marker', 'metadata-marker', 'reasoning-marker',
    'question-marker', 'orphan-marker', 'Copy', '~~~rust', '**hint**', 'here.let']) {
    expect(query(term), term).toBe('0');
    expect(el('chatFindCount').getAttribute('aria-label')).toBe('No matches');
    expect(highlights.size).toBe(0);
  }
  expect(query('summary-marker')).toBe('1/1');
  expect(query('read-marker')).toBe('1/1');
  toggle(root.querySelector('details.tool-row')!, false);
  expect(count()).toBe('0');
  expect(highlights.size).toBe(0);
  expect(article.innerHTML).toBe(contents);
  expect(requests).toEqual([]);
});

it('uses a fresh query input after dismissal, ignores detached events and supports pointer controls', async () => {
  const { doc, field, el, click, key, input, query, count, requests } = await mount();
  click('findBtn');
  const old = field();
  expect(query('hint')).toBe('1/2');
  click('chatFindPrev');
  expect(count()).toBe('2/2');
  click('chatFindNext');
  expect(count()).toBe('1/2');
  click('chatFindClose');
  expect(doc.activeElement).toBe(el('findBtn'));
  expect(key('Enter', { repeat: true })).toBe(true);
  expect(old.isConnected).toBe(false);
  expect(old.value).toBe('');
  click('findBtn');
  input(old, 'hint');
  expect(field().value).toBe('');
  expect(count()).toBe('');
  expect((el('chatFindNext') as HTMLButtonElement).disabled).toBe(true);
  expect(requests).toEqual([]);
});

it('keeps a composing editor in control until the current input commits', async () => {
  const { browser, draft, field, key, query, count, poll } = await mount();
  const composing = (target: HTMLElement, type: string) =>
    target.dispatchEvent(new browser.CompositionEvent(type, { bubbles: true }));
  draft.focus();
  composing(draft, 'compositionstart');
  expect(key('f', { metaKey: true })).toBe(false);
  composing(draft, 'compositionend');
  expect(key('f', { metaKey: true })).toBe(true);
  composing(field(), 'compositionstart');
  expect(query('hint')).toBe('');
  await poll({ ...snapshot, busy: true });
  expect(count()).toBe('');
  expect(key('Enter')).toBe(false);
  expect(key('Escape', { isComposing: true })).toBe(false);
  composing(field(), 'compositionend');
  expect(count()).toBe('1/2');
  expect(key('Enter')).toBe(true);
  expect(count()).toBe('2/2');
});

it('preserves a live transcript range without selecting replacement rows', async () => {
  const { doc, el, root, key, query, poll } = await mount();
  const anchor = root.querySelector('.md p')!.firstChild!;
  el('transcriptScroll').focus();
  const selected = doc.getSelection()!;
  selected.setBaseAndExtent(anchor, 5, anchor, 1);
  key('f', { ctrlKey: true });
  selected.removeAllRanges();
  query('hint');
  key('Escape');
  expect(selected.anchorNode).toBe(anchor);
  expect([selected.anchorOffset, selected.focusOffset]).toEqual([5, 1]);
  key('f', { ctrlKey: true });
  selected.removeAllRanges();
  await poll({ ...snapshot, messages: [message(first, 'user', [text('Replacement')]), answer] });
  key('Escape');
  expect(selected.isCollapsed).toBe(true);
});

it('retires a search on workspace, generation and permission changes before accepting new input', async () => {
  const { el, field, click, query, count, poll, highlights, requests, key } = await mount();
  for (const replacement of [{ ...snapshot, workspace_path: '/different' },
    { ...snapshot, session: { ...session, created_at: 101 } }]) {
    click('findBtn');
    expect(query('hint')).toBe('1/2');
    const old = field();
    await poll(replacement);
    expect(old.isConnected).toBe(false);
    expect(highlights.size).toBe(0);
    expect(count()).toBe('');
    expect(el('chatFind').hidden).toBe(true);
    await poll(snapshot);
  }
  click('findBtn');
  expect(query('hint')).toBe('1/2');
  await poll(snapshot, [{ id: 'permission', action: 'read', target: '/workspace' }]);
  expect(el('permissionOverlay').hidden).toBe(false);
  expect(el('chatFind').hidden).toBe(true);
  expect(key('f', { ctrlKey: true })).toBe(false);
  expect(field().value).toBe('');
  await poll(snapshot);
  expect(el('chatFind').hidden).toBe(true);
  expect(requests).toEqual([]);
});

it('outlines the active text when custom highlights are unavailable and removes the outline on close', async () => {
  const { root, click, query } = await mount(snapshot, false);
  click('findBtn');
  expect(query('hint')).toBe('1/2');
  const selected = root.querySelector('.chat-find-fallback')!;
  expect(selected.textContent).toContain('First');
  click('chatFindNext');
  expect(selected.classList.contains('chat-find-fallback')).toBe(false);
  click('chatFindClose');
  expect(root.querySelector('.chat-find-fallback')).toBeNull();
});

it('does not let page-wide undo move an edit between the query and the prompt', async () => {
  const { browser, doc, field, input, query, click, count, draft, el } = await mount();
  const undo = (target: HTMLElement) => {
    const event = new browser.InputEvent('beforeinput', { inputType: 'historyUndo', bubbles: true, cancelable: true });
    target.dispatchEvent(event);
    return event.defaultPrevented;
  };
  draft.focus();
  input(draft, 'unsent');
  click('findBtn');
  expect(query('hint')).toBe('1/2');
  expect(undo(draft)).toBe(true);
  const live = el('promptInput') as HTMLTextAreaElement;
  expect(live.value).toBe('unsent');
  expect(doc.activeElement).toBe(field());
  const previous = field();
  live.focus();
  expect(undo(previous)).toBe(true);
  expect(previous.isConnected).toBe(false);
  expect(field().value).toBe('hint');
  expect(doc.activeElement).toBe(live);
  expect(count()).toBe('1/2');
  live.dispatchEvent(new browser.KeyboardEvent('keydown', { key: 'z', metaKey: true, bubbles: true }));
  expect(undo(live)).toBe(false);
});

it('protects the draft from a second WebKit beforeinput in the same grouped query Undo', async () => {
  const { browser, draft, el, input, query, click, field } = await mount();
  input(draft, 'unsent');
  click('findBtn');
  expect(query('hint')).toBe('1/2');
  draft.focus();
  draft.setSelectionRange(2, 4, 'backward');
  for (const target of [field(), draft]) {
    const event = new browser.InputEvent('beforeinput', { inputType: 'historyUndo', bubbles: true, cancelable: true });
    target.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  }
  const live = el('promptInput') as HTMLTextAreaElement;
  expect([live.value, live.selectionStart, live.selectionEnd, live.selectionDirection]).toEqual(['unsent', 2, 4, 'backward']);
  expect(field().value).toBe('hint');
});

it('projects case folds, accents and compatibility forms onto full rendered graphemes', async () => {
  const body = 'Café Cafe\u0301 ß Straße điện ἄλσος 👩‍💻 İı ﬃ 3️⃣ ㍿';
  const { click, query, active, key, requests } = await mount({
    ...snapshot, messages: [message(first, 'assistant', [text(body)])],
  });
  click('findBtn');
  expect(query('cafe')).toBe('1/2');
  expect(active().toString()).toBe('Café');
  key('Enter');
  expect(active().toString()).toBe('Cafe\u0301');
  expect(query('CAFÉ')).toBe('1/2');
  expect(query('Cafè')).toBe('0');
  expect(query('diện')).toBe('0');
  for (const [needle, original] of [
    ['STRASSE', 'Straße'], ['dien', 'điện'], ['ĐIỆN', 'điện'], ['αλσοσ', 'ἄλσος'],
    ['💻', '👩‍💻'], ['ii', 'İı'], ['ffi', 'ﬃ'], ['3', '3️⃣'], ['株式', '㍿'],
  ]) {
    expect(query(needle), needle).toBe('1/1');
    expect(active().toString(), needle).toBe(original);
  }
  expect(requests).toEqual([]);
});

it('finds complete combining sequences when browser grapheme segmentation is unavailable', async () => {
  const { click, query, active } = await mount({
    ...snapshot, messages: [message(first, 'assistant', [text('Cafe\u0301 • ßß')])],
  }, true, false);
  click('findBtn');
  expect(query('cafe')).toBe('1/1');
  expect(active().toString()).toBe('Cafe\u0301');
  expect(query('s')).toBe('1/2');
  expect(active().toString()).toBe('ß');
  expect(query('sss')).toBe('1/1');
  expect(active().toString()).toBe('ßß');
});

it('keeps exact dense counts and bounds highlight work around a distant match', async () => {
  const n = 100000;
  const body = message(first, 'user', [text('a'.repeat(n))]);
  const { click, query, count, active, highlights, key, el, poll, doc } = await mount({
    ...snapshot, messages: [body],
  });
  const offsets = () => {
    const range = active();
    const prefix = doc.createRange();
    prefix.selectNodeContents(range.startContainer.parentElement!);
    prefix.setEnd(range.startContainer, range.startOffset);
    const start = prefix.toString().length;
    return [start, start + range.toString().length];
  };
  click('findBtn');
  expect(query('A')).toBe('1/100000');
  expect(highlights.get('tc-find')?.size).toBe(128);
  expect(active().startOffset).toBe(0);
  key('Enter', { shiftKey: true });
  expect(count()).toBe('100000/100000');
  expect(el('chatFindCount').getAttribute('aria-label')).toBe('100000 of 100000');
  expect(el('chatFind').classList.contains('chat-find-dense')).toBe(true);
  expect(offsets()).toEqual([n - 1, n]);
  expect(highlights.get('tc-find')?.size).toBe(128);
  expect(highlights.get('tc-find')?.has(active())).toBe(true);
  await poll({ ...snapshot, messages: [message(second, 'user', [text('a'.repeat(500))]), body] });
  expect(count()).toBe('100500/100500');
  expect(offsets()[0]).toBe(n - 1);
  expect(highlights.get('tc-find')?.size).toBe(128);
  expect(highlights.get('tc-find')?.has(active())).toBe(true);
  await poll({ ...snapshot, messages: [body] });
  expect(count()).toBe('100000/100000');
  expect(highlights.get('tc-find')?.has(active())).toBe(true);
  key('Enter');
  expect(count()).toBe('1/100000');
  expect(query('a'.repeat(257))).toBe('0');
  expect(highlights.size).toBe(0);
  await poll({ ...snapshot, messages: [message(second, 'assistant', [text('ß'.repeat(40000))])] });
  expect(query('s')).toBe('1/40000');
  key('Enter', { shiftKey: true });
  expect(offsets()).toEqual([39999, 40000]);
  expect(query('')).toBe('');
  expect(highlights.size).toBe(0);
  expect(el('chatFind').classList.contains('chat-find-dense')).toBe(false);
});

it('follows the selected occurrence across prepends, streaming, trimming and reordering only for the verified row', async () => {
  const old = message(first, 'user', [text('First match')]);
  const part = message(second, 'assistant', [text('Second match')]);
  const before = message(third, 'user', [text('Earlier match')]);
  const append = message(second, 'assistant', [text('Second match plus another match')]);
  const { click, query, count, active, key, poll, highlights } = await mount({ ...snapshot, messages: [old, part] });
  const refresh = (messages: object[]) => poll({ ...snapshot, messages });
  click('findBtn');
  expect(query('match')).toBe('1/2');
  key('Enter');
  const original = active().startContainer;
  await refresh([before, old, part]);
  expect(count()).toBe('3/3');
  expect(active().startContainer).toBe(original);
  await refresh([before, old, append]);
  expect(count()).toBe('3/4');
  expect(active().startOffset).toBe(7);
  await refresh([old, append]);
  expect(count()).toBe('2/3');
  await refresh([append, old]);
  expect(count()).toBe('1/3');
  key('Enter');
  expect(active().startOffset).toBe('Second match plus another '.length);
  await refresh([old, { ...append, created_at: 201 }]);
  expect(count()).toBe('1/3');
  expect(active().startContainer.textContent).toBe('First match');
  await refresh([message(first, 'user', [text('Nothing here')])]);
  expect(count()).toBe('0');
  expect(highlights.size).toBe(0);
  await refresh([old]);
  expect(count()).toBe('1/1');
});

it('anchors to the same visible text when earlier details change the ordinal inside that row', async () => {
  const earlier = { type: 'compaction', summary: 'Extra hint', compacted_up_to_message_id: first };
  const row = message(second, 'assistant', [earlier, text('Onscreen hint')]);
  const { root, click, query, count, active, toggle, key, highlights } = await mount({ ...snapshot, messages: [request, row] });
  click('findBtn');
  expect(query('hint')).toBe('1/2');
  key('Enter');
  const same = active().startContainer;
  const details = root.querySelector('details')!;
  toggle(details, true);
  expect(count()).toBe('3/3');
  expect(active().startContainer).toBe(same);
  key('Enter', { shiftKey: true });
  expect(active().startContainer.textContent).toBe('Extra hint');
  toggle(details, false);
  expect(count()).toBe('1/2');
  expect(active().startContainer.textContent).toContain('First');
  expect([...highlights.get('tc-find')!].every(range => !details.contains(range.startContainer))).toBe(true);
});

it('renders very long plain runs without splitting a grapheme or changing selection and copy text', async () => {
  const glyph = '👩🏽‍💻';
  const value = 'x'.repeat(8191) + glyph + '漢字' + '語'.repeat(8189) + 'e\u0301' + '後';
  const row = message(first, 'assistant', [text(value)]);
  const { doc, root, click, query, active, poll } = await mount({ ...snapshot, messages: [row] });
  const paragraph = root.querySelector('.md p')!;
  const nodes = [...paragraph.childNodes];
  expect(nodes.map(node => node.nodeType)).toEqual([3, 3, 3]);
  expect(nodes[0].textContent?.endsWith(glyph)).toBe(true);
  expect(nodes[1].textContent?.endsWith('e\u0301')).toBe(true);
  expect(paragraph.textContent).toBe(value);
  const selection = doc.getSelection()!;
  selection.setBaseAndExtent(nodes[2], 1, nodes[0], 0);
  expect(selection.toString()).toBe(value);
  click('findBtn');
  for (const phrase of ['x' + glyph + '漢字', '語e\u0301後']) {
    expect(query(phrase)).toBe('1/1');
    expect(active().toString()).toBe(phrase);
    expect(active().startContainer).not.toBe(active().endContainer);
  }
  await poll({ ...snapshot, messages: [row, message(second, 'assistant', [text('Streaming')])] });
  expect(root.querySelector('.md p')).toBe(paragraph);
  expect([...paragraph.childNodes]).toEqual(nodes);
  click('chatFindClose');
  expect(selection.toString()).toBe(value);
  expect(selection.anchorNode).toBe(nodes[2]);
  expect(selection.focusNode).toBe(nodes[0]);
});
