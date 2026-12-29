import { describe, expect, it } from 'vitest';
import {
  appendAttachmentMarks, attachmentChoices, attachmentPrompt, changedRange, insertAttachmentMention,
  matchingAttachments, moveAttachmentMarks, removeAttachmentMentions,
} from '../lib/attachmentMentions';
import { attachmentInputs, type PendingAttachment } from '../lib/attachments';
import { composePromptWithQuotes } from '../lib/messageQuotes';

function image(id: string, name = 'view.png'): PendingAttachment {
  return { id, name, media_type: 'image/png', data: 'only-on-wire', size: 3, previewUrl: 'local' };
}
const pdf: PendingAttachment = {
  id: 'b', name: 'Spec notes.pdf', media_type: 'application/pdf', size: 11, data: 'pdf-on-wire',
};
const files = [image('a'), pdf, image('c')];
const end = (value: string) => ({ start: value.length, end: value.length });

describe('staged media mentions', () => {
  it('reserves natural names and keeps linked labels stable through removal and reordering', () => {
    const staged = [...files, image('d', 'view-2.png'), image('e', 'VIEW.png')];
    const labels = attachmentChoices(staged);
    expect(labels.map((choice) => choice.label)).toEqual([
      'view.png', 'Spec-notes.pdf', 'view-3.png', 'view-2.png', 'VIEW-4.png',
    ]);
    expect(matchingAttachments(labels, 'VIEW-3').map((item) => item.attachment.id)).toEqual(['c']);
    expect(matchingAttachments(labels, 'pdf')).toEqual([labels[1]]);
    const linked = insertAttachmentMention('', staged, 'c', end(''))!;
    const reordered = [image('x', 'VIEW-3.png'), linked.attachments[2]];
    expect(attachmentChoices(reordered).map((item) => item.label)).toEqual(['VIEW-3-2.png', 'view-3.png']);
    expect(attachmentPrompt(linked.value, reordered)).toBe('@view-3.png [attachment 2 of 2, image] ');
  });

  it('uses bounded, inert labels without exposing paths, syntax or invisible controls', () => {
    const choices = attachmentChoices([
      image('a', 'C:\\temp\\📸 @session:evil\nname.png'),
      image('b', '/home/user/résumé\u202E.slash/image.png'),
      image('c', '../résumé\u202E 2027.png'),
      image('d', '.'),
      image('e', '𐌰'.repeat(100) + '.png'),
    ]);
    expect(choices.map(({ label }) => label).slice(0, 4)).toEqual([
      'session-evil-name.png', 'image.png', 'résumé-2027.png', 'image-2.png',
    ]);
    expect(Array.from(choices[4].label).length).toBeLessThanOrEqual(96);
    expect(choices[4].label.endsWith('.png')).toBe(true);
  });

  it.each([
    ['abc@vnext', 3, 5, 'abc @view.png next', 14],
    ['@v  after', 0, 2, '@view.png  after', 10],
    ['@v\tafter', 0, 2, '@view.png\tafter', 10],
    ['@v\nafter', 0, 2, '@view.png\nafter', 9],
    ['x old y', 2, 5, 'x @view.png y', 12],
    ['🧩', 2, 2, '🧩 @view.png ', 13],
  ] as const)('inserts at the exact UTF-16 selection in %j', (draft, start, stop, expected, caret) => {
    const added = insertAttachmentMention(draft, files, 'a', { start, end: stop })!;
    expect(added.value).toBe(expected);
    expect(added.selection).toEqual({ start: caret, end: caret });
    expect(draft.slice(0, start) + added.text + draft.slice(stop)).toBe(expected);
    expect(insertAttachmentMention(draft, files, 'missing', { start, end: stop })).toBeNull();
  });

  it('removes every intact linked occurrence and only one following space in one edit', () => {
    const part = 'see @view.png\n';
    const first = insertAttachmentMention(part, files, 'a', end(part))!;
    const middle = insertAttachmentMention(first.value, first.attachments, 'b', end(first.value))!;
    const last = insertAttachmentMention(middle.value, middle.attachments, 'a', end(middle.value))!;
    const value = last.value + ' tail @view.png\n';
    const edit = removeAttachmentMentions(value, last.attachments, 'a', {
      start: part.length + 2, end: value.length,
    })!;
    expect(edit.value).toBe('see @view.png\n@Spec-notes.pdf  tail @view.png\n');
    expect(edit.selection).toEqual({ start: part.length, end: edit.value.length });
    expect(value.slice(0, edit.replace.start) + edit.text + value.slice(edit.replace.end)).toBe(edit.value);
    expect(attachmentPrompt(edit.value, edit.attachments)).toBe(
      'see @view.png\n@Spec-notes.pdf [attachment 1 of 2, PDF]  tail @view.png\n',
    );
    expect(attachmentPrompt(value, [...edit.attachments, image('a2')])).not.toContain('[attachment 3');
  });

  it('tracks the correct one of two identical tokens and demotes changed spans permanently', () => {
    const result = insertAttachmentMention('', files, 'a', end(''))!;
    const token = result.value;
    const before = token + token;
    for (const [start, expected] of [[0, 10], [10, 0]]) {
      const hint = { start, end: start };
      const range = changedRange(token, before, hint, start + token.length);
      const moved = moveAttachmentMarks(result.attachments, token, before, range);
      expect(moved[0].mentions?.[0].start).toBe(expected);
      expect(removeAttachmentMentions(before, moved, 'a', end(before))!.value).toBe(token);
    }
    const altered = token.replace('view', 'new');
    const afterEdit = moveAttachmentMarks(result.attachments, token, altered, changedRange(token, altered));
    expect(afterEdit[0].mentions).toBeUndefined();
    expect(attachmentPrompt(token, afterEdit)).toBe(token);
    for (const next of ['@view.png.bak ', 'path/@view.png ', 'manual-@view.png ']) {
      expect(moveAttachmentMarks(result.attachments, token, next, changedRange(token, next))[0].mentions)
        .toBeUndefined();
    }
    const ambiguous = moveAttachmentMarks(result.attachments, token, before, changedRange(token, before));
    expect(ambiguous[0].mentions).toBeUndefined();
  });

  it('numbers only inserted spans in mixed upload order, keeps quotes and commands separate and excludes bytes', () => {
    const original = '@view-2.png and @';
    const linked = insertAttachmentMention(original, files, 'c', { start: original.length - 1, end: original.length })!;
    const annotated = attachmentPrompt(linked.value, linked.attachments);
    expect(annotated).toBe('@view-2.png and @view-2.png [attachment 3 of 3, image] ');
    expect(attachmentPrompt(linked.value, files)).toBe(linked.value);
    const combined = composePromptWithQuotes(annotated, [{
      id: 'q', turnId: 't', messageId: null, role: 'assistant', text: '@view-2.png from a quote',
    }]);
    expect(combined).toContain('> [Assistant] @view-2.png from a quote');
    expect(combined.endsWith(annotated)).toBe(true);
    expect(attachmentPrompt(linked.value, linked.attachments, 'Rendered command'))
      .toBe('Rendered command\n\nAttachment references\n@view-2.png [attachment 3 of 3, image]');
    expect(attachmentInputs(linked.attachments)).toEqual(attachmentInputs(files));
  });
});

