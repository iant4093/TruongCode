// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { QueuedFollowUps, type QueuedFollowUpsProps } from '../components/QueuedFollowUps';
import { enqueuePrompt, parseQueueStore, queueForSession } from '../lib/followups';
import { queueEditContent, QueueEdits, type QueueEditor } from '../lib/queueEdits';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLDivElement;
let short: boolean;
let props: QueuedFollowUpsProps;
const watches = new Set<() => void>();
const button = (suffix: string) => host.querySelector<HTMLButtonElement>('.followup-queue-' + suffix)!;
const editor = () => host.querySelector<HTMLTextAreaElement>('.followup-queue-edit-input')!;
const list = () => host.querySelector('ol')!;
const click = (suffix: string) => act(() => { button(suffix).click(); });
const resize = (compact: boolean) => act(() => {
  short = compact;
  for (const notify of watches) notify();
});
const key = (key: string, init: KeyboardEventInit = {}) => act(() => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
});

function render(changes: Partial<QueuedFollowUpsProps> = {}) {
  props = { ...props, ...changes };
  act(() => root.render(createElement(QueuedFollowUps, props)));
}

beforeEach(() => {
  short = true;
  vi.stubGlobal('matchMedia', () => ({
    get matches() { return short; },
    addEventListener: (_type: string, notify: () => void) => { watches.add(notify); },
    removeEventListener: (_type: string, notify: () => void) => { watches.delete(notify); },
  }));
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  props = {
    items: [{ id: 'first', text: 'Review', createdAt: 1 }, { id: 'second', text: 'Verify', createdAt: 2 }],
    busy: true, cancelling: false, locked: false, onClear: vi.fn(), onSendNext: vi.fn(),
    onMove: vi.fn(), onRemove: vi.fn(), onEdit: vi.fn(() => null),
  };
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  expect(watches.size).toBe(0);
});

