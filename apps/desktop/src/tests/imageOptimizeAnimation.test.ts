import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  IMAGE_ERRORS, MAX_IMAGE_BYTES, stageAttachmentFiles, stageReadImageAttachments, toAttachmentInput,
} from '../lib/attachments';
import { staticImageSize } from '../lib/imageContainer';
import { optimizeImageData, type OptimizedImageMime } from '../lib/imageOptimize';

// Generated 1×1 containers with two independently encoded frames each.
const apng =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACGFjVEwAAAACAAAAAPONk3AAAAAaZmNUTAAAAAAAAAABAAAA' +
  'AQAAAAAAAAAAAAEABAAAUOEd2gAAAA1JREFUeJxjcGZg+A8AAhABQ+0ej0EAAAAaZmNUTAAAAAEAAAABAAAAAQAAAAAAAAAA' +
  'AAEABAAAy5L3DgAAABFmZEFUAAAAAnicY2BgqP4PAAH6AXv+9/LkAAAAAElFTkSuQmCC';
const webp =
  'UklGRsIAAABXRUJQVlA4WAoAAAACAAAAAAAAAAAAQU5JTQYAAAAAAAAAAABBTk1GSAAAAAAAAAAAAAAAAAAAAPoAAABWUDgg' +
  'MAAAANABAJ0BKgEAAQABQCYloAJ0ugH4AAOwAP7y63/82BXNc+/3/9Lg/S4P0uD/0pAAAEFOTUZGAAAAAAAAAAAAAAAAAAAA' +
  '+gAAAFZQOCAuAAAAkAEAnQEqAQABAAFAJiWgAnS6AAOYAP77VeP/pcH/0uD/6XB/6XB/G7LOG6QAAA==';
const stillWebp = 'UklGRjwAAABXRUJQVlA4IDAAAADQAQCdASoBAAEAAUAmJaACdLoB+AADsAD+8ut//NgVzXPv9//S4P0uD9Lg/9KQAAA=';
const bytes = (data: string) => Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
const encoded = (raw: Uint8Array) => btoa(String.fromCharCode(...raw));
const id = (index: number) => 'image-' + index;
const originals = [
  { name: 'first.png', media_type: 'image/png', data: apng },
  { name: 'second.webp', media_type: 'image/webp', data: webp },
] as const;

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function watchDecoder() {
  const decode = vi.fn(async () => ({ width: 4096, height: 3072, close: vi.fn() }));
  const canvas = vi.fn();
  vi.stubGlobal('createImageBitmap', decode);
  vi.stubGlobal('OffscreenCanvas', canvas);
  return { decode, canvas };
}

