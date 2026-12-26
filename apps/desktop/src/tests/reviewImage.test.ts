// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { readReviewImage, type ReviewFile, type SessionReview } from '../contract';
import type { ReviewView } from '../lib/reviewFileMemory';
import { reviewImageTarget, reviewRaster } from '../lib/reviewImage';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
beforeEach(() => {
  invoke.mockReset();
  vi.stubGlobal('__TAURI_INTERNALS__', {});
});
afterEach(() => { vi.unstubAllGlobals(); });

const workspace = 'C:/My project';
const owner = { sessionId: '99999999-2222-4111-a111-222222222222', workspace, createdAt: 15 };
const view: ReviewView = { owner, source: 'uncommitted', base: null, whitespace: false };
const ticket = '11111111-1111-4111-8111-111111111111';
const file: ReviewFile = { path: 'images/資料 sample.PNG', status: 'added', additions: 0, deletions: 0,
  binary: true, truncated: false, diff: '' };
const review: SessionReview = {
  session_id: owner.sessionId, source: 'uncommitted', is_git: true, ignore_whitespace: false,
  baseline: null, review_ticket: ticket, files: [file], totals: { files: 1, additions: 0, deletions: 0, truncated: false },
};
const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGOYysDwHwADWAGV+ErUsAAAAABJRU5ErkJggg==';
const gif = 'R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==';
const webp = 'UklGRjwAAABXRUJQVlA4IDAAAADQAQCdASoBAAEAAUAmJaACdLoB+AADsAD+8ut//NgVzXPv9//S4P0uD9Lg/9KQAAA=';
const input = (path = file.path, mime = 'image/png', base64 = png) => ({
  path, name: path.split('/').at(-1)!, mime, bytes: atob(base64).length, base64, mtime_ms: 10,
});
function target(change: Partial<ReviewFile> = {}) {
  const entry = { ...file, ...change };
  return reviewImageTarget(view, { ...review, files: [entry] }, entry);
}

describe('review image scope', () => {
  it('accepts only the current destination including a rename, never the previous name', async () => {
    const current = target({ status: 'renamed', old_path: 'images/old.png' })!;
    expect(current.path).toBe(file.path);
    invoke.mockResolvedValue({ review_ticket: ticket, media: input() });
    const media = await readReviewImage(current.ticket, current.path);
    expect(invoke.mock.calls).toEqual([['read_review_image', { reviewTicket: ticket, path: file.path }]]);
    expect(reviewRaster(media, current)?.size).toEqual({ width: 1, height: 1 });
  });

  it('rejects inactive or ambiguous rows, hidden owners, partial and historical views', () => {
    expect(reviewImageTarget(view, review, { ...file })).toBeNull();
    const duplicate = { ...review, files: [file, { ...file }], totals: { ...review.totals, files: 2 } };
    expect(reviewImageTarget(view, duplicate, file)).toBeNull();
    expect(reviewImageTarget(view, { ...duplicate, files: [file, file] }, file)).toBeNull();
    for (const update of [{ status: 'deleted' }, { binary: false }, { truncated: true }, { diff: 'not empty' },
      { old_path: 'other.png' }, { status: 'renamed' }, { status: 'renamed', old_path: '.hidden/a.png' },
      { status: 'renamed', old_path: file.path }, { additions: 1 }] satisfies Partial<ReviewFile>[]) {
      expect(target(update)).toBeNull();
    }
    for (const scope of [{ ...view, whitespace: true }, { ...view, base: 'main' },
      { ...view, owner: { ...owner, workspace: '' } }, { ...view, owner: { ...owner, createdAt: undefined } }]) {
      expect(reviewImageTarget(scope, review, file)).toBeNull();
    }
    for (const update of [{ is_git: false }, { session_id: 'other' }, { source: 'session' }, { source: 'branch' },
      { ignore_whitespace: true }, { review_ticket: undefined }, { review_ticket: 'bad' },
      { totals: { ...review.totals, truncated: true } }] satisfies Partial<SessionReview>[]) {
      expect(reviewImageTarget(view, { ...review, ...update }, file)).toBeNull();
    }
    expect(invoke).not.toHaveBeenCalled();
  });

  it('denies links, path aliases, SVG and protected paths before activation', () => {
    for (const path of ['https://host/a.png', 'file:///a.png', 'blob:page.png', 'icon.svg', 'icon.BMP', '.git/x.png',
      'credentials/test.png', 'assets/../x.png', 'assets%2fx.png', 'assets\\a.png', 'icons/CON.jpg', 'C:bad.png',
      'x.png:y.png', '/folder/x.gif', '//server/x.png', ' x.png', 'x.png#x.png', 'x\u2066y.png', 'x?.jpg']) {
      expect(target({ path }), path).toBeNull();
    }
    expect(invoke).not.toHaveBeenCalled();
  });

  it('does not accept a cross-ticket response, path mismatch or unscoped fallback', async () => {
    invoke.mockResolvedValueOnce({ review_ticket: owner.sessionId, media: input() })
      .mockResolvedValueOnce({ review_ticket: ticket, media: input('other.png') });
    for (let i = 0; i < 2; i++) await expect(readReviewImage(ticket, file.path)).rejects.toThrow('review changed');
    await expect(readReviewImage(ticket, 'a.svg')).rejects.toThrow('review changed');
    await expect(readReviewImage(ticket, '../other.png')).rejects.toThrow('review changed');
    await expect(readReviewImage('bad', file.path)).rejects.toThrow('review changed');
    expect(invoke.mock.calls.map(call => call[0])).toEqual(['read_review_image', 'read_review_image']);
  });

  it('checks dimensions, lengths, MIME, complete GIF sub-blocks and a frame budget before allocating a URL', () => {
    const original = target()!;
    for (const change of [{ bytes: 8 * 1024 * 1024 + 1 }, { name: 'other' }, { mime: 'image/gif' },
      { base64: 'bad' }, { bytes: 0 }, { path: 'other' }]) {
      expect(reviewRaster({ ...input(), ...change }, original)).toBeNull();
    }
    for (const [ext, base64] of [['gif', gif], ['webp', webp], ['png', png]]) {
      const path = 'asset.' + ext;
      const checked = reviewRaster(input(path, 'image/' + ext, base64), target({ path })!);
      expect(checked?.size).toEqual({ width: 1, height: 1 });
      expect(checked?.blob.size).toBe(atob(base64).length);
    }
    const bytes = atob(gif);
    const large = bytes.slice(0, 6) + '\x00\x10\x00\x10' + bytes.slice(10);
    for (const bad of [png, btoa(bytes.slice(0, -1)), btoa(bytes + 'extra'),
      btoa(large.slice(0, -1) + large.slice(19)), btoa(bytes.slice(0, 6) + '\xff\xff' + bytes.slice(8))]) {
      expect(reviewRaster(input('a.gif', 'image/gif', bad), target({ path: 'a.gif' })!)).toBeNull();
    }
  });
});
