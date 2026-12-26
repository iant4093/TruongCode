// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { renderMarkdown } from '../lib/markdown';
import { markdownImagePlan } from '../lib/markdownImage';
import { currentMention, replyImageIndex, replyImagePlan } from '../lib/replyImage';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
const reply = { workspace: '/project', path: null, current: () => true, open: vi.fn() };
afterEach(() => {
  document.body.replaceChildren();
  expect(invoke).not.toHaveBeenCalled();
  expect(reply.open).not.toHaveBeenCalled();
});

function section(source: string, workspace = reply.workspace) {
  const owner = { ...reply, workspace };
  const inline = replyImagePlan(owner);
  const pictures = markdownImagePlan(owner);
  const root = document.body.appendChild(document.createElement('div'));
  root.className = 'md-body';
  root.innerHTML = renderMarkdown(source, {
    workspace, replyImage: pictures.add, replyImageMention: inline.add,
  });
  return [owner, root, inline.entries, pictures.entries] as const;
}

it('accepts exact local raster paths only in a completed reply plan', () => {
  for (const workspace of ['/project', 'C:/project']) {
    const plan = replyImagePlan({ ...reply, workspace });
    for (const path of ['a.png', 'a/音.jpg', 'views/c.JPEG', 'views/📖-page.webp']) {
      const index = plan.add('./' + path);
      expect(index).not.toBeNull();
      expect(plan.entries[index!]).toMatchObject({ path, text: './' + path });
    }
    for (const target of [
      '/project/a.png', 'C:/project/a.jpeg', 'D:\\art\\a.png', '../a.png', '././a.png', 'a/../b.png',
      'node_modules/a.jpg', 'views/.private.png', 'credentials.png', 'a.secret.png', '-op.png',
      'a%2epng', 'views%2fa.png', 'a.png?b', 'a.jpeg#test', 'a.jpg:1', 'a\u202ed.png',
      'file:///project/a.png', '//example.org/a.png', 'http://example.org/a.png', 'blob:a.png',
      'asset:/a.jpg', 'data:image/png,foo.png', 'a.svg', 'a.gif', 'x.png.svg', 'a.avif', 'foo.webp ',
      'cat a.png', 'x'.repeat(510) + '.jpg',
    ]) expect(plan.add(target), target).toBeNull();
  }
  expect(replyImagePlan({ ...reply, path: 'README.md' }).add('chart.png')).toBeNull();
  expect(replyImagePlan({ ...reply, workspace: '' }).add('chart.png')).toBeNull();
});

it('suppresses duplicates across mounted blocks regardless of bind order, preserving unaffected groups', () => {
  const index = replyImageIndex();
  const mounted = section('From before `other.png` and `shared.png`');
  const remove = index.bind(2, ...mounted);
  index.bind(1, ...section('Title `./shared.png`'));
  index.bind(3, ...section('`last.webp`'));
  const paths = () => index.snapshot().flatMap(group => group.rows.map(row => row.item.path));
  expect(paths()).toEqual(['shared.png', 'other.png', 'last.webp']);
  const stable = index.snapshot()[2];
  const hide = index.bind(4, ...section('![Already shown](./shared.png)'));
  expect(paths()).toEqual(['other.png', 'last.webp']);
  expect(index.snapshot()[1]).toBe(stable);
  hide?.();
  remove?.();
  expect(paths()).toEqual(['shared.png', 'last.webp']);
  expect(index.snapshot()[1]).toBe(stable);
});

it('limits each block and reply and never counts snippets or hidden markers', () => {
  const index = replyImageIndex();
  const many = section(Array.from({ length: 64 }, (_, i) => '`' + i + '.png`').join(' '));
  expect(many[2]).toHaveLength(24);
  expect(many[1].querySelectorAll('[data-inline-file]')).toHaveLength(64);
  index.bind(0, ...section('~~~\n`snippet.png`\n~~~\n\n~~`deleted.png`~~ [`hidden.png`](README.md)'));
  index.bind(1, ...many);
  index.bind(2, ...section('`later.jpg`'));
  expect(index.snapshot()).toHaveLength(1);
  expect(index.snapshot()[0].rows.map(row => row.item.path)).toEqual(
    Array.from({ length: 8 }, (_, i) => i + '.png'));
});

it('rejects forged, mismatched, moved and retired sources before a read', () => {
  const index = replyImageIndex();
  const mount = section('`alpha.png`\n\n`beta.png`');
  const code = mount[1].querySelector('code')!;
  code.dataset.mdImageMention = '7';
  expect(index.bind(0, ...mount)).toBeUndefined();
  code.dataset.mdImageMention = '0';
  index.bind(0, ...mount);
  const row = index.snapshot()[0].rows[0];
  expect(currentMention(row)).toBe(true);
  code.textContent = 'other.png';
  expect(currentMention(row)).toBe(false);
  code.textContent = 'alpha.png';
  code.hidden = true;
  expect(currentMention(row)).toBe(false);
  code.hidden = false;
  mount[1].lastElementChild!.append(code);
  expect(currentMention(row)).toBe(false);
  mount[1].remove();
  expect(currentMention(index.snapshot()[1].rows[0])).toBe(false);
});

it('groups literal Windows raster paths with the same slash path and keeps strict display checks', () => {
  const workspace = 'D:/Workspace';
  const index = replyImageIndex();
  const mounted = section('`.\\作品\\图.png` `作品/图.png` `dir\\demo.webp`', workspace);
  index.bind(0, ...mounted);
  const rows = index.snapshot().flatMap(group => group.rows);
  expect(rows.map(row => row.item.path)).toEqual(['作品/图.png', 'dir/demo.webp']);
  expect(rows[0].source.textContent).toBe('.\\作品\\图.png');
  expect(currentMention(rows[0])).toBe(true);
  rows[0].source.textContent = '作品/图.png';
  expect(currentMention(rows[0])).toBe(false);
  index.bind(1, ...section('![Explicit](dir/demo.webp)', workspace));
  expect(index.snapshot().flatMap(group => group.rows.map(row => row.item.path))).toEqual(['作品/图.png']);

  const plan = replyImagePlan({ ...reply, workspace });
  for (const text of [
    'D:art\\x.png', 'D:\\Workspace\\x.png', '\\\\host\\share\\x.png', '\\x.png', '..\\x.png',
    'a\\..\\x.png', 'a\\.x.png', 'a\\./x.png', 'a/b\\x.png', 'a\\\\x.png', '.\\dir\\NUL.png',
    'node_modules\\clip.jpg', 'dir\\x:ads.png', 'a\\private.key.png', 'a%5cx.png', 'a\\x.svg',
  ]) expect(plan.add(text), text).toBeNull();
  expect(replyImagePlan(reply).add('.\\x.png')).toBeNull();
  expect(replyImagePlan(reply).add('art\\x.png')).toBeNull();
});