it('enters the action strip by Tab and refuses a Draft action outside the scrolled list', () => {
  const target = { kind: 'chat' as const, sessionId: 'a', workspace: '/repo', createdAt: 1 };
  const result = enqueuePrompt({}, 'a', 'Unsent', { typed: true, target });
  if (!result.ok) throw Error('Queue fixture');
  const onDraft = vi.fn();
  render({ items: [result.item], onDraft });
  const strip = host.querySelector('section')!;
  expect(strip.tabIndex).toBe(0);
  strip.focus();
  key('Tab');
  expect(document.activeElement).toBe(button('toggle'));
  click('toggle');
  const action = button('draft');
  button('edit').focus();
  key('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(action);
  list().getBoundingClientRect = () => new DOMRect(0, 90, 200, 60);
  action.getBoundingClientRect = () => new DOMRect(40, 10, 100, 20);
  key('Enter');
  expect(onDraft).not.toHaveBeenCalled();
  action.getBoundingClientRect = () => new DOMRect(40, 100, 100, 20);
  key(' ');
  expect(onDraft).toHaveBeenCalledExactlyOnceWith(result.item);
  expect(props.onSendNext).not.toHaveBeenCalled();
  render({ items: [{ ...result.item }] });
  expect(button('draft')).toBeNull();
  expect(strip.tabIndex).toBe(0);
  expect(action.isConnected).toBe(false);
  action.focus();
  action.click();
  expect(document.activeElement).not.toBe(action);
  expect(onDraft).toHaveBeenCalledTimes(1);
  strip.focus();
  key('Tab');
  key('Tab');
  key('Tab');
  expect(document.activeElement).toBe(button('edit'));
  expect(onDraft).toHaveBeenCalledTimes(1);
});

it('keeps restored queues keyboard reachable and releases stale focus when a row leaves view', () => {
  short = false;
  render();
  const strip = host.querySelector('section')!;
  strip.focus();
  key('Tab');
  expect(document.activeElement).toBe(button('clear'));
  key('Tab');
  expect(document.activeElement).toBe(button('move-down'));
  key('Tab');
  expect(document.activeElement).toBe(button('edit'));
  key('Tab');
  const remove = button('remove');
  expect(document.activeElement).toBe(remove);
  list().getBoundingClientRect = () => new DOMRect(10, 80, 260, 55);
  remove.getBoundingClientRect = () => new DOMRect(240, 66, 22, 22);
  const activation = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
  act(() => { remove.dispatchEvent(activation); remove.click(); });
  expect(activation.defaultPrevented).toBe(true);
  expect(props.onRemove).not.toHaveBeenCalled();
  act(() => { list().dispatchEvent(new Event('scroll')); });
  expect(document.activeElement).toBe(strip);
  remove.getBoundingClientRect = () => new DOMRect(240, 94, 22, 22);
  act(() => { list().dispatchEvent(new Event('scroll')); });
  key('Enter');
  expect(document.activeElement).toBe(strip);
  expect(props.onRemove).not.toHaveBeenCalled();
  act(() => { remove.focus(); remove.click(); });
  expect(props.onRemove).toHaveBeenCalledExactlyOnceWith('first', true);
});

it('rejects stale row and header presses even if an earlier item comes back under a held pointer', () => {
  short = false;
  render({ busy: false });
  const strip = host.querySelector('section')!;
  const first = button('remove');
  const rows = props.items;
  const replacement = [{ ...rows[0], text: 'Different' }, rows[1]];
  for (const target of [first, button('send-next'), button('clear')]) {
    target.focus();
    pointer(target, 'pointerdown', 20);
    render({ items: replacement });
    render({ items: rows });
    expect(document.activeElement).toBe(strip);
    key('Enter');
    act(() => { target.dispatchEvent(new MouseEvent('click', { detail: 1, bubbles: true })); });
  }
  expect(button('remove')).toBe(first);
  expect(props.onRemove).not.toHaveBeenCalled();
  expect(props.onSendNext).not.toHaveBeenCalled();
  expect(props.onClear).not.toHaveBeenCalled();
  pointer(first, 'pointerdown', 20);
  act(() => { first.dispatchEvent(new MouseEvent('click', { detail: 1, bubbles: true })); });
  expect(props.onRemove).toHaveBeenCalledExactlyOnceWith('first', false);
});

const previewLabel = (index = 0) => host.querySelectorAll<HTMLLabelElement>('[data-queue-text] > label')[index];
function clickPreview(element: HTMLElement, detail = 1, modifiers: MouseEventInit = {}) {
  const event = new MouseEvent('click', { detail, bubbles: true, cancelable: true, ...modifiers });
  act(() => { element.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(true);
}

it('uses the pencil as the single edit tab stop and only opens the chosen preview on a fresh press', () => {
  render();
  click('toggle');
  const label = previewLabel(1);
  const pencil = host.querySelector<HTMLButtonElement>('[data-queue-edit="second"]')!;
  expect(label.control).toBe(pencil);
  expect(label.tabIndex).toBe(-1);
  expect(label.querySelector('button, [tabindex]')).toBeNull();
  clickPreview(label, 0);
  pointer(label, 'pointerdown', 22);
  clickPreview(label);
  expect(editor()).toBeNull();
  pointer(label, 'pointerdown', 22);
  pointer(label, 'pointerup', 22);
  clickPreview(label);
  expect(document.activeElement).toBe(editor());
  expect(editor().value).toBe('Verify');
  key('Escape');
  expect(pencil.isConnected).toBe(false);
  expect(document.activeElement).toBe(previewLabel(1).control);
  expect(document.activeElement?.id).toBe(pencil.id);
  expect(props.onEdit).not.toHaveBeenCalled();
  expect(props.onSendNext).not.toHaveBeenCalled();
});

it.each(['switch', 'drag', 'cancel', 'modifier', 'release', 'repeated', 'scroll', 'blur', 'hide', 'resize',
  'selection', 'pointer', 'other row', 'busy', 'owner', 'lift', 'keyboard'])(
  'does not forward a queued preview click through a %s change', reason => {
    short = false;
    render();
    const first = previewLabel();
    pointer(first, 'pointerdown', 20);
    if (reason === 'switch') render({ items: [{ ...props.items[0], text: 'Replacement' }, props.items[1]] });
    if (reason === 'drag') pointer(first, 'pointermove', 36);
    if (reason === 'cancel') pointer(first, 'pointercancel', 20);
    if (reason === 'modifier') key('Alt', { altKey: true });
    if (reason === 'scroll') act(() => { list().dispatchEvent(new Event('scroll')); });
    if (reason === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
    if (reason === 'hide') first.hidden = true;
    if (reason === 'resize') {
      resize(true);
      expect(first.isConnected).toBe(false);
      click('toggle');
      expect(previewLabel()).not.toBe(first);
    }
    if (reason === 'keyboard') key('Escape');
    if (reason === 'selection') window.getSelection()!.selectAllChildren(first);
    if (reason === 'busy') render({ busy: false });
    if (reason === 'owner') render({ onEdit: vi.fn(() => null) });
    if (reason === 'lift') first.closest('li')!.dataset.queueLifted = '';
    const next = previewLabel(reason === 'other row' ? 1 : 0);
    pointer(next, 'pointerup', 20, reason === 'pointer' ? 5 : 4);
    clickPreview(next, reason === 'repeated' ? 2 : 1, { altKey: reason === 'release' });
    expect(editor()).toBeNull();
    if (reason === 'selection') {
      expect(window.getSelection()!.toString()).toBe('Review');
      window.getSelection()!.removeAllRanges();
    }
    expect(props.onEdit).not.toHaveBeenCalled();
    expect(props.onSendNext).not.toHaveBeenCalled();
  },
);

it('requires a new gesture after disclosure, and leaves unconfirmed or clipped previews alone', () => {
  render();
  click('toggle');
  clickPreview(previewLabel());
  expect(editor()).toBeNull();
  const label = previewLabel();
  list().getBoundingClientRect = () => new DOMRect(0, 70, 200, 60);
  button('edit').getBoundingClientRect = () => new DOMRect(20, 10, 30, 20);
  pointer(label, 'pointerdown', 20);
  pointer(label, 'pointerup', 20);
  clickPreview(label);
  expect(editor()).toBeNull();
  button('edit').getBoundingClientRect = () => new DOMRect(20, 80, 30, 20);
  const destination = { kind: 'chat' as const, sessionId: 'a', workspace: '/repo', createdAt: 1 };
  render({ items: [{ ...props.items[0], delivery: { attempt: 'a'.repeat(32), destination } }] });
  pointer(previewLabel(), 'pointerdown', 90);
  pointer(previewLabel(), 'pointerup', 90);
  clickPreview(previewLabel());
  expect(editor()).toBeNull();
  expect(props.onSendNext).not.toHaveBeenCalled();
});

it('blocks modified and repeated queue activations and a pointer cancelled or invalidated by scrolling', () => {
  short = false;
  render();
  const remove = button('remove');
  remove.focus();
  for (const key of ['Enter', ' ']) {
    for (const flags of [{ repeat: true }, { isComposing: true }, { altKey: true },
      { ctrlKey: true }, { metaKey: true }, { shiftKey: true }]) {
      const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...flags });
      act(() => { remove.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
    }
  }
  pointer(remove, 'pointerdown', 20);
  pointer(remove, 'pointercancel', 20);
  act(() => { remove.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 })); });
  pointer(remove, 'pointerdown', 20);
  act(() => {
    list().dispatchEvent(new Event('scroll'));
    remove.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
  });
  expect(props.onRemove).not.toHaveBeenCalled();
  expect(props.onClear).not.toHaveBeenCalled();
});

it('reveals a hidden first prompt without sending, with the complete message available for review', () => {
  const text = 'First line\n' + 'Details\n'.repeat(120) + 'Last line';
  render({ busy: false, items: [{ ...props.items[0], text }, props.items[1]] });
  expect(list().hidden).toBe(true);
  click('send-next');
  const next = button('send-next');
  expect(document.activeElement).toBe(next);
  expect(list().hidden).toBe(false);
  expect(list().querySelector('pre')?.textContent).toBe(text);
  expect(document.getElementById(next.getAttribute('aria-describedby')!)?.textContent).toContain('Check the first');
  const repeated = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, repeat: true, key: 'Enter' });
  act(() => {
    next.dispatchEvent(repeated);
    next.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 }));
  });
  expect(repeated.defaultPrevented).toBe(true);
  expect(props.onSendNext).not.toHaveBeenCalled();
  key('Tab');
  key('Tab');
  expect(document.activeElement).toBe(list().querySelector('pre'));
  click('send-next');
  expect(props.onSendNext).toHaveBeenCalledExactlyOnceWith();
  expect(host.querySelector('.followup-queue-check')).toBeNull();
});

