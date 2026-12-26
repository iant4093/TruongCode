import { expect, it } from 'vitest';
import { AttachmentHistory } from '../lib/attachmentHistory';
import { MAX_TOTAL_ATTACHMENT_BYTES, type PendingAttachment, type PendingDocument } from '../lib/attachments';

const pdf: PendingDocument = {
  id: 'first', media_type: 'application/pdf', name: 'first.pdf', data: 'AA==', size: 1,
};
const linked = { ...pdf, mentions: [{ start: 0, label: 'first.pdf' }] };
const before = { text: '@first.pdf ', files: [linked] };
const after = { text: '', files: [] };

it('undoes and redoes only a reviewed, exactly marked path and its single text file', () => {
  const h = new AttachmentHistory();
  const source = { text: '@fi', files: [pdf], selection: { start: 3, end: 3, direction: 'none' as const } };
  const card = {
    id: 'file', name: 'file#1', media_type: 'text/plain' as const, data: '1: row\n', size: 7,
    mentions: [{ label: 'src/file#1', start: 0 }],
  };
  const linked = { text: '@src/file#1 ', files: [pdf, card] };
  h.record(source, linked, 'review');
  expect(h.hasCard(false)).toBe(true);
  expect(h.replay(linked.text, linked.files, false, source.text)).toBeUndefined();
  const undone = h.replay(linked.text, linked.files, false)!;
  expect(undone).toEqual(source);
  expect(h.replay(undone.text, undone.files, true)).toEqual(linked);
  h.clear();
  expect(h.replay(linked.text, linked.files, false)).toBeUndefined();
  for (const changed of [
    [card, pdf], [pdf, { ...card, mentions: [] }], [pdf, { ...card, id: pdf.id }],
    [pdf, { ...card, mentions: [{ start: 1, label: 'src/file#1' }] }],
    [{ ...pdf, data: 'AQ==' }, card], [pdf, { ...card, data: 'x'.repeat(65537), size: 65537 }],
    [pdf, { ...card, data: 'changed text' }],
  ]) {
    h.record(source, { ...linked, files: changed }, 'review');
    expect(h.hasCard(false)).toBe(false);
    expect(h.replay(linked.text, changed, false)).toBeUndefined();
  }
});

it('charges repeated review additions to the same bounded text cache as clipboard cards', () => {
  const h = new AttachmentHistory();
  const source = { text: '@file', files: [], selection: { start: 5, end: 5, direction: 'none' as const } };
  const card = { name: 'file', media_type: 'text/plain' as const, data: 'x'.repeat(65536), size: 65536,
    mentions: [{ label: 'file', start: 0 }] };
  for (let i = 1; i <= 17; i++) {
    const step = { text: '@file ', files: [{ ...card, id: String(i) }] };
    h.record(source, step, 'review');
    h.record(step, source, 'native');
  }
  let files: readonly PendingAttachment[] = source.files;
  for (let i = 17; i >= 2; i--) {
    const restored = h.replay('@file', files, false, '@file ')!;
    expect(restored.files[0].id).toBe(String(i));
    files = h.replay(restored.text, restored.files, false)!.files;
  }
  expect(h.replay('@file', files, false, '@file ')).toBeUndefined();
});

it('only exposes the last unreplayed native edit of the same text and tray, with unchanged file order', () => {
  const history = new AttachmentHistory();
  const spoken = { text: 'Explain', files: [pdf] };
  history.record(before, spoken, 'native');
  expect(history.lastNative(spoken.text, spoken.files)).toBe(before);
  expect(history.lastNative('Different', spoken.files)).toBeUndefined();
  expect(history.lastNative(spoken.text, [...spoken.files])).toBeUndefined();
  const undo = history.replay(spoken.text, spoken.files, false, before.text)!;
  expect(history.lastNative(spoken.text, spoken.files)).toBeUndefined();
  const redo = history.replay(undo.text, undo.files, true, spoken.text)!;
  expect(history.lastNative(spoken.text, redo.files)).toBeUndefined();
  expect(history.lastNative(spoken.text, spoken.files)).toBeUndefined();
  history.record(before, spoken, 'native');
  const typed = { ...spoken, text: 'Explain this' };
  history.record(spoken, typed, 'typing');
  expect(history.lastNative(typed.text, typed.files)).toBeUndefined();
  history.record(before, after, 'native');
  expect(history.lastNative(after.text, after.files)).toBeUndefined();
  const second = { ...pdf, id: 'second' };
  const swapped = [second, pdf];
  history.record({ ...before, files: [pdf, second] }, { ...spoken, files: swapped }, 'native');
  expect(history.lastNative(spoken.text, swapped)).toBeUndefined();
});

