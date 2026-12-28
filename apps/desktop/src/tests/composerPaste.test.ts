import { describe, expect, it } from 'vitest';
import {
  copyLinkedText, inlineText, longDraft, pasteAsContext, pastedContext, pasteLinkedText, plainPasteError,
} from '../lib/composerPaste';
import { attachmentPrompt, insertAttachmentMention } from '../lib/attachmentMentions';
import { attachmentInputs, type PendingAttachment } from '../lib/attachments';
import { AttachmentHistory } from '../lib/attachmentHistory';
import { MAX_DRAFT_LENGTH } from '../lib/drafts';
import { MAX_CONTEXT_BYTES } from '../lib/localContext';

const end = (text: string) => ({ start: text.length, end: text.length });

it('checks literal clipboard bytes, resulting draft bytes and complete reversible text without truncating', () => {
  const half = MAX_CONTEXT_BYTES / 2;
  const exact = 'é'.repeat(half / 2);
  expect(plainPasteError('', end(''), exact)).toBeNull();
  expect(plainPasteError('', end(''), exact + 'a')).toContain('512 KiB');
  expect(plainPasteError('', end(''), '\r\n'.repeat(half / 2) + 'a')).toContain('512 KiB');
  expect(plainPasteError(exact, end(exact), exact)).toBeNull();
  expect(plainPasteError(exact + 'a', end(exact + 'a'), exact)).toContain('1 MiB');
  expect(plainPasteError(exact + 'a', { start: 0, end: 1 }, exact)).toBeNull();
  const huge = 'x'.repeat(half);
  expect(plainPasteError(huge, end(huge), huge)).toContain('undo');
  expect(plainPasteError(huge, { start: 0, end: huge.length }, huge)).toBeNull();
});
const make = (n: number) => () => 'local-' + n;
const transfer = () => {
  const data = new Map<string, string>();
  return {
    data,
    clipboard: {
      getData: (key: string) => data.get(key) ?? '',
      setData: (key: string, value: string) => data.set(key, value),
    } as unknown as DataTransfer,
  };
};

describe('large text paste', () => {
  it('counts UTF-8 bytes and real lines separately, respecting the exact replacement selection', () => {
    expect(longDraft('x'.repeat(16384))).toBeNull();
    expect(longDraft('🍏'.repeat(4096))).toBeNull();
    expect(longDraft('🍏'.repeat(4096) + 'x')).toEqual({ bytes: 16385, lines: 1 });
    expect(longDraft('a\n'.repeat(199))).toBeNull();
    expect(longDraft('a\n'.repeat(200))).toEqual({ bytes: 400, lines: 201 });
    const text = 'x'.repeat(MAX_DRAFT_LENGTH);
    expect(pasteAsContext('😀', { start: 0, end: 2 }, text)).toBe(false);
    expect(pasteAsContext('😀', end('😀'), text)).toBe(true);
    expect(inlineText('a\r\r\nb\rc')).toBe('a\n\nb\nc');
    expect(pasteAsContext('', end(''), 'a\r\n'.repeat(20000))).toBe(false);
    expect(pasteAsContext('', end(''), 'a\r\n'.repeat(26000))).toBe(true);
  });

  it('retains exact clipboard line endings only on the file body and omits local flags on send', () => {
    const text = 'A\r\nx\r🧩\t '.repeat(12000);
    const a = pastedContext([], text, make(1));
    const b = pastedContext(a.attachments, text, make(2));
    expect(b.errors).toEqual([]);
    expect(b.attachments.map((item) => item.name)).toEqual(['pasted-text-1.txt', 'pasted-text-2.txt']);
    expect(b.attachments[1]).toMatchObject({ pasted: true, data: text });
    expect(attachmentInputs(b.attachments)[1]).toEqual({ name: 'pasted-text-2.txt', media_type: 'text/plain', data: text });
  });

  it('rejects unsafe and over-budget bodies atomically including cumulative context bytes', () => {
    const exact = pastedContext([], 'é'.repeat(MAX_CONTEXT_BYTES / 2), make(1));
    expect(exact.errors).toEqual([]);
    for (const body of ['\u0000', 'abc\u0001def', 'k'.repeat(MAX_CONTEXT_BYTES + 1), ' ']) {
      const result = pastedContext([], body, make(2));
      expect(result.errors).toHaveLength(1);
      expect(result.attachments).toHaveLength(0);
    }
    const rejected = pastedContext(exact.attachments, 'x', make(2));
    expect(rejected.errors[0]).toContain('1 MiB');
    expect(rejected.attachments).toEqual(exact.attachments);
  });

  it('makes staging and inserting at a backward selection reversible without accepting a file swap', () => {
    const history = new AttachmentHistory();
    const initial = { text: 'a 👋 b', files: [], selection: { start: 2, end: 4, direction: 'backward' as const } };
    const clip = 'x'.repeat(384000);
    const files = pastedContext([], clip, make(1)).attachments;
    const staged = { ...initial, files };
    const inline = { text: 'a ' + clip + ' b', files: [] };
    history.record(initial, staged, 'paste');
    history.record(staged, inline, 'paste');
    const undo = history.replay(inline.text, inline.files, false)!;
    expect(undo).toEqual(staged);
    const removed = history.replay(undo.text, undo.files, false)!;
    expect(removed).toEqual(initial);
    const redone = history.replay(removed.text, removed.files, true)!;
    expect(redone).toEqual(staged);
    expect(history.replay(redone.text, redone.files, true)).toEqual(inline);
    history.record(staged, { ...staged, files: pastedContext([], 'different', make(1)).attachments }, 'paste');
    expect(history.hasCard(false)).toBe(false);
  });

  it('keeps repeated independent pastes within the existing in-memory context allowance', () => {
    const history = new AttachmentHistory();
    let empty = { text: 'note', files: [] as PendingAttachment[] };
    for (let i = 0; i < 3; i++) {
      const staged = { ...empty, files: pastedContext([], 'z'.repeat(600000), make(i)).attachments };
      history.record(empty, staged, 'paste');
      empty = { ...empty, files: [] };
      history.record(staged, empty, 'card');
    }
    const undo = history.replay(empty.text, empty.files, false)!;
    expect(undo.files[0].id).toBe('local-2');
    const before = history.replay(undo.text, undo.files, false)!;
    expect(before.files).toEqual([]);
    expect(history.replay(before.text, before.files, false)).toBeUndefined();
  });
});