it('rechecks the first prompt after another scroll and retires its notice on replacement', () => {
  short = false;
  render({ busy: false });
  const current = button('text');
  list().getBoundingClientRect = () => new DOMRect(10, 60, 270, 90);
  current.getBoundingClientRect = () => new DOMRect(35, 38, 120, 22);
  list().scrollTop = 90;
  click('send-next');
  expect(list().scrollTop).toBe(0);
  expect(list().querySelector('pre')?.textContent).toBe('Review');
  list().scrollTop = 90;
  click('send-next');
  expect(list().scrollTop).toBe(0);
  expect(props.onSendNext).not.toHaveBeenCalled();
  render({ items: [{ ...props.items[0], text: 'New prompt' }] });
  expect(document.activeElement).toBe(host.querySelector('section'));
  expect(host.querySelector('.followup-queue-check')).toBeNull();
  expect(list().querySelector('pre')).toBeNull();
  key('Enter');
  expect(props.onSendNext).not.toHaveBeenCalled();
  button('text').getBoundingClientRect = () => new DOMRect(35, 66, 120, 22);
  click('send-next');
  expect(props.onSendNext).toHaveBeenCalledExactlyOnceWith();
});

it('discloses a short queue and handles successive Escape presses before a running turn can be stopped', () => {
  render();
  const outside = vi.fn();
  window.addEventListener('keydown', outside);
  try {
    expect(list().hidden).toBe(true);
    expect(button('toggle').getAttribute('aria-controls')).toBe(list().id);
    expect(button('toggle').getAttribute('aria-expanded')).toBe('false');
    click('toggle');
    expect(list().hidden).toBe(false);
    act(() => { document.body.dispatchEvent(new Event('pointerdown', { bubbles: true })); });
    expect(list().hidden).toBe(true);
    click('toggle');
    click('edit');
    expect(document.activeElement).toBe(editor());
    expect(button('toggle').disabled).toBe(true);
    expect(button('clear').disabled).toBe(true);
    key('Escape');
    expect(document.activeElement).toBe(button('edit'));
    key('Escape');
    expect(outside).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(button('toggle'));
    expect(list().hidden).toBe(true);
    expect(props.onEdit).not.toHaveBeenCalled();
    expect(props.onSendNext).not.toHaveBeenCalled();
    expect(props.onClear).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener('keydown', outside);
  }
});

