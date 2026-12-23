import { expect, it } from 'vitest';
import { markdownLinkTab, markdownLinkTip } from '../lib/markdownLinkTip';

const label = (href: string, workspace = '/work/repo') => markdownLinkTip(href, 'guide/README.md', workspace);

it('opts in to Tab only for usable, visible targets, including on Windows', () => {
  for (const workspace of ['C:\\work', '/work']) {
    const tab = (href: string) => markdownLinkTab(href, 'guide/README.md', workspace);
    for (const href of ['https://docs.example.org/manual', 'code/hello.ts#L2', '#section', '../main.rs#L11-L14']) {
      expect(tab(href), href).toBe(true);
    }
    for (const href of [
      'http://example.org/', 'https://example.org/a?token=x', 'https://user:pass@example.org/',
      'https://localhost/', 'https://docs.example.org/private/setting', 'https://docs.example.org/.private',
      '../.secret', 'keys/id_rsa', 'credentials.toml', 'src/token.txt', 'file.md?access=1',
      'mailto:a@b', '/home/other', '../../outside', '#password', '%2Eenv', 'path#L5-L2', 'file:///absolute',
    ]) expect(tab(href), href).toBe(false);
    expect(markdownLinkTab('file.md', 'guide/README.md')).toBe(false);
  }
});

it('describes the exact relative destination and coordinates without reading the filesystem', () => {
  for (const workspace of ['/work/repo', 'C:\\work\\repo', '\\\\server\\share\\repo']) {
    expect(label('./Intro%20page.md', workspace)).toBe('File · guide/Intro page.md');
    expect(label('../src/main.rs#L17-L21', workspace)).toBe('File · src/main.rs:17–21');
    expect(label('../src/main.rs#L17C3', workspace)).toBe('File · src/main.rs:17:3');
    expect(label('#L0', workspace)).toBe('File · guide/README.md:1');
    expect(label('#caf%C3%A9', workspace)).toBe('Section · #café');
    expect(label('Other.md?tag=ignored#Intro', workspace)).toBe('File · guide/Other.md#Intro');
  }
  expect(markdownLinkTip('../src/main.rs#L17', 'guide/README.md')).toBe('Workspace link');
});

it('shows just the canonical public host, never a URL path, account, fragment, query or private address', () => {
  expect(label('HTTPS://Docs.Example.ORG/r/private?token=value#account')).toBe('Website · docs.example.org');
  for (const href of [
    'https://user:private@example.org', 'https://127.0.0.1/', 'https://[::1]/',
    'https://example.org@other.org/', 'https://localhost/', 'https://machine.lan/',
    'https://foo.127.0.0.1.nip.io/', 'http://example.org', 'https://xn--foo.org',
    'https://private.example.org', 'https://sk-notreal123456.example.org',
    'https://long' + 'a'.repeat(32) + '.example.org/', 'mailto:someone@example.org',
  ]) expect(label(href)).toBe('External link');
});

it('uses a generic description for protected or ambiguous local labels and blocked targets', () => {
  for (const href of [
    '.hidden/Guide.md', 'id_rsa', '../key.pem', '../.env', '../node_modules/doc.md',
    '../credentials.json', '../secrets.toml', 'private/report.md', 'token-abcdef',
    'ghp_synthetic123456', 'sub/API-key.md', 'sub/' + 'e'.repeat(64), 'a%3Fprivate.md',
    'user%40example.org', 'doc%E2%80%AEtxt.md',
  ]) expect(label(href)).toBe('Workspace link');
  for (const href of [
    '/abs/path', '../../elsewhere', 'file:///private', 'javascript:noop', '//wrong.example.org',
    'path#L23-L7', 'C:\\outside', 'data:foo', '#', 'bad%0Aname',
  ]) expect(label(href)).toBe('Link unavailable');
  expect(label('#secret=example')).toBe('Section in this document');
  expect(label('other.md#session_id')).toBe('File · guide/other.md');
  expect(label('https://example.org/' + 'x'.repeat(4096))).toBe('Destination unavailable');
});
