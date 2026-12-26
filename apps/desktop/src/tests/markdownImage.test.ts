import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { WorkspaceMedia } from '../contract';
import { checkedPicture, imageBudget, imageSession, liveReplyPicture, markdownImagePlan } from '../lib/markdownImage';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const owner = { path: 'docs/guide.md', workspace: '/workspace', current: () => true, open: vi.fn() };
const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGOYysDwHwADWAGV+ErUsAAAAABJRU5ErkJggg==';
const webp = 'UklGRjwAAABXRUJQVlA4IDAAAADQAQCdASoBAAEAAUAmJaACdLoB+AADsAD+8ut//NgVzXPv9//S4P0uD9Lg/9KQAAA=';
const file = { path: 'docs/a.png', mime: 'image/png', alt: 'Title' };
const media: WorkspaceMedia = {
  path: file.path, name: 'a.png', mime: file.mime, bytes: atob(png).length, base64: png, mtime_ms: 1,
};
function replaceDimensions(width: number, height: number) {
  const bytes = Uint8Array.from(atob(png), ch => ch.charCodeAt(0));
  const view = new DataView(bytes.buffer);
  view.setUint32(16, width);
  view.setUint32(20, height);
  return { ...media, base64: btoa(String.fromCharCode(...bytes)) };
}

const revoke = vi.fn();
const create = vi.fn();
beforeEach(() => {
  invoke.mockReset().mockResolvedValue(media);
  create.mockReset().mockImplementation(() => 'blob:private-' + create.mock.calls.length);
  revoke.mockClear();
  vi.spyOn(URL, 'createObjectURL').mockImplementation(create);
  vi.spyOn(URL, 'revokeObjectURL').mockImplementation(revoke);
});
afterEach(() => vi.restoreAllMocks());

it.each(['/home/me/site', 'C:/work/preview'])('resolves document-relative raster references inside %s', workspace => {
  const plan = markdownImagePlan({ ...owner, workspace });
  expect(plan.add('./a.png', 'Title')).toBe(0);
  expect(plan.add('../截图%20new.JPG', '')).toBe(1);
  expect(plan.add('assets/crop.WeBp', 'Preview')).toBe(2);
  expect(plan.entries).toEqual([file, { path: '截图 new.JPG', mime: 'image/jpeg', alt: '' },
    { path: 'docs/assets/crop.WeBp', mime: 'image/webp', alt: 'Preview' }]);
  for (const raw of ['https://example.test/secret.png', '//bad/img.png', 'http:x.webp', 'file:///home/a.png',
    '/a.png', 'C:/a.png', String.raw`\\server\share\a.png`, String.raw`..\a.png`, '../../a.png', '../.env/a.png',
    './secrets/a.png', 'a.pem.png', 'node_modules/a.jpg', 'aux.png', '~/a.png', '../.git/a.png', 'foo/../a.png',
    'data:image/png,photo.png', 'blob:a.png', 'javascript:a.png', 'image.svg', 'image.gif', 'bmp.bmp',
    'image.png?apikey=private', 'a.png#L2', 'a%3Fsession.png', 'x%2fa.png', '%2e%2e/a.png',
    'x%5csecret.png', '%252e%252e/a.png', '%ff.png', 'a\u202E.png', 'a\u0000.png', 'a.png ', 'x'.repeat(515) + '.png']) {
    expect(plan.add(raw, ''), raw).toBeNull();
  }
  expect(plan.add('a.png', 'x'.repeat(257))).toBeNull();
  expect(markdownImagePlan({ ...owner, path: '.hidden.md' }).add('a.png', '')).toBeNull();
  expect(invoke).not.toHaveBeenCalled();
});

it('bounds candidate processing and validates file identity, byte count, static format and pixel area before display', () => {
  const plan = markdownImagePlan(owner);
  for (let n = 0; n < 128; n++) expect(plan.add('a.png', '')).toBe(n);
  expect(plan.add('b.png', '')).toBeNull();
  expect(checkedPicture(media, file)?.pixels).toBe(1);
  const alt = { ...file, path: 'docs/a.webp', mime: 'image/webp' };
  expect(checkedPicture({ ...media, ...alt, name: 'a.webp', base64: webp, bytes: atob(webp).length }, alt)?.pixels).toBe(1);
  for (const patch of [{ path: '../a.png' }, { path: 'docs/alias.png' }, { name: 'b.png' }, { bytes: 0 },
    { bytes: media.bytes + 1 }, { mime: 'image/svg+xml' }, { bytes: 8 * 1024 * 1024 + 1 },
    { base64: '!' + png.slice(1) }, { base64: webp, bytes: atob(webp).length },
    { base64: btoa('<svg/>'), bytes: 6 }, replaceDimensions(8193, 1), replaceDimensions(5000, 4000)]) {
    expect(checkedPicture({ ...media, ...patch }, file)).toBeNull();
  }
  expect(create).not.toHaveBeenCalled();
});

