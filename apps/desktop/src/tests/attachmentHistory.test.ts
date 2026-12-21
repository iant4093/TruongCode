import { expect, it } from 'vitest';
import { AttachmentHistory } from '../lib/attachmentHistory';
import { MAX_TOTAL_ATTACHMENT_BYTES, type PendingDocument } from '../lib/attachments';

const pdf: PendingDocument = {
  id: 'first', media_type: 'application/pdf', name: 'first.pdf', data: 'AA==', size: 1,
};
const linked = { ...pdf, mentions: [{ start: 0, label: 'first.pdf' }] };
const before = { text: '@first.pdf ', files: [linked] };
const after = { text: '', files: [] };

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