it('keeps only the original attachment spans when appending after UTF-16 text', () => {
  const staged = [image('one', '解𐌰.png'), pdf];
  const start = '🍋 ';
  const first = insertAttachmentMention(start, staged, 'one', end(start))!;
  const held = insertAttachmentMention(first.value, first.attachments, 'b', end(first.value))!;
  const prefix = '手順 🐕 @解𐌰.png @Spec-notes.pdf\n\n';
  const draft = prefix + held.value;
  const files = appendAttachmentMarks(held.attachments, held.value, draft)!;
  const tag = files[0].mentions![0];
  expect(tag.start).toBe(prefix.length + start.length);
  expect(held.attachments[0].mentions![0].start).toBe(start.length);
  const bytes = new TextEncoder();
  expect(bytes.encode(draft.slice(0, tag.start))).toEqual(bytes.encode(prefix + start));
  expect(attachmentPrompt(draft, files)).toBe(prefix +
    '🍋 @解𐌰.png [attachment 1 of 2, image] @Spec-notes.pdf [attachment 2 of 2, PDF] ');
  const removed = removeAttachmentMentions(draft, files, 'one', end(draft))!;
  expect(attachmentPrompt(removed.value, removed.attachments))
    .toBe(prefix + '🍋 @Spec-notes.pdf [attachment 1 of 1, PDF] ');
});

it('rejects the whole append on missing, ambiguous, fractional or stale attachment offsets', () => {
  const source = '🦋 @view.png @view.png';
  const value = 'draft\n\n' + source;
  const marked = (id: string, ...starts: number[]) => ({
    ...image(id), mentions: starts.map(start => ({ start, label: 'view.png' })),
  });
  for (const files of [
    [marked('a', 2)], [marked('a', 3.2)], [marked('a', 5)], [marked('a', 13, 3)],
    [marked('a', 3, 3)], [marked('a', 3), marked('b', 3)], [marked('c', 3, 9999)],
  ]) expect(appendAttachmentMarks(files, source, value)).toBeUndefined();
  expect(appendAttachmentMarks([marked('a', 3)], source, source)).toBeUndefined();
  expect(appendAttachmentMarks([marked('a', 3)], '', value)).toBeUndefined();
  expect(appendAttachmentMarks([pdf], '', value)).toEqual([pdf]);
});
