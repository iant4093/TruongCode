import { expect, it } from 'vitest';
import { visibleWorkspacePath } from '../lib/visiblePath';

it('can label a reviewed document or media file without turning it into source code', () => {
  for (const path of ['drafts/年度 计划.PDF', 'table.xlsx', 'report.docx', 'a/b/clip.mov']) {
    expect(visibleWorkspacePath('C:/Work', path)).toBe(true);
    expect(visibleWorkspacePath('/project', path)).toBe(true);
  }
});

it('rejects hidden, protected, visually ambiguous or unbounded payload paths as a unit', () => {
  for (const path of ['.env', 'auth.json', 'x/SECRET.key', 'x/.git/config', 'a/work.PEM', 'LPT1.dev', 'x\\file',
    ' x.txt', 'x/y /z.pdf', 'd/.hidden', 'x/..', '/outside', 'C:/Work/inside', 'file:ads', 'a//b', 'r\u202e.pdf',
    'x/\u2028.pdf', 'x/\uFFFD', 'x'.repeat(4097), '文'.repeat(1366), 'x/'.repeat(128) + 'x']) {
    expect(visibleWorkspacePath('C:/Work', path), path).toBe(false);
    expect(visibleWorkspacePath('/project', path), path).toBe(false);
  }
});
