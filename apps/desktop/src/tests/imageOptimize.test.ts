// @vitest-environment jsdom
// T63: client-side image optimization policy, output selection and the canvas
// pipeline (stubbed createImageBitmap/OffscreenCanvas — the real Chromium path
// is covered by the Playwright QA harness).
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  IMAGE_OPTIMIZE_POLICY,
  OPTIMIZED_MAX_BYTES,
  base64ToBlob,
  chooseOptimizedCandidate,
  fitWithin,
  formatImageSize,
  imageOptimizationNote,
  imageOptimizationSummary,
  optimizeImageData,
  planImageOptimization,
  shouldOptimizeImage,
  sniffBase64ImageMime,
  type ImageOptimizationInfo,
  type OptimizeImageInput,
} from '../lib/imageOptimize';

const POLICY = IMAGE_OPTIMIZE_POLICY;

function b64(bytes: readonly number[]): string {
  return btoa(String.fromCharCode(...bytes));
}

/** A synthetic blob whose first bytes carry the real magic for `type`. */
function magicBlob(type: 'image/webp' | 'image/jpeg' | 'image/png', size: number): Blob {
  const bytes = new Uint8Array(Math.max(size, 16));
  if (type === 'image/webp') {
    bytes.set([0x52, 0x49, 0x46, 0x46], 0);
    bytes.set([0x57, 0x45, 0x42, 0x50], 8);
  } else if (type === 'image/jpeg') {
    bytes.set([0xff, 0xd8, 0xff, 0xe0], 0);
  } else {
    bytes.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
  }
  return new Blob([bytes], { type });
}

// The canvas mocks control decoded dimensions. Actual 1×1 still containers
// allow the separate frame and length checks to run before decode.
const PNG_B64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGOYysDwHwADWAGV+ErUsAAAAABJRU5ErkJggg==';
const JPEG_B64 =
  '/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgICAgMCAgIDAwMDBAYEBAQEBAgGBgUGCQgKCgkICQkKDA8MCgsOCwkJDREN' +
  'Dg8QEBEQCgwSExIQEw8QEBD/2wBDAQMDAwQDBAgEBAgQCwkLEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQ' +
  'EBAQEBAQEBAQEBAQEBD/wAARCAABAAEDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAn/xAAUEAEAAAAAAAAAAAAA' +
  'AAAAAAAA/8QAFAEBAAAAAAAAAAAAAAAAAAAAAP/EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAMAwEAAhEDEQA/AJVAA//Z';

function stillBlob(base64: string, type: string) {
  return new Blob([Uint8Array.from(atob(base64), (c) => c.charCodeAt(0))], { type });
}

interface FakeEncodeCall {
  type: string;
  quality: number | undefined;
  width: number;
  height: number;
}

interface FakeCanvasBehavior {
  calls: FakeEncodeCall[];
  /** Called for each encoder invocation; return the blob to hand back. */
  encode: (call: FakeEncodeCall) => Blob;
  /** Whether sampled pixels contain transparency (used by the no-WebP fallback). */
  alpha?: boolean;
}

function installFakeCanvas(behavior: FakeCanvasBehavior): void {
  class FakeOffscreenCanvas {
    width: number;
    height: number;
    constructor(width: number, height: number) {
      this.width = width;
      this.height = height;
    }
    getContext(): unknown {
      return {
        imageSmoothingEnabled: true,
        imageSmoothingQuality: 'high',
        drawImage: vi.fn(),
        getImageData: () => {
          const data = new Uint8ClampedArray(32 * 32 * 4).fill(255);
          if (behavior.alpha) data[3] = 0;
          return { data };
        },
      };
    }
    async convertToBlob(options: { type: string; quality?: number }): Promise<Blob> {
      const call: FakeEncodeCall = {
        type: options.type,
        quality: options.quality,
        width: this.width,
        height: this.height,
      };
      behavior.calls.push(call);
      return behavior.encode(call);
    }
  }
  vi.stubGlobal('OffscreenCanvas', FakeOffscreenCanvas);
}