it('traces native history across grouped typing without skipping a file edit', () => {
  const history = new AttachmentHistory();
  history.record(before, after, 'native');
  let current = { text: '', files: after.files };
  for (const text of ['a', 'ab', 'abc']) {
    const next = { text, files: after.files };
    history.record(current, next, 'typing');
    current = next;
  }
  const empty = history.replay('abc', after.files, false, '')!;
  expect(empty.files).toHaveLength(0);
  const restored = history.replay('', empty.files, false, before.text)!;
  expect(restored.files[0]).toBe(linked);
  const removed = history.replay(restored.text, restored.files, true, '')!;
  expect(removed.files).toHaveLength(0);
  const typed = history.replay('', removed.files, true, 'abc')!;
  expect(typed.text).toBe('abc');
  expect(history.replay('abc', typed.files, false, before.text)).toBeUndefined();
});

it('invalidates saved files on an external tray replacement, stale text or divergent native history', () => {
  for (const cause of ['tray', 'text', 'history']) {
    const history = new AttachmentHistory();
    history.record(before, after, 'native');
    switch (cause) {
      case 'tray': history.check('', []); break;
      case 'text': history.check('different', after.files); break;
      case 'history': expect(history.replay('', after.files, false, 'other')).toBeUndefined(); break;
    }
    expect(history.replay('', after.files, false, before.text)).toBeUndefined();
  }
});

it('does not retain setup commands, oversized drafts, unbounded uploads or file swaps', () => {
  for (const [start, end] of [
    [before, { text: '/connect', files: [] }],
    [{ text: '/secret NAME', files: [pdf] }, after],
    [{ text: '/se', files: [pdf] }, after],
    [{ text: 'x'.repeat(256 * 1024 + 1), files: [pdf] }, after],
    [{ text: '', files: [{ ...pdf, size: MAX_TOTAL_ATTACHMENT_BYTES + 1 }] }, after],
    [before, { text: '', files: [{ ...pdf, data: 'AQ==' }] }],
    [before, { text: '', files: [{ ...pdf, id: 'new' }] }],
  ]) {
    const history = new AttachmentHistory();
    history.record(start, end, 'native');
    expect(history.replay(end.text, end.files, false, start.text)).toBeUndefined();
  }
});

it('bounds retained text and step count, including after undo then a new removal', () => {
  for (const chunk of [1, 100_000]) {
    const history = new AttachmentHistory();
    const text = 'x'.repeat(chunk);
    history.record({ text, files: [pdf] }, { text, files: after.files }, 'card');
    expect(history.hasCard(false)).toBe(true);
    const restored = history.replay(text, after.files, false)!;
    expect(history.hasCard(true)).toBe(true);
    history.record(restored, { text, files: after.files }, 'card');
    expect(history.hasCard(true)).toBe(false);
    let current = { text, files: after.files };
    const count = chunk === 1 ? 64 : 1;
    for (let i = 0; i < count; i++) {
      const next = { text: current.text + '!', files: after.files };
      history.record(current, next, 'typing');
      current = next;
    }
    const first = history.replay(current.text, current.files, false, text)!;
    expect(first.text).toBe(text);
    expect(history.hasCard(false)).toBe(false);
  }
});

it('limits native grouping to contiguous path edits on the same draft, tray and undo direction', () => {
  const h = new AttachmentHistory();
  const files = [pdf];
  const prompt = { text: 'Keep this', files };
  const path = { text: 'Keep @one this', files };
  const typed = { text: 'Keep @one more this', files };
  h.record(prompt, path, 'path');
  h.record(path, typed, 'typing');
  expect(h.nativePath(typed.text, files, false)).toBe(true);
  expect(h.nativePath(typed.text, files, true)).toBe(false);
  expect(h.nativePath(typed.text, [...files], false)).toBe(false);
  expect(h.nativePath(path.text, files, false)).toBe(false);
  const first = h.replay(typed.text, files, false, path.text)!;
  expect(h.nativePath(first.text, first.files, false)).toBe(true);
  expect(h.nativePath(first.text, first.files, true)).toBe(true);
  const second = h.replay(first.text, first.files, false, prompt.text)!;
  expect(h.nativePath(second.text, second.files, false)).toBe(false);
  expect(h.nativePath(second.text, second.files, true)).toBe(true);
  h.clear();
  expect(h.nativePath(second.text, second.files, true)).toBe(false);
  h.record(prompt, path, 'path');
  h.record(path, typed, 'native');
  expect(h.nativePath(typed.text, files, false)).toBe(false);
});

