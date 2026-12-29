import { describe, expect, it, vi } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { FileFindMemory, verifiedFindOwner } from '../lib/fileFindMemory';
import { FILE_TAB_LIMIT, type FileTabs } from '../lib/fileTabs';
import { session } from './fixtures';

const path = 'src/a.rs';
const other = 'src/b.rs';
const ticket = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
const first: WorkspaceFileContent = {
  path, name: 'a.rs', dir: 'src', extension: 'rs', language: 'Rust',
  size: 14, mtime_ms: 21, binary: false, truncated: false, content: 'one\ntwo\nthree\n',
};
const read = { ...first, copy_ticket: ticket };
const tabs: FileTabs = {
  workspace: '/work', root: 'chat', paths: [path, other], active: path, closed: [],
};
const memory = () => new FileFindMemory('/work', 'chat');

describe('temporary source tab Find', () => {
  it('requires one current primary with an unambiguous creation stamp', () => {
    const chat = session({ id: 'aa111111-1111-4111-8111-111111111111' });
    expect(verifiedFindOwner(chat, [{ ...chat, title: 'Renamed' }])).toBe(true);
    for (const rows of [
      [], [chat, chat], [chat, { ...chat, id: chat.id.toUpperCase() }], [{ ...chat, created_at: 4 }],
      [{ ...chat, parent_id: 'other' }], [{ ...chat, id: 'unknown' }],
    ]) expect(verifiedFindOwner(chat, rows)).toBe(false);
    expect(verifiedFindOwner(null, [chat])).toBe(false);
  });

  it('remembers only a short query and zero-based occurrence across new authorized reads', async () => {
    const state = memory();
    const diagnostic = state.source(first, tabs, true)!;
    diagnostic.remember('e', 1);
    expect(await diagnostic.restore()).toBeNull();
    expect(await state.source(read, tabs)!.restore()).toEqual({ query: 'e', occurrence: 1 });
    const next = { ...read, copy_ticket: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa' };
    expect(await state.source(next, tabs)!.restore()).toEqual({ query: 'e', occurrence: 1 });
    state.retain({ ...tabs, paths: [other, path] });
    expect(await state.source(next, tabs)!.restore()).toEqual({ query: 'e', occurrence: 1 });
    expect(state.source(first, tabs)).toBeUndefined();
  });

  it('requires the same bytes even if the size, path and modification time are unchanged', async () => {
    for (const changed of [{ ...read, content: 'one\nsix\nthree\n' }, { ...read, mtime_ms: 22 }]) {
      const state = memory();
      state.source(first, tabs, true)!.remember('e', 1);
      expect(await state.source(changed, tabs)!.restore()).toBeNull();
      expect(await state.source(read, tabs)!.restore()).toBeNull();
    }
  });

  it('retires removed, replaced, duplicate and unauthenticated owners, including in-flight checks', async () => {
    for (const after of [
      { ...tabs, paths: [other] }, { ...tabs, paths: [path, path] }, { ...tabs, workspace: '/other' },
      { ...tabs, root: 'other' }, { ...tabs, root: null },
    ]) {
      const state = memory();
      state.source(read, tabs)!.remember('e', 1);
      const pending = state.source({ ...read }, tabs)!.restore();
      expect(state.source(read, after)).toBeUndefined();
      state.retain(after);
      expect(await pending).toBeNull();
      expect(await state.source(read, tabs)!.restore()).toBeNull();
    }
  });

  it('lets a new query, explicit dismissal or owner loss beat late fingerprint checks', async () => {
    for (const outcome of ['edit', 'close', 'hide']) {
      const state = memory();
      state.source(read, tabs)!.remember('e', 2);
      const current = state.source({ ...read }, tabs)!;
      const pending = current.restore();
      if (outcome === 'edit') current.remember('new', 0);
      if (outcome === 'close') current.forget();
      if (outcome === 'hide') state.clear();
      expect(await pending).toBeNull();
      expect(await current.restore()).toEqual(outcome === 'edit' ? { query: 'new', occurrence: 0 } : null);
    }
  });

  it('does not substitute path or stat equality if the display cannot prove content', async () => {
    const state = memory();
    const digest = vi.spyOn(crypto.subtle, 'digest').mockRejectedValue(new Error('unavailable'));
    try {
      state.source(read, tabs)!.remember('e', 1);
      expect(await state.source({ ...read }, tabs)!.restore()).toBeNull();
    } finally {
      digest.mockRestore();
    }
    expect(await state.source({ ...read }, tabs)!.restore()).toBeNull();
  });

  it('does not carry a truncated query, controls, nonsensical ordinals or an oversized tab list', async () => {
    const state = memory();
    const active = state.source(read, tabs)!;
    for (const query of ['', 'x'.repeat(513), 'one\ntwo', '\ud800']) {
      active.remember('previous', 0);
      active.remember(query, 0);
      expect(await active.restore()).toBeNull();
    }
    for (const occurrence of [NaN, -1, 0.25, read.size]) {
      active.remember('e', occurrence);
      expect(await active.restore()).toBeNull();
    }
    active.remember('x'.repeat(512), 0);
    expect((await active.restore())?.query).toHaveLength(512);
    state.retain({ ...tabs, paths: [path, ...Array.from({ length: FILE_TAB_LIMIT }, (_, i) => String(i))] });
    expect(await active.restore()).toBeNull();
  });

  it('refuses hidden, malformed, partial, binary, oversized and inconsistent source receipts', () => {
    const state = memory();
    for (const change of [
      { copy_ticket: 'no' }, { binary: true }, { truncated: true }, { size: 13 }, { size: 512 * 1024 + 1 },
      { mtime_ms: 0 }, { dir: '' }, { name: 'b.rs' }, { extension: 'mp3' }, { content: 'incomplete' },
    ]) expect(state.source({ ...read, ...change }, tabs)).toBeUndefined();
    for (const name of ['secrets.txt', '.env', 'image.svg', 'x.wav', 'r.pdf', '..']) {
      const hidden = 'src/' + name;
      expect(state.source({ ...read, path: hidden, name }, { ...tabs, paths: [hidden], active: hidden }, true))
        .toBeUndefined();
    }
  });
});
