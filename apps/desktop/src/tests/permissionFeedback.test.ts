import { expect, it } from 'vitest';
import { permissionFeedback, visibleFeedbackRequest } from '../lib/permissionFeedback';
import { MESSAGE_ID, SESSION_ID } from './fixtures';

it('measures the single line before trimming and rejects malformed code points without clipping', () => {
  const full = '🌲'.repeat(128);
  expect(permissionFeedback(full)).toEqual({ text: full, bytes: 512, error: '' });
  expect(permissionFeedback(full + ' ')).toMatchObject({ text: '', bytes: 513 });
  expect(permissionFeedback('é'.repeat(257))).toMatchObject({ text: '', bytes: 514 });
  expect(permissionFeedback('   \u2002')).toMatchObject({ text: '' });
  expect(permissionFeedback('  修改 "⛰️"   ')).toMatchObject({ text: '修改 "⛰️"' });
  for (const range of [[0, 31], [127, 159], [0xad], [0x61c], [0x180e], [0x200b, 0x200f], [0x2028, 0x202e],
    [0x2060, 0x206f], [0xfeff], [0xfff9, 0xfffb], [0xe0000, 0xe007f], [0xd800], [0xdfff]]) {
    for (let code = range[0]; code <= (range[1] ?? range[0]); code++) {
      const result = permissionFeedback('try' + String.fromCodePoint(code) + 'again');
      expect(result.text).toBe('');
      expect(result.error).toContain('one line');
    }
  }
});

it('checks the shape of the two identities and excludes hidden requests before a capability read', () => {
  const request = { id: MESSAGE_ID, session_id: SESSION_ID, action: 'edit' as const, target: 'src/main.rs' };
  expect(visibleFeedbackRequest(request)).toBe(true);
  for (const target of ['  ', '•••', '***', '<hidden>', '[REDACTED]', '\u2066\u200b', '***\u2066']) {
    expect(visibleFeedbackRequest({ ...request, target })).toBe(false);
  }
  for (const id of ['', 'bad', ' ' + SESSION_ID, MESSAGE_ID + SESSION_ID, '00000000-0000-0000-0000-000000000000']) {
    expect(visibleFeedbackRequest({ ...request, id })).toBe(false);
    expect(visibleFeedbackRequest({ ...request, session_id: id })).toBe(false);
  }
});
