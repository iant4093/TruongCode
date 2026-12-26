import { describe, expect, it } from 'vitest';
import { commentCompletions, commentFileQuery, typedCommentToken } from '../lib/commentFiles';

const insert = (data: string) => ({ data, inputType: 'insertText', isComposing: false });
const backspace = { data: null, inputType: 'deleteContentBackward', isComposing: false };
const workspace = '/project';
const file = (path: string) => {
  const i = path.lastIndexOf('/');
  return { path, name: path.slice(i + 1), dir: i < 0 ? '' : path.slice(0, i) };
};
const at = { start: 2, end: 3, query: '' };
const typed = { start: 2, end: 4, query: '雪' };

describe('authored comment mentions', () => {
  it('tracks only a freshly typed, contiguous token while preserving surrounding prose', () => {
    expect(typedCommentToken(null, 'a  end', 'a @ end', 3, insert('@'))).toEqual(at);
    expect(typedCommentToken(at, 'a @ end', 'a @雪 end', 4, insert('雪'))).toEqual(typed);
    expect(typedCommentToken(typed, 'a @雪 end', 'a @ end', 3, backspace)).toEqual(at);
    expect(typedCommentToken(typed, 'a @雪', 'a @雪🍁', 6, insert('🍁'))).toEqual({ ...typed, end: 6, query: '雪🍁' });
    expect(commentFileQuery(workspace, at)).toBeNull();
    expect(commentFileQuery(workspace, typed)).toBe('雪');
  });

  it('does not arm a restored token, paste, email, IME, history replay or a range split in the middle', () => {
    expect(typedCommentToken(null, 'a @', 'a @雪', 4, insert('雪'))).toBeNull();
    expect(typedCommentToken(null, 'a ', 'a @雪', 4, insert('@雪'))).toBeNull();
    expect(typedCommentToken(null, 'it', 'it@', 3, insert('@'))).toBeNull();
    expect(typedCommentToken(at, 'a @', 'a @雪', 4, { ...insert('雪'), isComposing: true })).toBeNull();
    expect(typedCommentToken(at, 'a @x', 'a @雪x', 4, insert('雪'))).toBeNull();
    expect(typedCommentToken(at, 'a @', 'b @雪', 4, insert('雪'))).toBeNull();
    for (const inputType of ['insertFromDrop', 'insertFromPaste', 'historyRedo', 'insertCompositionText']) {
      expect(typedCommentToken(at, 'a @', 'a @雪', 4, { ...insert('雪'), inputType })).toBeNull();
    }
    for (const query of ['../secret', '.env', 'sk-secret', 'session:abcd', 'https://example.com', 'src#L4']) {
      expect(commentFileQuery(workspace, { ...typed, query })).toBeNull();
    }
  });

  it('bounds, validates and deduplicates literal paths using the same workspace rules as the prompt', () => {
    const rows = [
      ...['src/a b.ts', '../file.rs', 'src/a b.ts', '/outside', 'bad\u202ename', 'src/雪.ts'].map(file),
      { ...file('src/name.rs'), dir: 'other' },
    ];
    expect(commentCompletions(workspace, rows, 'a @雪', typed, 100)).toEqual(['src/a b.ts', 'src/雪.ts']);
    expect(commentCompletions(workspace, rows, 'a @雪', typed, 4)).toEqual([]);
    expect(commentCompletions(workspace, Array.from({ length: 15 }, (_, i) => file(i + '.rs')),
      'a @雪', typed, 100)).toHaveLength(10);
    expect(commentCompletions(workspace, Array.from({ length: 51 }, (_, i) => file(i + '.rs')),
      'a @雪', typed, 100)).toEqual([]);
  });
});