function fakeBitmap(width: number, height: number) {
  return { width, height, close: vi.fn() };
}

function input(overrides: Partial<OptimizeImageInput> = {}): OptimizeImageInput {
  return {
    mediaType: 'image/png',
    data: PNG_B64,
    size: 2_837_926,
    ...overrides,
  };
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('T63 image optimization policy (pure)', () => {
  it('fitWithin caps the long edge, preserves aspect ratio and never upscales', () => {
    expect(fitWithin(3024, 4032, 2048)).toEqual({ width: 1536, height: 2048 });
    expect(fitWithin(4032, 3024, 2048)).toEqual({ width: 2048, height: 1536 });
    expect(fitWithin(4032, 4032, 2048)).toEqual({ width: 2048, height: 2048 });
    expect(fitWithin(640, 400, 2048)).toEqual({ width: 640, height: 400 });
    expect(fitWithin(2048, 2048, 2048)).toEqual({ width: 2048, height: 2048 });
    expect(fitWithin(2049, 1, 2048)).toEqual({ width: 2048, height: 1 });
    expect(fitWithin(3024, 4032, 1568)).toEqual({ width: 1176, height: 1568 });
    expect(fitWithin(3024, 4032, 1280)).toEqual({ width: 960, height: 1280 });
    // Defensive clamping keeps dimensions finite and ≥ 1.
    expect(fitWithin(0, -5, 2048)).toEqual({ width: 1, height: 1 });
    expect(fitWithin(4000, 3000, 0)).toEqual({ width: 4000, height: 3000 });
    expect(fitWithin(4000, 3000, Number.NaN)).toEqual({ width: 4000, height: 3000 });
  });

  it('triggers only for large dimensions or large byte sizes, never for GIFs', () => {
    expect(
      shouldOptimizeImage({ width: 640, height: 400, size: 2357, mediaType: 'image/png' }),
    ).toBe(false);
    // Realistic phone screenshot: 3024×4032, 2.84 MB PNG.
    expect(
      shouldOptimizeImage({ width: 3024, height: 4032, size: 2_837_926, mediaType: 'image/png' }),
    ).toBe(true);
    // Under the 2 MiB byte trigger but over 2048 px: still re-encoded.
    expect(
      shouldOptimizeImage({ width: 4032, height: 4032, size: 1_470_135, mediaType: 'image/jpeg' }),
    ).toBe(true);
    // Small dimensions but over 2 MiB: re-encoded at the same dimensions.
    expect(
      shouldOptimizeImage({ width: 1600, height: 1200, size: 2_500_000, mediaType: 'image/png' }),
    ).toBe(true);
    // Boundaries: exactly 2048 px and exactly 2 MiB stays untouched.
    expect(
      shouldOptimizeImage({
        width: 2048,
        height: 2048,
        size: POLICY.triggerBytes,
        mediaType: 'image/webp',
      }),
    ).toBe(false);
    expect(
      shouldOptimizeImage({ width: 2049, height: 1000, size: 1000, mediaType: 'image/png' }),
    ).toBe(true);
    expect(
      shouldOptimizeImage({ width: 1000, height: 1000, size: 1001, mediaType: 'image/png' }),
    ).toBe(false);
    // GIFs are never re-encoded (animation would be lost), even when huge.
    expect(
      shouldOptimizeImage({ width: 4000, height: 3000, size: 7_000_000, mediaType: 'image/gif' }),
    ).toBe(false);
    // Invalid inputs are left alone.
    expect(
      shouldOptimizeImage({ width: 0, height: 4000, size: 5_000_000, mediaType: 'image/png' }),
    ).toBe(false);
    expect(
      shouldOptimizeImage({ width: 4000, height: 3000, size: 0, mediaType: 'image/png' }),
    ).toBe(false);
  });

  it('plans three descending passes without ever upscaling', () => {
    const screenshot = planImageOptimization({
      width: 3024,
      height: 4032,
      size: 2_837_926,
      mediaType: 'image/png',
    });
    expect(screenshot).toEqual([
      { width: 1536, height: 2048, quality: 0.85, maxBytes: POLICY.targetBytes },
      { width: 1176, height: 1568, quality: 0.8, maxBytes: POLICY.targetBytes },
      { width: 960, height: 1280, quality: 0.75, maxBytes: POLICY.targetBytes },
    ]);

    // 1.47 MB JPEG at 4032×4032: dimension-triggered, same three passes.
    expect(
      planImageOptimization({ width: 4032, height: 4032, size: 1_470_135, mediaType: 'image/jpeg' }).map(
        (step) => [step.width, step.height, step.quality],
      ),
    ).toEqual([
      [2048, 2048, 0.85],
      [1568, 1568, 0.8],
      [1280, 1280, 0.75],
    ]);

    // 1600×1200 but > 2 MiB: step 1 keeps the dimensions, later steps shrink.
    expect(
      planImageOptimization({ width: 1600, height: 1200, size: 2_500_000, mediaType: 'image/png' }).map(
        (step) => [step.width, step.height, step.quality],
      ),
    ).toEqual([
      [1600, 1200, 0.85],
      [1568, 1176, 0.8],
      [1280, 960, 0.75],
    ]);

    // A small-dimension, over-budget image only reduces quality (never upscales
    // to 1568/1280 just because those are fallback edges).
    expect(
      planImageOptimization({ width: 1000, height: 800, size: 3_000_000, mediaType: 'image/png' }).map(
        (step) => [step.width, step.height, step.quality],
      ),
    ).toEqual([
      [1000, 800, 0.85],
      [1000, 800, 0.8],
      [1000, 800, 0.75],
    ]);

    // Untouched images plan no steps.
    expect(
      planImageOptimization({ width: 640, height: 400, size: 2357, mediaType: 'image/png' }),
    ).toEqual([]);
    expect(
      planImageOptimization({ width: 4000, height: 3000, size: 7_000_000, mediaType: 'image/gif' }),
    ).toEqual([]);
  });

  it('chooses the first candidate at/under 2 MiB, else the smallest improving one, else none', () => {
    const target = POLICY.targetBytes;
    expect(chooseOptimizedCandidate(5_000_000, [3_000_000, 1_500_000, 900_000])).toBe(1);
    expect(chooseOptimizedCandidate(5_000_000, [900_000, 1_500_000])).toBe(0);
    expect(chooseOptimizedCandidate(target, [target])).toBe(0);
    // None under target: the smallest candidate wins if it is still smaller.
    expect(chooseOptimizedCandidate(5_000_000, [4_500_000, 2_400_000, 3_000_000])).toBe(1);
    // A candidate that is not strictly smaller (or is larger) is never used.
    expect(chooseOptimizedCandidate(2_500_000, [2_400_000, 2_600_000])).toBe(0);
    expect(chooseOptimizedCandidate(2_500_000, [2_500_001, 2_600_000])).toBeNull();
    expect(chooseOptimizedCandidate(5_000_000, [])).toBeNull();
    // Invalid sizes are ignored.
    expect(chooseOptimizedCandidate(5_000_000, [0, -1, Number.NaN, 1_000_000])).toBe(3);
    // Custom target.
    expect(chooseOptimizedCandidate(5_000_000, [1_500_000, 900_000], 1_000_000)).toBe(1);
  });

  it('builds the staged metadata labels', () => {
    const resized: ImageOptimizationInfo = {
      originalWidth: 3024,
      originalHeight: 4032,
      originalBytes: 2_837_926,
      originalMediaType: 'image/png',
      width: 1536,
      height: 2048,
    };
    expect(imageOptimizationNote(resized, 139_632)).toBe('Resized 3024×4032 → 1536×2048');
    expect(imageOptimizationSummary(resized, 139_632, 'image/webp')).toBe(
      'Resized 3024×4032 → 1536×2048 · 2.7 MB → 136 KB (WebP)',
    );
    const compressed: ImageOptimizationInfo = {
      originalWidth: 1600,
      originalHeight: 1200,
      originalBytes: 3_000_000,
      originalMediaType: 'image/png',
      width: 1600,
      height: 1200,
    };
    expect(imageOptimizationNote(compressed, 1_500_000)).toBe('Compressed 2.9 MB → 1.4 MB');
    expect(imageOptimizationSummary(compressed, 1_500_000, 'image/webp')).toBe(
      'Compressed 2.9 MB → 1.4 MB (WebP)',
    );
    expect(imageOptimizationSummary(compressed, 1_500_000, 'image/jpeg')).toBe(
      'Compressed 2.9 MB → 1.4 MB (JPEG)',
    );
    expect(formatImageSize(2357)).toBe('2.3 KB');
  });
});

describe('T63 optimizeImageData (canvas pipeline, stubbed)', () => {
  it('returns the original bytes unchanged when createImageBitmap is unavailable', async () => {
    expect(typeof createImageBitmap).toBe('undefined');
    const source = input();
    const result = await optimizeImageData(source);
    expect(result).toEqual({ media_type: 'image/png', data: source.data, size: source.size });
    expect(result.optimization).toBeUndefined();
  });

  it('returns the original bytes when the image cannot be decoded', async () => {
    const decode = vi.fn().mockRejectedValue(new Error('decode failed'));
    vi.stubGlobal('createImageBitmap', decode);
    const source = input();
    const result = await optimizeImageData(source);
    expect(result).toEqual({ media_type: 'image/png', data: source.data, size: source.size });
    expect(decode).toHaveBeenCalledTimes(2); // options bag, then default retry
  });

  it('never decodes GIFs and never re-encodes small images', async () => {
    const decode = vi.fn(async () => fakeBitmap(640, 400));
    vi.stubGlobal('createImageBitmap', decode);
    const behavior: FakeCanvasBehavior = { calls: [], encode: () => magicBlob('image/webp', 10) };
    installFakeCanvas(behavior);

    const gif = await optimizeImageData({
      mediaType: 'image/gif',
      data: b64([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 1, 0]),
      size: 5_000_000,
    });
    expect(gif.optimization).toBeUndefined();
    expect(decode).not.toHaveBeenCalled();
    expect(behavior.calls).toEqual([]);

    const small = await optimizeImageData({ mediaType: 'image/png', data: PNG_B64, size: 2357 });
    expect(decode).toHaveBeenCalledTimes(1);
    expect(small).toEqual({ media_type: 'image/png', data: PNG_B64, size: 2357 });
    expect(small.optimization).toBeUndefined();
    expect(behavior.calls).toEqual([]);
  });

  it('downscales a large screenshot to 1536×2048 WebP and records metadata', async () => {
    const bitmap = fakeBitmap(3024, 4032);
    vi.stubGlobal('createImageBitmap', vi.fn(async () => bitmap));
    const behavior: FakeCanvasBehavior = {
      calls: [],
      encode: () => magicBlob('image/webp', 150_000),
    };
    installFakeCanvas(behavior);

    const result = await optimizeImageData({
      mediaType: 'image/png',
      data: PNG_B64,
      size: 2_837_926,
    });
    expect(bitmap.close).toHaveBeenCalled();
    expect(behavior.calls).toEqual([
      { type: 'image/webp', quality: 0.85, width: 1536, height: 2048 },
    ]);
    expect(result.media_type).toBe('image/webp');
    expect(result.size).toBe(150_000);
    expect(result.optimization).toEqual({
      originalWidth: 3024,
      originalHeight: 4032,
      originalBytes: 2_837_926,
      originalMediaType: 'image/png',
      width: 1536,
      height: 2048,
    });
    expect(sniffBase64ImageMime(result.data)).toBe('image/webp');
    expect(base64ToBlob(result.data, result.media_type)?.size).toBe(150_000);
  });

  it('falls back to 1568/0.80 when the first encode is still over 2 MiB', async () => {
    vi.stubGlobal('createImageBitmap', vi.fn(async () => fakeBitmap(3024, 4032)));
    const behavior: FakeCanvasBehavior = {
      calls: [],
      encode: (call) =>
        magicBlob('image/webp', call.width === 1536 ? 2_400_000 : 900_000),
    };
    installFakeCanvas(behavior);

    const result = await optimizeImageData({ mediaType: 'image/png', data: PNG_B64, size: 2_837_926 });
    expect(behavior.calls.map((call) => [call.width, call.height, call.quality])).toEqual([
      [1536, 2048, 0.85],
      [1176, 1568, 0.8],
    ]);
    expect(result.size).toBe(900_000);
    expect(result.optimization).toMatchObject({ width: 1176, height: 1568 });
  });

  it('keeps the original when no candidate is smaller, and rejects invalid/oversized output', async () => {
    vi.stubGlobal('createImageBitmap', vi.fn(async () => fakeBitmap(3024, 4032)));
    let behavior: FakeCanvasBehavior = {
      calls: [],
      encode: () => magicBlob('image/webp', 200_000),
    };
    installFakeCanvas(behavior);
    const smallOriginal = await optimizeImageData({
      mediaType: 'image/png',
      data: PNG_B64,
      size: 100_000,
      blob: stillBlob(PNG_B64, 'image/png'),
    });
    expect(smallOriginal.optimization).toBeUndefined();
    expect(smallOriginal.data).toBe(PNG_B64);
    expect(smallOriginal.size).toBe(100_000);

    // Output whose magic does not match any allowed image is rejected.
    behavior = {
      calls: [],
      encode: () => new Blob([new Uint8Array(10_000).fill(65)], { type: 'image/webp' }),
    };
    installFakeCanvas(behavior);
    const bogus = await optimizeImageData({
      mediaType: 'image/png',
      data: PNG_B64,
      size: 100_000,
      blob: stillBlob(PNG_B64, 'image/png'),
    });
    expect(bogus.optimization).toBeUndefined();
    expect(bogus.data).toBe(PNG_B64);

    // Hard cap guard: an accepted-size candidate can never exceed 8 MiB.
    expect(OPTIMIZED_MAX_BYTES).toBe(8 * 1024 * 1024);
  });

  it('falls back to JPEG (opaque) or PNG (alpha) when WebP encoding is unavailable', async () => {
    vi.stubGlobal('createImageBitmap', vi.fn(async () => fakeBitmap(4032, 4032)));
    // Engine without a WebP encoder: returns PNG even when asked for WebP.
    const opaque: FakeCanvasBehavior = {
      calls: [],
      encode: (call) =>
        call.type === 'image/jpeg'
          ? magicBlob('image/jpeg', 60_000)
          : magicBlob('image/png', 80_000),
    };
    installFakeCanvas(opaque);
    const jpeg = await optimizeImageData({
      mediaType: 'image/jpeg',
      data: JPEG_B64,
      size: 100_000,
      blob: stillBlob(JPEG_B64, 'image/jpeg'),
    });
    expect(opaque.calls.map((call) => call.type)).toEqual(['image/webp', 'image/jpeg']);
    expect(jpeg.media_type).toBe('image/jpeg');
    expect(jpeg.size).toBe(60_000);
    expect(jpeg.optimization).toMatchObject({ originalMediaType: 'image/jpeg', width: 2048, height: 2048 });

    // Transparent PNG source: prefer lossless PNG over blackening alpha.
    const transparent: FakeCanvasBehavior = {
      calls: [],
      alpha: true,
      encode: (call) =>
        call.type === 'image/png'
          ? magicBlob('image/png', 70_000)
          : magicBlob('image/png', 80_000),
    };
    installFakeCanvas(transparent);
    const png = await optimizeImageData({
      mediaType: 'image/png',
      data: PNG_B64,
      size: 100_000,
      blob: stillBlob(PNG_B64, 'image/png'),
    });
    expect(transparent.calls.map((call) => call.type)).toEqual(['image/webp', 'image/png']);
    expect(png.media_type).toBe('image/png');
    expect(png.size).toBe(70_000);
  });
});