it('preserves the edited item and its selection across resize, then returns focus to the same row', () => {
  short = false;
  render({ busy: false });
  expect(button('toggle')).toBeNull();
  expect(list().hidden).toBe(false);
  act(() => { host.querySelector<HTMLButtonElement>('[data-queue-edit="second"]')!.click(); });
  const field = editor();
  field.setSelectionRange(1, 4);
  resize(true);
  expect(button('toggle').getAttribute('aria-expanded')).toBe('true');
  expect(button('send-next').disabled).toBe(true);
  expect(editor()).toBe(field);
  expect(document.activeElement).toBe(field);
  expect([field.selectionStart, field.selectionEnd]).toEqual([1, 4]);
  key('Enter', { isComposing: true });
  expect(props.onEdit).not.toHaveBeenCalled();
  key('Enter');
  expect(props.onEdit).toHaveBeenCalledExactlyOnceWith('second', 'Verify');
  expect(document.activeElement?.getAttribute('data-queue-edit')).toBe('second');
  expect(button('send-next').disabled).toBe(false);
  expect(props.onSendNext).not.toHaveBeenCalled();
  resize(false);
  expect(button('toggle')).toBeNull();
  expect(list().hidden).toBe(false);
});

it('keeps modified Enter in the editor without a live review and allows native Shift+Enter', () => {
  render();
  click('toggle');
  click('edit');
  const field = editor();
  for (const init of [{ altKey: true }, { ctrlKey: true }, { metaKey: true }, { altKey: true, ctrlKey: true }]) {
    key('Enter', init);
    expect(document.activeElement).toBe(field);
  }
  for (const init of [{ altKey: true }, { ctrlKey: true }, { metaKey: true }, { shiftKey: true }, { repeat: true }]) {
    key('Escape', init);
    expect(document.activeElement).toBe(field);
    button('edit-cancel').focus();
    key('Escape', init);
    expect(editor()).toBe(field);
    field.focus();
  }
  const newline = new KeyboardEvent('keydown', { key: 'Enter', shiftKey: true, bubbles: true, cancelable: true });
  act(() => { field.dispatchEvent(newline); });
  expect(newline.defaultPrevented).toBe(false);
  expect(props.onEdit).not.toHaveBeenCalled();
  expect(props.onSendNext).not.toHaveBeenCalled();
});

it('keeps a rejected edit open, cancels from its buttons, and drops an auto-drained editor', () => {
  render({ onEdit: vi.fn(() => 'Prompt is no longer valid') });
  click('toggle');
  click('edit');
  key('Enter');
  expect(host.querySelector('[role="alert"]')?.textContent).toContain('no longer valid');
  button('edit-save').focus();
  key('Escape');
  expect(document.activeElement).toBe(button('edit'));
  click('edit');
  render({ items: props.items.slice(1), busy: false, locked: true });
  expect(editor()).toBeNull();
  expect(button('clear').disabled).toBe(true);
  expect(button('send-next').disabled).toBe(true);
  expect(props.onEdit).toHaveBeenCalledTimes(1);
  expect(props.onSendNext).not.toHaveBeenCalled();
});

