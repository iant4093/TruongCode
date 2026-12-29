import { describe, expect, it } from 'vitest';
import { AttachmentHistory } from '../lib/attachmentHistory';
import { ComposerUndo, type DraftPosition, type UndoOwner } from '../lib/composerUndo';

const owner: UndoOwner = {
  workspace: '/work/chat', chat: 'a', tab: 'first', created: 9, mode: 'build', agent: 'build',
  model: 'test', effort: null, access: 'ask',
};
const sibling = { ...owner, chat: 'b', tab: 'second' };
function pos(text: string, start = text.length, end = start, direction: DraftPosition['direction'] = 'none') {
  return { text, start, end, direction };
}

function replaced() {
  const mirror = new ComposerUndo();
  mirror.observe(owner, 1, pos('say yes', 4, 7, 'backward'), pos('say n'), 'insertText', 2);
  mirror.observe(owner, 1, pos('say n'), pos('say no'), 'insertText', 3);
  return mirror;
}

describe('plain draft history across native editor lifetimes', () => {
  it('leaves the current editor native, restores a selected replacement and isolates redo by chat', () => {
    const mirror = replaced();
    mirror.observe(sibling, 2, pos('other'), pos('other!'), 'insertText', 5);
    expect(mirror.restore(owner, 1, 'say no', false)).toBeUndefined();
    expect(mirror.restore(owner, 3, 'say no', false)).toEqual(pos('say yes', 4, 7, 'backward'));
    expect(mirror.restore(sibling, 4, 'other!', false)).toEqual(pos('other'));
    expect(mirror.restore(owner, 5, 'say yes', true)).toEqual(pos('say no'));
    expect(mirror.restore(owner, 5, 'say no', false)?.text).toBe('say yes');
    mirror.observe(owner, 5, pos('say yes', 4, 7), pos('say later'), 'insertText', 8);
    expect(mirror.restore(owner, 6, 'say later', true)).toBeUndefined();
    expect(mirror.restore(owner, 6, 'say later', false)?.text).toBe('say yes');
    expect(mirror.restore(sibling, 7, 'other', true)).toEqual(pos('other!'));
  });

  it('keeps partial native typing boundaries and follows an uninterrupted native edit after a switch', () => {
    const mirror = replaced();
    mirror.observe(owner, 1, pos('say no'), pos('say n'), 'historyUndo', 4);
    expect(mirror.restore(owner, 1, 'say n', true)).toBeUndefined();
    expect(mirror.restore(owner, 2, 'say n', true)).toEqual(pos('say no'));
    mirror.observe(owner, 2, pos('say no'), pos('say now'), 'insertText', 5);
    expect(mirror.restore(owner, 2, 'say now', false)).toBeUndefined();
    mirror.observe(owner, 2, pos('say now'), pos('say no'), 'historyUndo', 6);
    expect(mirror.restore(owner, 2, 'say no', false)).toEqual(pos('say n'));
    expect(mirror.restore(owner, 2, 'say n', true)).toEqual(pos('say no'));
    expect(mirror.restore(owner, 2, 'say no', true)).toEqual(pos('say now'));
    mirror.observe(owner, 2, pos('say now'), pos('foreign'), 'historyUndo', 7);
    expect(mirror.restore(owner, 3, 'foreign', true)).toBeUndefined();
  });

  it('keeps a first-word redo only in its live editor and drops intentional clears', () => {
    const mirror = new ComposerUndo();
    mirror.observe(owner, 1, pos(''), pos('word'), 'insertText', 2);
    expect(mirror.restore(owner, 2, 'word', false)).toEqual(pos(''));
    expect(mirror.restore(owner, 2, '', true)).toEqual(pos('word'));
    expect(mirror.restore(owner, 2, 'word', false)).toEqual(pos(''));
    expect(mirror.restore(owner, 3, '', true)).toBeUndefined();
    expect(mirror.restore(owner, 2, '', true)).toBeUndefined();
    mirror.observe(owner, 3, pos(''), pos('word'), 'insertText', 3);
    mirror.observe(owner, 3, pos('word'), pos(''), 'deleteContentBackward', 4);
    expect(mirror.restore(owner, 4, '', false)).toBeUndefined();
  });

  it.each([
    { workspace: '/another' }, { tab: 'copy' }, { created: 10 }, { agent: 'review' }, { model: 'different' },
    { mode: 'plan' }, { access: 'accept' }, { effort: 'high' },
  ])('retires the original history on an ownership mismatch %j, even after returning', change => {
    const mirror = replaced();
    expect(mirror.restore({ ...owner, ...change }, 2, 'say no', false)).toBeUndefined();
    expect(mirror.restore(owner, 3, 'say no', false)).toBeUndefined();
  });

  it('retires on mutation, closure, stale identities or explicit clearing', () => {
    for (const discard of [
      (m: ComposerUndo) => m.restore(owner, 2, 'not my draft', false),
      (m: ComposerUndo) => m.retain(o => o.chat !== owner.chat),
      (m: ComposerUndo) => m.clear(),
      (m: ComposerUndo) => m.forget(owner.chat),
    ]) {
      const mirror = replaced();
      discard(mirror);
      expect(mirror.restore(owner, 3, 'say no', false)).toBeUndefined();
    }
  });

  it.each([
    ['insertText', '/secret X'], ['insertText', 'see @file'], ['insertText', '  !echo'],
    ['insertText', 'password: value'], ['insertText', 'sk-example'], ['insertText', 'API KEY'],
    ['insertCompositionText', '字'], ['insertFromPaste', 'ordinary'], ['insertFromDrop', 'ordinary'],
    ['insertText', 'note\u200b'], ['unknown', 'ordinary'],
  ])('does not mirror commands, credentials or ambiguous %s edits %s', (type, text) => {
    const mirror = replaced();
    mirror.observe(owner, 1, pos('say no'), pos(text), type, 4);
    expect(mirror.restore(owner, 2, text, false)).toBeUndefined();
    expect(mirror.restore(owner, 3, 'say no', false)).toBeUndefined();
    mirror.observe(owner, 3, pos(text), pos('safe'), type, 5);
    expect(mirror.restore(owner, 4, 'safe', false)).toBeUndefined();
  });

  it('shares a hard 64 KiB budget between undo, redo and sibling chats, including multibyte text', () => {
    const before = '日'.repeat(5600), after = before + '.';
    const mirror = new ComposerUndo();
    mirror.observe(owner, 1, pos(before), pos(after), 'insertText', 0);
    expect(mirror.restore(owner, 2, after, false)?.text).toBe(before);
    mirror.observe(sibling, 3, pos(before), pos(after), 'insertText', 1);
    expect(mirror.restore(owner, 4, before, true)).toBeUndefined();
    expect(mirror.restore(sibling, 5, after, false)?.text).toBe(before);
    const tooLong = '字'.repeat(11000);
    mirror.observe(owner, 6, pos(tooLong), pos(tooLong + '.'), 'insertText', 1);
    expect(mirror.restore(owner, 7, tooLong + '.', false)).toBeUndefined();
  });

  it('retains up to 32 steps across both directions and fails closed on invalid selection or native replacement', () => {
    const mirror = new ComposerUndo();
    const line = (n: number) => 'item' + '\n'.repeat(n);
    for (let i = 0; i < 40; i++) mirror.observe(owner, 1, pos(line(i)), pos(line(i + 1)), 'insertLineBreak', i);
    for (let i = 40; i > 8; i--) expect(mirror.restore(owner, 2, line(i), false)?.text).toBe(line(i - 1));
    expect(mirror.restore(owner, 3, line(8), false)).toBeUndefined();
    for (let i = 8; i < 40; i++) expect(mirror.restore(owner, 4, line(i), true)?.text).toBe(line(i + 1));
    mirror.observe(owner, 4, pos(line(40), -1), pos('other'), 'insertText', 1);
    expect(mirror.restore(owner, 5, 'other', false)).toBeUndefined();
  });
});

