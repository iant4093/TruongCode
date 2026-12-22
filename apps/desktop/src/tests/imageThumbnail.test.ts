import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { staticImageSize } from '../lib/imageContainer';
import { MAX_IMAGE_BYTES } from '../lib/attachments';
import {
  canScale, paintThumbnail, thumbnailCrop, thumbnailTarget,
} from '../lib/imageThumbnail';

const ascii = (s: string) => Array.from(s, (c) => c.charCodeAt(0));
const le = (n: number) => [n, n >> 8, n >> 16, n >> 24].map((v) => v & 255);
const be = (n: number) => le(n).reverse();

// Only the routing headers are inspected here. Decoding is left to the WebView.
function pngChunk(tag: string, body: number[] = []) {
  return [...be(body.length), ...ascii(tag), ...body, 0, 0, 0, 0];
}
const png = (...extra: number[][]) => Uint8Array.from([
  137, 80, 78, 71, 13, 10, 26, 10,
  ...pngChunk('IHDR', [...be(4096), ...be(3072), 8, 6, 0, 0, 0]),
  ...pngChunk('IDAT', ascii('acTL in pixels')), ...extra.flat(), ...pngChunk('IEND'),
]);
const jpeg = (marker: number, ...extra: number[]) => Uint8Array.from([
  255, 216, ...extra, 255, marker, 0, 8, 8, 12, 0, 16, 0, 1, 255, 218, 0, 2,
]);
function riff(tag: string, body: number[]) {
  return [...ascii(tag), ...le(body.length), ...body, ...(body.length % 2 ? [0] : [])];
}
function webp(...chunks: number[][]) {
  const body = [...ascii('WEBP'), ...chunks.flat()];
  return Uint8Array.from([...ascii('RIFF'), ...le(body.length), ...body]);
}
const lossy = riff('VP8 ', [0, 0, 0, 157, 1, 42, 0, 16, 0, 12]);
const lossless = riff('VP8L', [0x2f, ...le((3071 << 14) | 4095)]);
const extended = (flags: number) => riff('VP8X', [flags, 0, 0, 0, 255, 15, 0, 255, 11, 0]);
const large = { width: 4096, height: 3072 };
const tile = { width: 200, height: 100 };

describe('static image routing and geometry', () => {
  it('skips compressed PNG data and preserves APNG and orientation in the browser', () => {
    expect(staticImageSize(png(), 'image/png')).toEqual(large);
    for (const tag of ['acTL', 'fcTL', 'fdAT', 'eXIf']) {
      expect(staticImageSize(png(pngChunk(tag)), 'image/png')).toBeNull();
    }
    const invalid = png();
    invalid[8] = 255;
    expect(staticImageSize(invalid, 'image/png')).toBeNull();
    expect(staticImageSize(png().slice(0, -1), 'image/png')).toBeNull();
    expect(staticImageSize(png(), 'image/jpeg')).toBeNull();
    expect(staticImageSize(Uint8Array.from(ascii('GIF89a')), 'image/gif')).toBeNull();
  });

  it('supports baseline and progressive JPEG but defers APP1 to native orientation', () => {
    expect(staticImageSize(jpeg(192, 255, 224, 0, 2), 'image/jpeg')).toEqual(large);
    expect(staticImageSize(jpeg(194), 'image/jpeg')).toEqual(large);
    expect(staticImageSize(jpeg(192, 255, 225, 0, 2), 'image/jpeg')).toBeNull();
    expect(staticImageSize(jpeg(192, 255, 224, 0, 1), 'image/jpeg')).toBeNull();
    expect(staticImageSize(jpeg(192).slice(0, -2), 'image/jpeg')).toBeNull();
  });

  it('scales static WebP including alpha, never EXIF, animation or trailing chunks', () => {
    for (const bytes of [webp(lossy), webp(lossless), webp(extended(16), riff('ALPH', [0]), lossy)]) {
      expect(staticImageSize(bytes, 'image/webp')).toEqual(large);
    }
    for (const bytes of [
      webp(extended(2), lossy), webp(extended(8), lossless), webp(extended(0), riff('ANIM', []), lossy),
      webp(lossy, riff('EXIF', [])), webp(lossless).slice(0, -1), webp(riff('VP8 ', [1])),
    ]) expect(staticImageSize(bytes, 'image/webp')).toBeNull();
  });

  it('allows EXIF only for orientation-aware decoders without relaxing animation checks', () => {
    const options = { allowExif: true };
    expect(staticImageSize(png(pngChunk('eXIf')), 'image/png', options)).toEqual(large);
    expect(staticImageSize(jpeg(192, 255, 225, 0, 2), 'image/jpeg', options)).toEqual(large);
    expect(staticImageSize(webp(extended(8), lossy, riff('EXIF', [0])), 'image/webp', options)).toEqual(large);
    expect(staticImageSize(png(pngChunk('eXIf'), pngChunk('acTL')), 'image/png', options)).toBeNull();
    expect(staticImageSize(webp(extended(10), lossy), 'image/webp', options)).toBeNull();
    const inconsistent = webp(extended(0), lossless);
    inconsistent[24] = 0;
    expect(staticImageSize(inconsistent, 'image/webp', options)).toBeNull();
  });

  it('centers cover crops on both axes without upscaling or unbounded backing stores', () => {
    expect(thumbnailTarget(tile, 2)).toEqual({ width: 400, height: 200 });
    expect(thumbnailTarget(large, 9)).toEqual({ width: 1536, height: 1536 });
    expect(thumbnailCrop(large, tile)).toEqual({ x: 0, y: 512, width: 4096, height: 2048 });
    expect(thumbnailCrop(large, { width: 100, height: 100 })).toEqual({
      x: 512, y: 0, width: 3072, height: 3072,
    });
    expect(thumbnailCrop(tile, tile)).toBeNull();
    expect(thumbnailCrop({ width: 10, height: 30000 }, tile)).toBeNull();
    expect(thumbnailCrop(large, { width: 0, height: 0 })).toBeNull();
  });
});