describe('preserving multi-frame attachments', () => {
  it('keeps both frames through native picker staging, preview and send without canvas', async () => {
    const { decode, canvas } = watchDecoder();
    const reads = originals.map((source) => ({ ...source, size: bytes(source.data).length }));
    const result = await stageReadImageAttachments([], reads, id);
    expect(result.errors).toEqual([]);
    expect(result.attachments.map(toAttachmentInput)).toEqual(originals);
    for (const [index, file] of result.attachments.entries()) {
      expect(file).toMatchObject({
        ...reads[index], previewUrl: 'data:' + file.media_type + ';base64,' + file.data,
      });
      expect(file).not.toHaveProperty('optimization');
      expect(staticImageSize(bytes(file.data), file.media_type)).toBeNull();
    }
    expect(decode).not.toHaveBeenCalled();
    expect(canvas).not.toHaveBeenCalled();
  });

  it('retains file drop and paste data, preserving MIME rejection and byte limits', async () => {
    const { decode, canvas } = watchDecoder();
    vi.stubGlobal('FileReader', class {
      onload?: () => void;
      result?: string;
      async readAsDataURL(blob: Blob) {
        this.result = 'data:' + blob.type + ';base64,' + encoded(new Uint8Array(await blob.arrayBuffer()));
        this.onload?.();
      }
    });
    const files = originals.map(({ name, media_type, data }) => new File([bytes(data)], name, { type: media_type }));
    const oversized = new File([bytes(apng)], 'huge.png', { type: 'image/png' });
    Object.defineProperty(oversized, 'size', { value: MAX_IMAGE_BYTES + 1 });
    const mismatch = new File([bytes(webp)], 'wrong.png', { type: 'image/png' });
    const result = await stageAttachmentFiles([], [...files, oversized, mismatch], id);
    expect(result.attachments.map(toAttachmentInput)).toEqual(originals);
    expect(result.errors).toEqual([IMAGE_ERRORS.tooLarge, IMAGE_ERRORS.mismatch]);
    expect(decode).not.toHaveBeenCalled();
    expect(canvas).not.toHaveBeenCalled();
  });

  it('skips decode on short inputs, invalid lengths, trailing frames and failed reads', async () => {
    const { decode, canvas } = watchDecoder();
    const pngOverflow = bytes(apng);
    pngOverflow.fill(255, 8, 12);
    const webpOverflow = bytes(stillWebp);
    webpOverflow.fill(255, 16, 20);
    const webpTruncated = bytes(webp).slice(0, -1);
    const cases: [OptimizedImageMime, Uint8Array<ArrayBuffer>][] = [
      ['image/png', bytes(apng).slice(0, 12).fill(0, 8)],
      ['image/png', new Uint8Array(16)],
      ['image/jpeg', new Uint8Array(16)],
      ['image/png', pngOverflow],
      ['image/webp', webpOverflow],
      ['image/webp', webpTruncated],
      ['image/png', bytes(webp)],
      ['image/webp', Uint8Array.from([...bytes(stillWebp), ...bytes(webp)])],
    ];
    for (const [mediaType, raw] of cases) {
      const data = encoded(raw);
      for (const blob of [undefined, new Blob([raw], { type: mediaType })]) {
        const out = await optimizeImageData({ mediaType, data, size: raw.length, blob });
        expect(out).toEqual({ media_type: mediaType, data, size: raw.length });
      }
    }
    const blob = new Blob([bytes(stillWebp)], { type: 'image/webp' });
    vi.spyOn(blob, 'arrayBuffer').mockRejectedValueOnce(new Error('unreadable'));
    expect(await optimizeImageData({ mediaType: 'image/webp', data: stillWebp, size: blob.size, blob })).toEqual({
      media_type: 'image/webp', data: stillWebp, size: blob.size,
    });
    expect(decode).not.toHaveBeenCalled();
    expect(canvas).not.toHaveBeenCalled();
  });

  it('also detects animation without a native base64 decoder', async () => {
    const { decode, canvas } = watchDecoder();
    const native = Object.getOwnPropertyDescriptor(Uint8Array, 'fromBase64');
    Reflect.deleteProperty(Uint8Array, 'fromBase64');
    try {
      for (const { media_type, data } of originals) {
        const size = bytes(data).length;
        expect(await optimizeImageData({ mediaType: media_type, data, size })).toEqual({ media_type, data, size });
      }
      expect(decode).not.toHaveBeenCalled();
      expect(canvas).not.toHaveBeenCalled();
    } finally {
      if (native) Object.defineProperty(Uint8Array, 'fromBase64', native);
    }
  });

  it('keeps single-frame WebP eligible for the ordinary static optimization policy', async () => {
    const { decode } = watchDecoder();
    decode.mockRejectedValue(new Error('unsupported decoder'));
    expect(staticImageSize(bytes(stillWebp), 'image/webp')).toEqual({ width: 1, height: 1 });
    const out = await optimizeImageData({ mediaType: 'image/webp', data: stillWebp, size: bytes(stillWebp).length });
    expect(decode).toHaveBeenCalledTimes(2);
    expect(out.data).toBe(stillWebp);
  });
});
