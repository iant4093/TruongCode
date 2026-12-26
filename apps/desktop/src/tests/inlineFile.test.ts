// @vitest-environment jsdom
import { expect, it } from 'vitest';
import { inlineFile } from '../lib/inlineFile';
import { replyFolder } from '../lib/fileNavigation';
import { renderMarkdown } from '../lib/markdown';

it.each(['/work/demo', 'C:/work/demo', '//server/team/demo'])('accepts only literal, bounded directory references in %s', workspace => {
  expect(replyFolder('./src/名前/', workspace, true)).toBe('src/名前');
  expect(replyFolder('my%20notes/Été/', workspace)).toBe('my notes/Été');
  expect(replyFolder('my%20notes/Été/', workspace, true)).toBeNull();
  expect(replyFolder('cd src/', workspace, true)).toBeNull();
  for (const path of [
    'src', 'src//', '/', './', '././src/', '../src/', 'src/../', 'src/.cache/', 'dir/COM3/',
    workspace + '/src/', 'C:/work/demo/src/', '\\\\server\\demo/', '//server/demo/', '~/src/',
    'file:///work/demo/src/', 'https://host/src/', 'src?next=foo/', 'src#title/', 'src:11/',
    'src%2fdir/', 'x%5Cdir/', 'x/%2e%2E/', '%252f/', 'x/%00/', 'x%FE/', 'x%\ud800/',
    'node_modules/lib/', 'x/.env/', 'x/auth.json/', 'src/\u200d/', 'dir\u2066/', 'src/-flag/',
    'src /', ' a/', 'a/'.repeat(132), 'x'.repeat(512) + '/',
  ]) expect(replyFolder(path, workspace), path).toBeNull();
});

it('shares the inline focus budget and keeps unbound labels, fences, nested links and markup inert', () => {
  const workspace = '/work/demo';
  const source = ['`src/` [folder](docs/) [`lib/`](README.md)', '~~~rs\nsrc/\n~~~',
    '<code data-reply-folder="untrusted">spoof</code>'].join('\n\n');
  const host = document.createElement('article');
  host.innerHTML = renderMarkdown(source, { workspace });
  expect(host.querySelector('[data-reply-folder]')).toBeNull();
  host.innerHTML = renderMarkdown(source, { workspace, replyFolders: true });
  expect([...host.querySelectorAll('[data-reply-folder]')].map(el => el.textContent)).toEqual(['src/', 'folder']);
  expect(host.querySelector('a, button button, button code[data-inline-file]')).toBeNull();
  host.innerHTML = renderMarkdown(' [docs](docs/) `src/` '.repeat(100), { workspace, replyFolders: true });
  expect(host.querySelectorAll('[data-reply-folder]')).toHaveLength(128);
  expect(host.textContent?.match(/src\//g)).toHaveLength(100);
});

it.each([
  ['src/lib.rs', 'src/lib.rs'],
  ['README', 'README'],
  ['.github/workflows/ci.yml', '.github/workflows/ci.yml'],
  ['Cargo.lock', 'Cargo.lock'],
  ['app/(work)/[id]/page.tsx', 'app/(work)/[id]/page.tsx'],
  ['docs/Hello world.md', 'docs/Hello world.md'],
  ['/work/demo/テスト.ts', 'テスト.ts'],
])('recognizes literal file %s without any lookup', (input, path) => {
  expect(inlineFile(input, '/work/demo')).toEqual({ kind: 'file', path });
});
it('supports Windows workspaces and point and range spellings', () => {
  expect(inlineFile('d:\\My App\\src\\thing.CS:23:5', 'D:/My App')).toEqual({
    kind: 'file', path: 'src/thing.CS', line: 23, column: 5,
  });
  expect(inlineFile('README.md#L8-L11', '/work')).toEqual({
    kind: 'file', path: 'README.md', line: 8, endLine: 11,
  });
});

it.each([
  'console.log', 'process.env', 'tools.search', 'foo.bar()', 'obj?.call()', 'foo()/x.ts', 'a[0]/b.ts',
  '.env', '.env.production', '.ssh/id_rsa', 'secrets/key.pem', '.git/config', 'src/.env', 'src/.secret.json',
  'a + b', 'foo.py && rm', 'cat src/main.rs', '$HOME/src/foo.rs', '~/notes.md', 'https://github.com/file.rs',
  'javascript:foo.ts', '/work/demo-2/secret.json', '//share/x.ts', '../x.rs', 'src/../x.rs', 'D:main.rs',
  'a%2fb.ts', 'NUL.rs', 'src/COM1.txt', 'src/notes.md#heading', 'foo.ts:0', 'foo.ts:8-4',
  'bad\nfile.js', 'example.txt\u202e', 'node_modules/.bin/file.js', 'foo<b>.ts', 'file.ts:1:0',
])('leaves expressions, unsafe or ambiguous spellings inert: %s', (value) => {
  expect(inlineFile(value, '/work/demo')).toBeNull();
});

it('bounds the focusable set without losing any text in a long reply', () => {
  const spans = Array.from({ length: 1500 }, (_, i) => 'src/file-' + i + '.ts');
  const tick = String.fromCharCode(96);
  const html = renderMarkdown(spans.map((s) => tick + s + tick).join(' '), { workspace: '/work/demo' });
  const host = document.createElement('div');
  host.innerHTML = html;
  expect(host.querySelectorAll('[data-inline-file]')).toHaveLength(128);
  expect(host.querySelectorAll('code')).toHaveLength(spans.length);
  expect(host.textContent?.trim()).toBe(spans.join(' '));
});