it('splits native WebKit undo groups only at observed path edits in the same editor', () => {
  const h = new AttachmentHistory();
  const files = [pdf];
  const prompt = { text: 'Keep', files, selection: { start: 1, end: 4, direction: 'forward' as const } };
  const first = { text: 'Keep @one ', files };
  const second = { text: 'Keep @one @two ', files };
  const typed = { text: 'Keep @one @two !', files };
  h.record(prompt, first, 'path');
  h.record(first, second, 'path');
  h.record(second, typed, 'typing');
  expect(h.hasSplit(false)).toBe(false);
  for (const position of [typed, second, first, prompt]) h.observeUndo(position.text);
  const undoTyping = h.replay(typed.text, files, false, '')!;
  expect(undoTyping).toEqual(second);
  expect(h.nativePath(second.text, undoTyping.files, false)).toBe(false);
  expect(h.nativePath(second.text, undoTyping.files, true)).toBe(false);
  expect(h.hasSplit(false)).toBe(true);
  const undoTwo = h.replay(second.text, undoTyping.files, false)!;
  expect(undoTwo).toEqual(first);
  const undoOne = h.replay(first.text, undoTwo.files, false)!;
  expect(undoOne).toEqual(prompt);
  expect(h.hasSplit(false)).toBe(false);
  const redoOne = h.replay(prompt.text, undoOne.files, true)!;
  expect(redoOne).toEqual(first);
  const redoTwo = h.replay(first.text, redoOne.files, true)!;
  expect(redoTwo).toEqual(second);
  const redoTyping = h.replay(second.text, redoTwo.files, true)!;
  expect(redoTyping).toEqual(typed);
  expect(h.hasSplit(true)).toBe(false);
  h.clear();
  expect(h.hasSplit(false)).toBe(false);
  expect(h.replay(typed.text, redoTyping.files, false)).toBeUndefined();
});

it('leaves native undo intact outside observed paths and forgets a split on any owner or file change', () => {
  const h = new AttachmentHistory();
  const mentioned = { text: '@path @first.pdf ', files: [{ ...pdf, mentions: [{ start: 6, label: 'first.pdf' }] }] };
  h.record(before, mentioned, 'path');
  expect(h.replay(mentioned.text, mentioned.files, false, '')).toBeUndefined();
  h.record(before, mentioned, 'path');
  h.observeUndo(mentioned.text);
  h.observeUndo(before.text);
  const restored = h.replay(mentioned.text, mentioned.files, false, '')!;
  expect(restored).toEqual(before);
  expect(h.hasSplit(true)).toBe(true);
  expect(h.replay(restored.text, [...restored.files], true)).toBeUndefined();
  expect(h.hasSplit(true)).toBe(false);
  h.record(before, mentioned, 'path');
  h.observeUndo(mentioned.text);
  const ordinary = h.replay(mentioned.text, mentioned.files, false, before.text)!;
  expect(ordinary).toEqual(before);
  expect(h.hasSplit(true)).toBe(false);
});

it('keeps a non-native mention bound to its draft, ordered tray, exact caret and redo cursor', () => {
  const history = new AttachmentHistory();
  const before = { text: 'Use @rel now', files: [pdf], selection: { start: 8, end: 8, direction: 'none' as const } };
  const after = { text: 'Use @release  now', files: before.files,
    selection: { start: 13, end: 13, direction: 'none' as const } };
  history.record(before, after, 'fallback');
  expect(history.hasCard(false)).toBe(true);
  expect(history.nativePath(after.text, after.files, false)).toBe(false);
  const undo = history.replay(after.text, after.files, false)!;
  expect(undo).toEqual(before);
  expect(history.replay(undo.text, undo.files, true)).toEqual(after);
  history.clear();
  history.record(before, after, 'fallback');
  expect(history.replay(after.text, [...after.files], false)).toBeUndefined();
  expect(history.replay(after.text, after.files, false)).toBeUndefined();
  history.record(before, after, 'fallback');
  const previous = history.replay(after.text, after.files, false)!;
  history.record(previous, { ...previous, text: 'Another draft' }, 'typing');
  expect(history.hasCard(true)).toBe(false);
  expect(history.replay('Another draft', previous.files, true)).toBeUndefined();
});
