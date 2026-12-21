import { expect, it } from 'vitest';
import { oversizedPrompt, promptChunks, promptPreview } from '../lib/promptLayout';
import { tokenizeSessionMentions } from '../lib/sessionMentions';

it('keeps regular text in full and bounds a folded prefix by line and UTF-16 length', () => {
  const regular = 'x'.repeat(16_384);
  expect(oversizedPrompt(regular)).toBe(false);
  expect(promptPreview(regular)).toBe(regular);
  expect(promptChunks(regular)).toBeNull();
  const first = Array.from({ length: 12 }, (_, i) => 'item ' + i).join('\r\n');
  expect(promptPreview(first + '\r\n' + regular)).toBe(first);
  const head = 'a'.repeat(4095);
  expect(promptPreview(head + '🌿' + regular)).toBe(head);
  expect(promptPreview(head + '\r\n' + regular)).toBe(head);
  expect(promptChunks(regular + regular)).toBeNull();
});

it('never manufactures a session link by cutting the end off an invalid reference', () => {
  const token = '@session:01234567-89ab-cdef-0123-456789abcdef';
  const prefix = ' '.repeat(4096 - token.length);
  const text = prefix + token + '/suffix ' + 'x'.repeat(20_000);
  expect(tokenizeSessionMentions(text).map((part) => part.kind)).toEqual(['text']);
  expect(tokenizeSessionMentions(promptPreview(text)).map((part) => part.kind)).toEqual(['text']);
  expect(promptChunks(text)).toBeNull();
  const linked = prefix + token + ' ' + 'x'.repeat(20_000);
  expect(tokenizeSessionMentions(linked).some((part) => part.kind === 'session')).toBe(true);
});

it('preserves every line ending and never inserts breaks in a soft-wrapped paragraph', () => {
  for (const text of [
    '🌿\r\n\nLine\rLast\n'.repeat(1500),
    'text\n'.repeat(12_345) + 'x'.repeat(17_001) + '\nend',
    '\n'.repeat(200_000),
  ]) {
    const chunks = promptChunks(text)!;
    expect(chunks.length).toBeGreaterThan(1);
    expect(chunks.length).toBeLessThanOrEqual(512);
    expect(chunks.map((part) => part.text).join('')).toBe(text);
    let offset = 0;
    for (const chunk of chunks) {
      expect(chunk.offset).toBe(offset);
      expect(chunk.lines).toBeGreaterThan(0);
      offset += chunk.text.length;
      if (offset < text.length) {
        expect(chunk.text).toMatch(/[\r\n]$/);
        expect(text.slice(offset - 1, offset + 1)).not.toBe('\r\n');
      }
    }
  }
});
