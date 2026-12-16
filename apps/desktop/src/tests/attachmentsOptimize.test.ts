// T63: staging helpers carry the optimizer's metadata and the picker stage
// path falls back to host-validated bytes unchanged when canvas is unavailable.
import { describe, expect, it } from 'vitest';
import {
  imageDataUrl,
  optimizeReadAttachment,
  stageImageFiles,
  stageImages,
  stageReadAttachmentFiles,
  stageReadAttachments,
  type ImageOptimizationInfo,
  type IncomingImage,
  type PendingImage,
} from '../lib/attachments';
import type { ReadImageAttachment } from '../contract';

const PNG_BYTES = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x01];
const PNG_B64 = btoa(String.fromCharCode(...PNG_BYTES));

const OPTIMIZATION: ImageOptimizationInfo = {
  originalWidth: 3024,
  originalHeight: 4032,
  originalBytes: 2_837_926,
  originalMediaType: 'image/png',
  width: 1536,
  height: 2048,
};

let next = 0;
function makeId(): string {
  next += 1;
  return `img-${next}`;
}

function incoming(overrides: Partial<IncomingImage> = {}): IncomingImage {
  return {
    media_type: 'image/webp',
    name: 'IMG_4032x3024.png',
    size: 139_632,
    data: PNG_B64,
    optimization: OPTIMIZATION,
    ...overrides,
  };
}

function pending(overrides: Partial<PendingImage> = {}): PendingImage {
  return {
    id: makeId(),
    media_type: 'image/webp',
    name: 'IMG_4032x3024.png',
    size: 139_632,
    data: PNG_B64,
    previewUrl: imageDataUrl('image/webp', PNG_B64),
    optimization: OPTIMIZATION,
    ...overrides,
  };
}

describe('T63 attachment staging carries optimization metadata', () => {
  it('stageImages copies the optimization info onto the pending image', () => {
    const result = stageImages([], [incoming()], makeId);
    expect(result.errors).toEqual([]);
    expect(result.images).toHaveLength(1);
    expect(result.images[0]).toMatchObject({
      media_type: 'image/webp',
      name: 'IMG_4032x3024.png',
      size: 139_632,
      optimization: OPTIMIZATION,
    });
    // A plain image has no optimization metadata (small images stay untouched).
    const plain = stageImages([], [incoming({ media_type: 'image/png', optimization: undefined, size: 2357 })], makeId);
    expect(plain.images[0].optimization).toBeUndefined();
  });

  it('stageReadAttachments preserves host reads and passes optimization through', () => {
    const read: Array<ReadImageAttachment & { optimization?: ImageOptimizationInfo }> = [
      { media_type: 'image/webp', name: 'IMG_4032x3024.png', data: PNG_B64, size: 139_632, optimization: OPTIMIZATION },
      { media_type: 'image/png', name: 'small.png', data: PNG_B64, size: 10 },
    ];
    const result = stageReadAttachments([], read, makeId);
    expect(result.errors).toEqual([]);
    expect(result.images.map((image) => image.optimization)).toEqual([OPTIMIZATION, undefined]);
    expect(result.images[0].previewUrl).toBe(`data:image/webp;base64,${PNG_B64}`);
  });

  it('optimizeReadAttachment falls back to the original bytes without canvas support', async () => {
    const read: ReadImageAttachment = {
      media_type: 'image/png',
      name: 'IMG_4032x3024.png',
      data: PNG_B64,
      size: 2_837_926,
    };
    // Node has no createImageBitmap: the helper must return the read unchanged.
    const result = await optimizeReadAttachment(read);
    expect(result).toEqual(read);
    expect(result.optimization).toBeUndefined();
  });

  it('stageReadAttachmentFiles is async, preserves caps and stages fallback originals', async () => {
    const read: ReadImageAttachment[] = [
      { media_type: 'image/png', name: 'IMG_4032x3024.png', data: PNG_B64, size: 2_837_926 },
      { media_type: 'image/png', name: 'small.png', data: PNG_B64, size: 10 },
    ];
    const result = await stageReadAttachmentFiles([], read, makeId);
    expect(result.errors).toEqual([]);
    expect(result.images).toHaveLength(2);
    expect(result.images.every((image) => image.optimization === undefined)).toBe(true);
    expect(result.images[0].data).toBe(PNG_B64);
    expect(result.images[0].name).toBe('IMG_4032x3024.png');

    // Caps still apply after the async optimize step.
    const existing = [pending(), pending(), pending(), pending()];
    const overflow = await stageReadAttachmentFiles(existing, [read[0]], makeId);
    expect(overflow.errors).toEqual(['You can attach up to 4 images.']);
    expect(overflow.images).toHaveLength(4);
  });

  it('drop/paste reads keep small images byte-identical without canvas support', async () => {
    const file = new File([new Uint8Array(PNG_BYTES)], 'small.png', { type: 'image/png' });
    // jsdom (vitest environment node here) lacks FileReader; use a minimal shim.
    const OriginalFileReader = globalThis.FileReader;
    class ShimReader {
      result: string | ArrayBuffer | null = null;
      onload: (() => void) | null = null;
      onerror: (() => void) | null = null;
      onabort: (() => void) | null = null;
      readAsDataURL(blob: Blob): void {
        void blob.arrayBuffer().then((buffer) => {
          const bytes = new Uint8Array(buffer);
          let binary = '';
          for (const byte of bytes) binary += String.fromCharCode(byte);
          this.result = `data:${blob.type || 'application/octet-stream'};base64,${btoa(binary)}`;
          this.onload?.();
        });
      }
    }
    try {
      (globalThis as { FileReader?: unknown }).FileReader = ShimReader;
      const result = await stageImageFiles([], [file], makeId);
      expect(result.errors).toEqual([]);
      expect(result.images[0]).toMatchObject({
        media_type: 'image/png',
        name: 'small.png',
        size: PNG_BYTES.length,
        data: PNG_B64,
      });
      expect(result.images[0].optimization).toBeUndefined();
    } finally {
      (globalThis as { FileReader?: unknown }).FileReader = OriginalFileReader;
    }
  });
});