it('tabs from the editor through Cancel and Save and leaves the queue at either end', () => {
  render();
  click('toggle');
  click('edit');
  const tab = (shiftKey: boolean) => {
    const event = new KeyboardEvent('keydown', { key: 'Tab', shiftKey, bubbles: true, cancelable: true });
    act(() => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(tab(true)).toBe(false);
  expect(tab(false)).toBe(true);
  expect(document.activeElement).toBe(button('edit-cancel'));
  expect(tab(false)).toBe(true);
  expect(document.activeElement).toBe(button('edit-save'));
  expect(tab(false)).toBe(false);
  expect(tab(true)).toBe(true);
  expect(tab(true)).toBe(true);
  expect(document.activeElement).toBe(editor());
  key('Tab', { isComposing: true });
  expect(document.activeElement).toBe(editor());
  expect(props.onEdit).not.toHaveBeenCalled();
  expect(props.onSendNext).not.toHaveBeenCalled();
});

it('keeps a file comment and count beside the question, with all original context still editable', () => {
  const comment = { role: 'file-comment' as const, detail: 'src/main.ts:2-9', id: 'f', turnId: '',
    messageId: null, text: 'local code '.repeat(800) + '\nComment: Please fix this.' };
  const second = { ...comment, id: 'b', role: 'browser' as const, text: 'Browser note', detail: 'site' };
  const result = enqueuePrompt({}, 'session', 'Where should I begin?', { quotes: [comment, second] });
  if (!result.ok) throw new Error('Expected a queued prompt.');
  render({ items: [result.item] });
  click('toggle');
  const row = host.querySelector<HTMLElement>('.followup-queue-text')!;
  expect(row.dataset.queueText).toBe('Where should I begin?');
  expect(row.textContent).toContain('File comment · src/main.ts:2-9');
  expect(row.textContent).toContain('+1 more');
  expect(row.textContent).not.toContain('local code');
  expect(row.title).toBe(result.item.text);
  click('edit');
  expect(editor().value).toBe(result.item.text);
  expect(editor().value).toBe('Quoted context:\n> [File comment · src/main.ts:2-9] ' +
    comment.text.replace('\n', '\n> ') + '\n\n> [Browser · site] Browser note\n\nWhere should I begin?');
});

it.each(['live', 'reloaded', 'unbound'])('edits %s quoted rows without inferring or discarding comments', mode => {
  short = false;
  const owner = { kind: 'chat', workspace: '/a', sessionId: 'one', createdAt: 21 } as const;
  const result = enqueuePrompt({}, 'one', 'Original', {
    target: mode === 'unbound' ? undefined : owner,
    quotes: [{ id: 'quote', role: 'review-comment', text: 'Line content', detail: 'src/資料.ts:2-9',
      turnId: '', messageId: null, comment: 'Review note' }],
  });
  if (!result.ok) throw Error('Expected a queued prompt');
  const items = queueForSession(mode === 'reloaded'
    ? parseQueueStore({ version: 1, queues: result.store }) : result.store, 'one');
  const edits = new QueueEdits();
  let stale = false;
  const controller: QueueEditor = {
    get resume() { return edits.editing(items); },
    start: item => edits.start(item, owner),
    remember(edit, draft) {
      if (stale || !edits.matches(edit, items, owner)) return false;
      edit.draft = draft;
      return true;
    },
    cancel(edit) { edits.finish(edit); return true; },
  };
  const change = (value: string) => act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(editor(), value);
    editor().dispatchEvent(new Event('input', { bubbles: true }));
  });
  render({ items, editor: controller });
  click('edit');
  const question = editor();
  const expand = () => host.querySelector<HTMLButtonElement>('.followup-queue-edit-context button');
  if (mode !== 'live') {
    expect(question.value).toBe(result.item.text);
    expect(expand()).toBeNull();
    return;
  }
  expect(question.value).toBe('Original');
  expect(document.getElementById(question.getAttribute('aria-describedby')!)?.textContent).toBe('1 quote kept');
  expect(host.textContent).not.toContain('Line content');
  change('   ');
  expect(button('edit-save').disabled).toBe(true);
  key('Enter');
  expect(host.querySelector('[role="alert"]')?.textContent).toContain('empty');
  change('Replacement');
  key('Enter', { isComposing: true });
  expect(props.onEdit).not.toHaveBeenCalled();
  const prefix = result.item.text.slice(0, -'Original'.length);
  expect(queueEditContent(controller.resume!)?.text).toBe(prefix + 'Replacement');
  act(() => {
    question.setSelectionRange(2, 6, 'backward');
    question.dispatchEvent(new Event('select'));
  });
  stale = true;
  act(() => expand()!.click());
  expect(editor()).toBe(question);
  stale = false;
  act(() => expand()!.click());
  expect(question.isConnected).toBe(false);
  expect(document.activeElement).toBe(editor());
  expect(editor().value).toBe(prefix + 'Replacement');
  expect([editor().selectionStart, editor().selectionEnd, editor().selectionDirection])
    .toEqual([prefix.length + 2, prefix.length + 6, 'backward']);
  expect(expand()).toBeNull();
  resize(true);
  expect(editor().value).toBe(prefix + 'Replacement');
  change('Question only');
  key('Enter');
  expect(props.onEdit).toHaveBeenCalledExactlyOnceWith(result.item.id, 'Question only', controller.resume);
  expect(queueEditContent(controller.resume!)?.text).toBe('Question only');
  expect(props.onSendNext).not.toHaveBeenCalled();
});