it('checks whether another editor can undo or redo without consuming or retiring any step', () => {
  const mirror = replaced();
  expect(mirror.available(owner, 1, 'say no', false)).toBe(false);
  expect(mirror.available(owner, 2, 'say no', false)).toBe(true);
  expect(mirror.available(owner, 2, 'say no', true)).toBe(false);
  expect(mirror.available({ ...owner, tab: 'changed' }, 2, 'say no', false)).toBe(false);
  expect(mirror.available(owner, 2, 'changed', false)).toBe(false);
  expect(mirror.restore(owner, 2, 'say no', false)).toEqual(pos('say yes', 4, 7, 'backward'));
  expect(mirror.available(owner, 2, 'say yes', false)).toBe(false);
  expect(mirror.available(owner, 2, 'say yes', true)).toBe(true);
  expect(mirror.restore(owner, 2, 'say yes', true)).toEqual(pos('say no'));
});

it('groups isolated plain insertions while keeping the exact replaced range for undo and redo', () => {
  const history = new AttachmentHistory();
  const files: [] = [];
  history.recordTyping(pos('left keep', 5, 9, 'backward'), pos('left a'), files, 'insertText', 1);
  history.recordTyping(pos('left a'), pos('left ab'), files, 'insertText', 2);
  history.recordTyping(pos('left ab'), pos('left ab cd'), files, 'insertText', 3);
  expect(history.available('left ab cd', files, false)).toBe(true);
  expect(history.available('left ab cd', [], false)).toBe(false);
  const top = history.replay('left ab cd', files, false)!;
  expect(top.text).toBe('left ab');
  const first = history.replay(top.text, top.files, false)!;
  expect(first).toEqual({ text: 'left keep', files, selection: { start: 5, end: 9, direction: 'backward' } });
  expect(history.available(first.text, first.files, false)).toBe(false);
  const retyped = history.replay(first.text, first.files, true)!;
  expect(retyped.text).toBe('left ab');
  history.recordTyping(pos(retyped.text), pos('left ab!'), retyped.files, 'insertText', 4);
  expect(history.available('left ab!', retyped.files, true)).toBe(false);
  expect(history.replay('left ab!', retyped.files, false)?.text).toBe('left ab');
});

it('retires mixed-editor typing on sensitive changes, unsupported replacements and draft clears', () => {
  for (const [after, type] of [['/connect', 'insertText'], ['credential=secret', 'insertText'],
    ['@file', 'insertText'], ['a'.repeat(33000), 'insertText'], [' ', 'insertFromDrop'], ['', 'deleteContentBackward']]) {
    const history = new AttachmentHistory();
    const files: [] = [];
    history.recordTyping(pos(''), pos('typing'), files, 'insertText', 1);
    expect(history.available('typing', files, false)).toBe(true);
    history.recordTyping(pos('typing'), pos(after), files, type, 2);
    expect(history.available('typing', files, false)).toBe(false);
    expect(history.available(after, files, false)).toBe(false);
    expect(history.available(after, files, true)).toBe(false);
  }
});
