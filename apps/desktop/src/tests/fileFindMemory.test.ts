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

describe('temporary linked lines', () => {

  it('keeps the column on the verified origin and replaces it completely on a later line jump', async () => {
    const state = memory();
    const origin = state.source(read, tabs)!.reference;
    const layout = { width: 552, height: 270, scale: 1.2, wrap: false };
    origin.remember(2, undefined, 3);
    state.followDefinition(read, { ...tabs, active: other });
    origin.capture!(() => layout);
    const returned = state.source({ ...read }, tabs)!.reference;
    expect(await returned.restore()).toEqual({ line: 2, column: 3, layout });
    returned.capture!(() => undefined);
    expect(await returned.restore()).toEqual({ line: 2, column: 3 });
    const late = returned.restore();
    returned.remember(1);
    expect(await late).toBeNull();
    expect(await state.source({ ...read }, tabs)!.reference.restore()).toEqual({ line: 1 });
  });

  it('rejects ambiguous, oversized or stale columns and never persists a definition destination', async () => {
    const state = memory();
    const origin = state.source(read, tabs)!.reference;
    for (const column of [0, -1, 1.5, read.size + 1, Infinity, NaN]) {
      origin.remember(1, undefined, 2);
      origin.remember(2, undefined, column);
      expect(await origin.restore()).toBeNull();
    }
    origin.remember(1, 3, 2);
    expect(await origin.restore()).toBeNull();
    state.markDefinitionTarget(read);
    origin.remember(2, undefined, 2);
    expect(await origin.restore()).toBeNull();
    const fresh = state.source({ ...read }, tabs)!.reference;
    fresh.remember(2, undefined, 2);
    expect(await fresh.restore()).toEqual({ line: 2, column: 2 });
    const edited = state.source({ ...read, content: read.content.replace('two', 'six') }, tabs)!.reference;
    expect(await edited.restore()).toBeNull();
    expect(await fresh.restore()).toBeNull();
  });
  it('returns from a definition with only the verified origin marker and its departing dimensions', async () => {
    const state = memory();
    const destination = { ...tabs, active: other };
    const target = state.source({ ...read, path: other, name: 'b.rs' }, destination)!;
    target.reference.remember(3);
    target.remember('three', 0);
    const origin = state.source(read, tabs)!;
    origin.remember('two', 0);
    origin.reference.remember(2, 3);
    const query = origin.restore();
    const staleTarget = target.reference.restore();
    state.followDefinition(read, destination);
    const layout = { width: 610, height: 360, scale: 1, wrap: true };
    origin.reference.capture!(() => layout);
    expect(await staleTarget).toBeNull();
    expect(await query).toBeNull();
    expect(await target.restore()).toBeNull();
    expect(await target.reference.restore()).toBeNull();
    const next = { ...read };
    const returned = state.source(next, tabs)!;
    expect(await returned.restore()).toBeNull();
    expect(await returned.reference.restore()).toEqual({ line: 2, endLine: 3, layout });
    state.followDefinition(next, destination);
    expect(await state.source({ ...read }, tabs)!.reference.restore()).toEqual({ line: 2, endLine: 3, layout });
  });

  it('rejects pending or replaced definition origins, other owners and removed tabs', async () => {
    const destination = { ...tabs, active: other };
    for (const after of [
      tabs, { ...destination, root: 'other' }, { ...destination, workspace: '/other' },
      { ...destination, paths: [other] }, { ...destination, paths: [path] },
      { ...destination, paths: [path, other, other] }, { ...destination, active: null },
    ]) {
      const state = memory();
      const origin = state.source(read, tabs)!;
      origin.reference.remember(2);
      state.followDefinition(read, after);
      expect(await origin.reference.restore()).toBeNull();
    }
    for (const pending of [false, true]) {
      const state = memory();
      const origin = state.source(read, tabs)!;
      origin.reference.remember(2);
      const next = { ...read };
      const delayed = pending ? state.source(next, tabs)!.reference.restore() : null;
      state.followDefinition(next, destination);
      expect(await delayed).toBeNull();
      expect(await origin.reference.restore()).toBeNull();
    }
  });

  it('lets the latest tab own a marker when two reads return before either fingerprint settles', async () => {
    const state = memory();
    state.source(read, tabs)!.reference.remember(2);
    const firstVisit = state.source({ ...read }, tabs)!.reference;
    const secondVisit = state.source({ ...read }, tabs)!.reference;
    const prior = firstVisit.restore();
    const latest = secondVisit.restore();
    expect(await prior).toBeNull();
    expect(await latest).toEqual({ line: 2 });
    const stale = vi.fn(() => undefined);
    firstVisit.capture!(stale);
    expect(stale).not.toHaveBeenCalled();
  });

  it('keeps only visible layout dimensions on the verified read that last owned the marker', async () => {
    const state = memory();
    const prior = state.source(first, tabs, true)!.reference;
    prior.remember(2, 3);
    const layout = { width: 400, height: 180, scale: 1.2, wrap: true };
    prior.capture!(() => ({ ...layout, owner: 'discard this extra field' }));
    const same = state.source(read, tabs)!.reference;
    expect(await same.restore()).toEqual({ line: 2, endLine: 3, layout });
    const stale = vi.fn(() => undefined);
    prior.capture!(stale);
    expect(stale).not.toHaveBeenCalled();
    const latest = state.source({ ...read }, tabs)!.reference;
    expect(await latest.restore()).toEqual({ line: 2, endLine: 3, layout });
    latest.capture!(() => undefined);
    expect(await latest.restore()).toEqual({ line: 2, endLine: 3 });
    latest.capture!(() => ({ ...layout, height: NaN }));
    expect(await latest.restore()).toEqual({ line: 2, endLine: 3 });
    latest.capture!(() => layout);
    state.retain({ ...tabs, root: 'another-owner' });
    latest.capture!(stale);
    expect(stale).not.toHaveBeenCalled();
    expect(await state.source(read, tabs)!.reference.restore()).toBeNull();
  });

  it('shares proof but keeps a Find dismissal and a linked marker independent', async () => {
    const state = memory();
    const prior = state.source(first, tabs, true)!;
    const digest = vi.spyOn(crypto.subtle, 'digest');
    try {
      prior.remember('e', 1);
      prior.reference.remember(2, 3);
      expect(await prior.reference.restore()).toBeNull();
      const current = state.source(read, tabs)!;
      const pending = current.reference.restore();
      current.forget();
      expect(await pending).toEqual({ line: 2, endLine: 3 });
      expect(await current.restore()).toBeNull();
      current.remember('e', 0);
      const find = current.restore();
      current.reference.forget();
      expect(await find).toEqual({ query: 'e', occurrence: 0 });
      expect(await current.reference.restore()).toBeNull();
      expect(digest).toHaveBeenCalledTimes(2);
    } finally {
      digest.mockRestore();
    }
  });

  it('discards pending linked markers on selection, replacement, owner loss, hiding or removal', async () => {
    for (const change of ['select', 'navigate', 'root', 'workspace', 'hide', 'remove', 'forget']) {
      const state = memory();
      state.source(first, tabs, true)!.reference.remember(1, 3);
      const view = state.source({ ...read }, tabs)!.reference;
      const pending = view.restore();
      if (change === 'select') view.forget();
      if (change === 'navigate') view.remember(2);
      if (change === 'root') state.retain({ ...tabs, root: 'other-chat' });
      if (change === 'workspace') state.retain({ ...tabs, workspace: '/other' });
      if (change === 'hide') state.clear();
      if (change === 'remove') state.retain({ ...tabs, paths: [other], active: other });
      if (change === 'forget') state.forget(path);
      expect(await pending).toBeNull();
      expect(await view.restore()).toEqual(change === 'navigate' ? { line: 2 } : null);
    }
  });

  it('requires fresh matching content and dates and refuses invalid positions and unavailable proof', async () => {
    const state = memory();
    const view = state.source(read, tabs)!.reference;
    for (const [line, end] of [[-1, 2], [0, 2], [2, 1], [0.5, 3], [1, NaN], [1, 0x1_0000_0000]] as const) {
      view.remember(1, 3);
      view.remember(line, end);
      expect(await view.restore()).toBeNull();
    }
    for (const changed of [{ ...read, content: 'one\nsix\nthree\n' }, { ...read, mtime_ms: 30 }]) {
      view.remember(1, 3);
      expect(await state.source(changed, tabs)!.reference.restore()).toBeNull();
      expect(await view.restore()).toBeNull();
    }
    view.remember(1);
    const digest = vi.spyOn(crypto.subtle, 'digest').mockRejectedValue(new Error('unavailable'));
    try {
      expect(await state.source({ ...read }, tabs)!.reference.restore()).toBeNull();
    } finally {
      digest.mockRestore();
    }
    expect(await view.restore()).toBeNull();
  });
});