function openFailedQueueEdit() {
  const owner = { kind: 'chat', workspace: '/source', sessionId: 'one', createdAt: 21 } as const;
  const result = enqueuePrompt({}, 'one', 'Original', {
    target: owner,
    quotes: [{ id: 'quote', role: 'review-comment', text: 'Private context', detail: 'src/review.ts:2-9',
      turnId: '', messageId: null, comment: 'Old note' }],
  });
  if (!result.ok) throw Error('Queue fixture');
  const items = [result.item];
  const edits = new QueueEdits();
  const active = edits.start(result.item, owner);
  active.saveFailed = true;
  const controller: QueueEditor = {
    get resume() { return edits.editing(items); },
    start: item => edits.start(item, owner),
    remember(edit, draft) { edit.draft = draft; return true; },
    cancel(edit) { edits.finish(edit); return true; },
    canCopy: edit => edits.matches(edit, items, owner),
  };
  render({ items, editor: controller });
  const input = (value: string) => act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(editor(), value);
    editor().dispatchEvent(new Event('input', { bubbles: true }));
  });
  return { input, retire: () => edits.start(result.item, owner) };
}

it('copies only the visible queue edit, with hidden context included only after Edit full text', async () => {
  const writeText = vi.fn(async (_text: string) => {});
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  const { input } = openFailedQueueEdit();
  input('  My edit\n東京  ');
  expect(editor().value).not.toContain('Private context');
  expect(host.textContent).not.toContain('Private context');
  const copy = button('edit-copy');
  editor().focus();
  key('Tab');
  key('Tab');
  expect(document.activeElement).toBe(copy);
  editor().dataset.composing = 'true';
  await act(async () => copy.click());
  delete editor().dataset.composing;
  expect(writeText).not.toHaveBeenCalled();
  await act(async () => copy.click());
  expect(writeText.mock.calls).toEqual([['  My edit\n東京  ']]);
  expect(document.activeElement).toBe(copy);
  act(() => host.querySelector<HTMLButtonElement>('.followup-queue-edit-context button')!.click());
  expect(editor().value).toContain('Private context');
  expect(editor().value).toContain('My edit\n東京');
  await act(async () => button('edit-copy').click());
  expect(writeText.mock.calls[1]).toEqual([editor().value]);
  expect(props.onEdit).not.toHaveBeenCalled();
  expect(props.onSendNext).not.toHaveBeenCalled();
});

it.each(['owner', 'text', 'focus', 'lock'])(
  'stops copying a queued edit after a %s change during clipboard denial', async kind => {
    let reject!: () => void;
    const writeText = vi.fn(() => new Promise<void>((_resolve, fail) => { reject = () => fail(Error('Denied')); }));
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    const fallback = vi.fn(() => true);
    const previous = Object.getOwnPropertyDescriptor(document, 'execCommand');
    Object.defineProperty(document, 'execCommand', { configurable: true, value: fallback });
    try {
      const { input, retire } = openFailedQueueEdit();
      const buttonBefore = button('edit-copy');
      buttonBefore.focus();
      click('edit-copy');
      click('edit-copy');
      expect(writeText.mock.calls).toEqual([['Original']]);
      if (kind === 'owner') retire();
      if (kind === 'text') {
        input('New text');
        input('Original');
      }
      if (kind === 'focus') {
        editor().focus();
        buttonBefore.focus();
      }
      if (kind === 'lock') render({ locked: true });
      await act(async () => reject());
      expect(fallback).not.toHaveBeenCalled();
      expect(host.textContent).not.toMatch(/Edit copied|could not copy/i);
      expect(editor().value).toBe('Original');
      expect(props.onEdit).not.toHaveBeenCalled();
      expect(props.onSendNext).not.toHaveBeenCalled();
    } finally {
      if (previous) Object.defineProperty(document, 'execCommand', previous);
      else Reflect.deleteProperty(document, 'execCommand');
    }
  },
);

it('does not project hidden prompt bodies or rescan other rows on parent and editor changes', () => {
  let reads = 0;
  const body = 'entry  '.repeat(7000);
  const extra = { id: 'long', createdAt: 3, get text() { reads++; return body; } };
  render({ items: [...props.items, extra] });
  expect(list().hidden).toBe(true);
  expect(list().childElementCount).toBe(0);
  expect(reads).toBe(0);
  expect(host.querySelector('.followup-queue-count')?.textContent).toBe('Queued (3)');
  click('toggle');
  const long = host.querySelector<HTMLElement>('[data-queue-item="long"] [data-queue-text]')!;
  expect(long.title).toBe(body);
  expect(long.dataset.queueText?.length).toBeLessThanOrEqual(180);
  expect(reads).toBeGreaterThan(0);
  const first = reads;
  render({ busy: false });
  render();
  click('edit');
  key('Escape', { isComposing: true });
  expect(document.activeElement).toBe(editor());
  key('Escape');
  expect(reads).toBe(first);
  click('toggle');
  expect(list().hidden).toBe(true);
  expect(list().childElementCount).toBe(0);
});