describe('owned local mention copy', () => {
  const source = pastedContext([], 'only in memory', make(1)).attachments;
  const original = '👩‍💻\n';
  const edit = insertAttachmentMention(original, source, 'local-1', end(original))!;
  const all = { start: 0, end: edit.value.length };

  it('retains the matching live span with exact Unicode offsets, no paths or bodies in metadata', () => {
    const { data, clipboard } = transfer();
    const copy = copyLinkedText(edit.value, all, edit.attachments, clipboard)!;
    expect(data.get('text/plain')).toBe(edit.value);
    expect(data.size).toBe(2);
    expect([...data.values()].join('')).not.toContain('only in memory');
    const text = edit.value.replace('\n', '\r\n');
    const result = pasteLinkedText(copy, clipboard, text, '🙂 old', { start: 3, end: 6 }, edit.attachments)!;
    expect(result.value).toBe('🙂 ' + edit.value);
    expect(result.selection).toEqual(end(result.value));
    expect(attachmentPrompt(result.value, result.attachments)).toContain('@pasted-text-1.txt [local context 1 of 1, file]');
  });

  it('refuses partial tokens, forged or absent clipboard metadata, altered text and removed attachments', () => {
    const { clipboard } = transfer();
    expect(copyLinkedText(edit.value, { start: original.length + 1, end: all.end }, edit.attachments, clipboard)).toBeNull();
    const copy = copyLinkedText(edit.value, all, edit.attachments, clipboard)!;
    const paste = (from: DataTransfer | null, text: string, files = edit.attachments) =>
      pasteLinkedText(copy, from, text, '', end(''), files);
    expect(paste(null, edit.value)).toBeNull();
    expect(paste(transfer().clipboard, edit.value)).toBeNull();
    expect(paste(clipboard, edit.value.trim())).toBeNull();
    expect(paste(clipboard, edit.value, [])).toBeNull();
    const replacement = pastedContext([], source[0].data, make(2)).attachments;
    expect(paste(clipboard, edit.value, replacement)).toBeNull();
    const token = edit.value.trim().slice(original.length);
    const single = copyLinkedText(edit.value, { start: original.length, end: all.end - 1 }, edit.attachments, clipboard)!;
    expect(pasteLinkedText(single, clipboard, token, 'x', end('x'), edit.attachments)).toBeNull();
  });
});