it('serializes reads with the workspace owner and discards late responses even for the same path', async () => {
  let current = false;
  const session = imageSession({ ...owner, current: () => current });
  await session.load(0, file);
  expect(invoke).not.toHaveBeenCalled();
  current = true;
  let resolve!: (data: WorkspaceMedia) => void;
  invoke.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  const old = session.load(0, file);
  await session.load(1, file);
  expect(session.get(0)).toBe('pending');
  expect(invoke).toHaveBeenCalledExactlyOnceWith('read_workspace_media', {
    path: 'docs/a.png', expectedWorkspace: '/workspace',
  });
  session.close();
  const next = session.load(0, file);
  resolve(media);
  await Promise.all([old, next]);
  expect(create).toHaveBeenCalledTimes(1);
  expect(session.get(0)).toMatchObject({ url: 'blob:private-1' });
  const stale = session.load(1, file);
  current = false;
  await stale;
  expect(create).toHaveBeenCalledTimes(1);
  expect(session.get(1)).toBe('error');
  session.close();
  expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:private-1');
});

it('keeps failure details private, supports explicit retry and releases decoded pictures on eviction, hide and close', async () => {
  const session = imageSession(owner);
  invoke.mockRejectedValueOnce('/private/error.txt');
  await session.load(0, file);
  expect(session.get(0)).toBe('error');
  for (let index = 0; index < 5; index++) await session.load(index, file);
  expect(session.get(0)).toBeUndefined();
  expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:private-1');
  const corrupt = session.get(1);
  if (typeof corrupt !== 'object') throw new Error('Expected image');
  session.failed(1, corrupt);
  expect(session.get(1)).toBe('error');
  session.hide(2);
  expect(session.get(2)).toBeUndefined();
  session.close();
  expect(revoke).toHaveBeenCalledTimes(5);
  expect(new Set(revoke.mock.calls.map(call => call[0])).size).toBe(5);
});

it('offers only named relative workspace rasters in a reply and bounds each block', () => {
  const plan = markdownImagePlan({ ...owner, path: null });
  for (const name of ['../a.png', '/workspace/a.png', 'C:/user/a.png', './private/../a.png',
    'https://bad.invalid/a.png', 'file:///workspace/a.png', 'data:image/png,foo.png', '%2Fworkspace/a.png',
    '.local/result.png', 'src/.env/plot.png']) expect(plan.add(name, '')).toBeNull();
  expect(plan.add('./docs/a.png', 'Title')).toBe(0);
  expect(plan.entries).toEqual([file]);
  for (let i = 0; i < 50; i++) plan.add('chart.png', 'Chart');
  expect(plan.entries).toHaveLength(14);
  expect(invoke).not.toHaveBeenCalled();
});

it('limits simultaneous reads and retained images across different cards in the same transcript', async () => {
  const budget = imageBudget();
  const reply = { ...owner, path: null, budget };
  const refresh = vi.fn();
  const first = imageSession(reply, refresh);
  const others = Array.from({ length: 4 }, () => imageSession(reply));
  await Promise.all([first, ...others].map(view => view.load(0, file)));
  const initial = first.get(0);
  if (typeof initial !== 'object') throw new Error('Expected loaded reply');
  expect(liveReplyPicture(initial, initial.url)).toBe(true);
  expect(invoke).toHaveBeenCalledTimes(2);
  expect(others[1].get(0)).toBe('error');
  for (const card of others.slice(1)) await card.load(0, file);
  expect(first.get(0)).toBeUndefined();
  expect(liveReplyPicture(initial, initial.url)).toBe(false);
  expect(refresh).toHaveBeenCalledOnce();
  expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:private-1');
  const independent = imageSession({ ...reply, budget: imageBudget() });
  await independent.load(0, file);
  expect(revoke).toHaveBeenCalledTimes(1);
  for (const card of [first, ...others]) card.close();
  expect(revoke).toHaveBeenCalledTimes(5);
  independent.close();
  expect(revoke).toHaveBeenCalledTimes(6);
});