it('abandons a replaced row even if the same bucket-local ID is immediately reused', () => {
  short = false;
  render({ busy: false });
  click('edit');
  const old = editor();
  render({ items: [{ ...props.items[0], text: 'Different prompt' }] });
  expect(old.isConnected).toBe(false);
  expect(editor()).toBeNull();
  expect(list().textContent).toContain('Different prompt');
  expect(list().textContent).not.toContain('Review');
  expect(props.onEdit).not.toHaveBeenCalled();
  expect(props.onSendNext).not.toHaveBeenCalled();
});

it('keeps an active editor during a refresh and only saves after controls unlock', () => {
  short = false;
  render();
  click('edit');
  const active = editor();
  render({ locked: true });
  expect(button('edit-save').disabled).toBe(true);
  key('Enter');
  expect(props.onEdit).not.toHaveBeenCalled();
  expect(editor()).toBe(active);
  render({ locked: false });
  key('Enter');
  expect(props.onEdit).toHaveBeenCalledExactlyOnceWith('first', 'Review');
});

function arrange() {
  short = false;
  const reorder = vi.fn();
  const items = [...props.items, { id: 'third', createdAt: 3, text: 'Finish' }];
  render({ onReorder: reorder, items });
  return { reorder, items };
}

const handle = (index: number) => list().querySelectorAll<HTMLButtonElement>('[data-queue-handle]')[index];
const lifted = () => list().querySelector('[data-queue-lifted]');

it('releases a lifted handle when the user scrolls away, without dropping or snapping back', () => {
  const { reorder } = arrange();
  const anchor = handle(1);
  anchor.focus();
  key(' ');
  key('ArrowDown');
  expect(lifted()?.contains(anchor)).toBe(true);
  list().getBoundingClientRect = () => new DOMRect(0, 100, 300, 90);
  list().scrollTop = 70;
  anchor.getBoundingClientRect = () => new DOMRect(0, 55, 22, 22);
  act(() => { list().dispatchEvent(new Event('scroll')); });
  expect(lifted()).toBeNull();
  expect(document.activeElement).toBe(host.querySelector('section'));
  expect(list().scrollTop).toBe(70);
  key('Enter');
  expect(reorder).not.toHaveBeenCalled();
  expect(props.onMove).not.toHaveBeenCalled();
  expect(props.onSendNext).not.toHaveBeenCalled();
});

it.each([' ', 'Enter', 'Tab'])('previews keyboard moves and commits once on %s', drop => {
  const { items, reorder } = arrange();
  const anchor = handle(2);
  anchor.focus();
  key('Enter', { isComposing: true });
  key(' ', { repeat: true });
  expect(lifted()).toBeNull();
  key(' ');
  expect(lifted()?.contains(anchor)).toBe(true);
  key('ArrowUp');
  key('Home');
  key('End');
  key('ArrowUp');
  key('ArrowUp');
  key('ArrowUp');
  expect(handle(2)).toBe(anchor);
  expect(reorder).not.toHaveBeenCalled();
  expect(host.textContent).toContain('Moving prompt 3 to position 1 of 3');
  key('Enter', { repeat: true });
  key(drop);
  expect(lifted()).toBeNull();
  expect(reorder).toHaveBeenCalledExactlyOnceWith(items[2], 0);
  expect(props.onMove).not.toHaveBeenCalled();
  expect(props.onSendNext).not.toHaveBeenCalled();
  expect(props.onClear).not.toHaveBeenCalled();
});

it('restores the moved handle and the same item after its directional button becomes disabled', () => {
  const { items } = arrange();
  const [first, second, third] = items;
  const mover = list().querySelectorAll<HTMLButtonElement>('.followup-queue-move-up')[1];
  render({
    onMove: () => renderLater([second, first, third]),
    onReorder: () => renderLater([first, third, second]),
  });
  function renderLater(order: typeof items) {
    props = { ...props, items: order };
    root.render(createElement(QueuedFollowUps, props));
  }
  mover.focus();
  act(() => mover.click());
  expect(mover.disabled).toBe(true);
  expect(document.activeElement).toBe(handle(0));
  key('Enter');
  key('End');
  key(' ');
  expect(document.activeElement).toBe(handle(2));
  expect(handle(2).closest('li')?.dataset.queueItem).toBe(second.id);
  expect(host.textContent).toContain('Moved to position 3 of 3');
});