describe('bounded thumbnail decoder', () => {
  const source = { mime: 'image/png', data: btoa(String.fromCharCode(...png())) };
  const original = Object.getOwnPropertyDescriptor(Uint8Array, 'fromBase64');
  const read = vi.fn((data: string) => Uint8Array.from(ascii(atob(data))));
  const bitmap = () => ({ ...tile, close: vi.fn() });
  const drawImage = vi.fn();
  const canvas = {
    width: 1, height: 1, getContext: () => ({ drawImage }),
  } as unknown as HTMLCanvasElement;

  beforeEach(() => {
    vi.clearAllMocks();
    Object.defineProperty(Uint8Array, 'fromBase64', { configurable: true, value: read });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    if (original) Object.defineProperty(Uint8Array, 'fromBase64', original);
    else Reflect.deleteProperty(Uint8Array, 'fromBase64');
  });

  it('uses a tile-sized bitmap with original MIME and releases it after paint', async () => {
    const decoded = bitmap();
    const create = vi.fn().mockResolvedValue(decoded);
    vi.stubGlobal('createImageBitmap', create);
    expect(await paintThumbnail(source, canvas, tile, () => true)).toBe(true);
    expect(create).toHaveBeenCalledWith(expect.objectContaining({ type: source.mime }), 0, 512, 4096, 2048,
      { resizeWidth: 200, resizeHeight: 100, resizeQuality: 'high' });
    expect(drawImage).toHaveBeenCalledWith(decoded, 0, 0);
    expect(decoded.close).toHaveBeenCalledOnce();
    expect([canvas.width, canvas.height]).toEqual([200, 100]);
  });

  it('serializes work, skips stale queued data, and closes late bitmaps without painting', async () => {
    const late = bitmap();
    const next = bitmap();
    let complete!: () => void;
    const delayed = new Promise((resolve) => { complete = () => resolve(late); });
    const create = vi.fn().mockReturnValueOnce(delayed).mockResolvedValue(next);
    vi.stubGlobal('createImageBitmap', create);
    let visible = true;
    const first = paintThumbnail(source, canvas, tile, () => visible);
    const waiting = paintThumbnail(source, canvas, tile, () => visible);
    const valid = paintThumbnail(source, canvas, tile, () => true);
    await Promise.resolve();
    expect(create).toHaveBeenCalledOnce();
    visible = false;
    complete();
    expect(await Promise.all([first, waiting, valid])).toEqual([false, false, true]);
    expect(read).toHaveBeenCalledTimes(2);
    expect(late.close).toHaveBeenCalledOnce();
    expect(next.close).toHaveBeenCalledOnce();
    expect(drawImage).toHaveBeenCalledOnce();
    expect(drawImage).toHaveBeenCalledWith(next, 0, 0);
  });

  it('prefers the original on unsupported APIs, bad data, unsupported resize or paint failures', async () => {
    const wrong = { ...bitmap(), width: 300 };
    const broken = bitmap();
    const create = vi.fn().mockRejectedValueOnce(new Error('decode'))
      .mockResolvedValueOnce(wrong).mockResolvedValueOnce(broken);
    vi.stubGlobal('createImageBitmap', create);
    expect(canScale({ ...source, mime: 'image/gif' })).toBe(false);
    expect(canScale({ ...source, data: 'A'.repeat(Math.ceil(MAX_IMAGE_BYTES / 3) * 4 + 1) })).toBe(false);
    expect(await paintThumbnail({ ...source, data: '%' }, canvas, tile, () => true)).toBe(false);
    expect(create).not.toHaveBeenCalled();
    drawImage.mockImplementationOnce(() => { throw new Error('paint'); });
    for (let i = 0; i < 3; i++) {
      expect(await paintThumbnail(source, canvas, tile, () => true)).toBe(false);
    }
    expect(wrong.close).toHaveBeenCalledOnce();
    expect(broken.close).toHaveBeenCalledOnce();
    expect(drawImage).toHaveBeenCalledOnce();
    Reflect.deleteProperty(Uint8Array, 'fromBase64');
    expect(canScale(source)).toBe(false);
  });
});
