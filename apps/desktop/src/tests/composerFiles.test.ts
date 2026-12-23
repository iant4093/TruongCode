import { expect, it } from 'vitest';
import { composerFileQuery, composerFileRows, composerSample } from '../lib/composerFiles';
import { SESSION_ID } from './fixtures';

function entry(path: string) {
  const name = path.split('/').pop()!;
  return { path, name, dir: path.slice(0, -name.length - 1) };
}

it.each(['/work/demo', 'C:/work/demo', '//fileserver/chat/demo'])('bounds local @ queries and keeps private tokens out of IPC (%s)', workspace => {
  for (const text of ['RareNeedle', 'src/main.rs', 'src/', '名前/Été.ts', 'a-b/c++']) {
    expect(composerFileQuery(workspace, text)).toBe(text);
  }
  expect(composerFileQuery(workspace, 'src\\main.rs')).toBe('src/main.rs');
  for (const text of [
    '', 'folder with spaces', 'session:' + SESSION_ID, SESSION_ID, 'skill:summary',
    'user@example.com', '/etc', 'C:\\data', '\\\\server\\share', '../outside', 'src/../config',
    'file://host', 'https://example.test', '.env', 'src/.hidden', 'dir//file', 'dir/./file',
    'secret', 'sk-example-only', 'ghp_fake', 'api_key-', 'project/credentials.json',
    'private.pem', 'id_rsa', 'AUTH.json', 'aux.txt', 'A\u202eb', 'a\u200bb', 'a\nb', '\ud800',
    'a'.repeat(513), 'a/'.repeat(129) + 'b',
  ]) expect(composerFileQuery(workspace, text), text).toBeNull();
});

it('retains distinct visible spellings and drops mismatched, hidden, outside and malformed entries', () => {
  const files = ['docs/Á one.ts', 'docs/A.ts', 'docs/a.ts'];
  const hidden = ['/root', 'dir/../../file', 'net\\file', '.git/config', 'node_modules/a',
    'x\u202e.md', 'secret.env', 'auth.toml', 'NUL.txt', 'file:foo', 'odd.', 'a/.private.ts'];
  const list = [...files, files[0], ...hidden];
  expect(composerSample('D:/work', list)).toEqual(files);
  expect(composerFileRows('D:/work', [
    ...list.map(entry), { ...entry('delayed.ts'), name: 'spoof.ts' }, { ...entry('misplaced.ts'), dir: 'other' },
  ])).toEqual({ paths: files, partial: true });
  expect(composerFileRows('/work', files.map(entry))).toEqual({ paths: files, partial: false });
  expect(composerFileRows('/work', Array.from({ length: 51 }, () => entry('x')))).toBeNull();
});