it.each(['locked', 'switch', 'drained', 'edited', 'owner', 'stop', 'resize', 'blur', 'lost focus', 'escape'])(
  'cancels a lifted keyboard reorder on %s', reason => {
    const { items, reorder } = arrange();
    handle(1).focus();
    key('Enter');
    key('End');
    if (reason === 'locked') render({ locked: true });
    if (reason === 'switch') render({ items: items.map(item => ({ ...item })) });
    if (reason === 'drained') render({ items: items.slice(1) });
    if (reason === 'edited') click('edit');
    if (reason === 'owner') render({ onReorder: vi.fn() });
    if (reason === 'stop') render({ cancelling: true });
    if (reason === 'resize' || reason === 'blur') act(() => { window.dispatchEvent(new Event(reason)); });
    if (reason === 'lost focus') act(() => button('edit').focus());
    if (reason === 'escape') key('Escape');
    expect(lifted()).toBeNull();
    expect(reorder).not.toHaveBeenCalled();
    expect(props.onMove).not.toHaveBeenCalled();
    expect(props.onRemove).not.toHaveBeenCalled();
    expect(props.onSendNext).not.toHaveBeenCalled();
  },
);

it('first Escape cancels the move, second collapses the short queue and returns focus to the disclosure', () => {
  const { reorder } = arrange();
  resize(true);
  click('toggle');
  handle(0).focus();
  key('Enter');
  key('ArrowDown');
  key('Escape');
  expect(list().hidden).toBe(false);
  expect(document.activeElement).toBe(handle(0));
  key('Escape');
  expect(list().hidden).toBe(true);
  expect(document.activeElement).toBe(button('toggle'));
  expect(reorder).not.toHaveBeenCalled();
});

function pointer(target: HTMLElement, type: string, clientY: number, pointerId = 4, clientX = 10) {
  const event = new MouseEvent(type, { clientY, clientX, bubbles: true, cancelable: true, button: 0 });
  Object.defineProperties(event, { pointerId: { value: pointerId }, isPrimary: { value: true } });
  act(() => { target.dispatchEvent(event); });
}

function geometry() {
  const node = list();
  Object.defineProperties(node, { offsetHeight: { value: 100 }, clientHeight: { value: 100 } });
  node.getBoundingClientRect = () => new DOMRect(0, 0, 240, 125);
  Array.from(node.children).forEach((row, i) => {
    Object.defineProperties(row, { offsetTop: { value: i * 31 }, offsetHeight: { value: 30 } });
  });
  const source = handle(0);
  source.setPointerCapture = vi.fn();
  source.hasPointerCapture = vi.fn(() => true);
  source.releasePointerCapture = vi.fn();
  return source;
}

it('moves only from the handle with captured pointer, scaled row positions and no intermediate writes', () => {
  const { reorder, items } = arrange();
  const source = geometry();
  pointer(source, 'pointerdown', 22);
  expect(source.setPointerCapture).toHaveBeenCalledWith(4);
  pointer(source, 'pointermove', 25);
  expect(lifted()).toBeNull();
  pointer(source, 'pointermove', 45);
  expect(lifted()).toBe(source.closest('li'));
  expect(host.textContent).toContain('position 2 of 3');
  pointer(source, 'pointerup', 95, 9);
  expect(reorder).not.toHaveBeenCalled();
  pointer(source, 'pointerup', 95);
  expect(source.releasePointerCapture).toHaveBeenCalledWith(4);
  expect(reorder).toHaveBeenCalledExactlyOnceWith(items[0], 2);
  expect(lifted()).toBeNull();
});

it.each(['lostpointercapture', 'pointercancel', 'outside', 'escape', 'blur', 'locked', 'replaced'])(
  'never drops a pointer move after %s', reason => {
    const { items, reorder } = arrange();
    const source = geometry();
    pointer(source, 'pointerdown', 22);
    pointer(source, 'pointermove', 95);
    if (reason === 'locked') render({ reorderLocked: true });
    if (reason === 'replaced') render({ items: [...items].reverse() });
    if (reason === 'escape') key('Escape');
    if (reason === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
    if (reason === 'lostpointercapture' || reason === 'pointercancel') pointer(source, reason, 95);
    pointer(source, 'pointerup', 95, 4, reason === 'outside' ? -40 : 10);
    expect(lifted()).toBeNull();
    expect(reorder).not.toHaveBeenCalled();
    expect(props.onSendNext).not.toHaveBeenCalled();
  },
);

it('avoids reading or announcing queued content again during each keyboard move', () => {
  let reads = 0;
  const extra = { id: 'long', createdAt: 3, get text() { reads++; return 'confidential '.repeat(3000); } };
  short = false;
  render({ items: [...props.items, extra], onReorder: vi.fn() });
  const baseline = reads;
  handle(2).focus();
  key('Enter');
  key('Home');
  key('ArrowDown');
  key('Escape');
  expect(reads).toBe(baseline);
  for (const node of host.querySelectorAll('[role=status]')) expect(node.textContent).not.toContain('confidential');
});
