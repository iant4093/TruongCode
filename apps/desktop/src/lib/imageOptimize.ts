// T63: client-side image downscale/re-encode before staging or sending.
//
// A 12 MP screenshot or camera PNG is commonly 4–8 MiB; base64 inflates that
// by ~33%, and the same bytes then travel WebView → IPC → SQLite → provider.
// Large images are decoded once with `createImageBitmap` (EXIF orientation
// applied), drawn to an OffscreenCanvas (or a detached canvas fallback) and
// re-encoded as WebP before they ever enter the composer's staged state.
//
// Policy (pure helpers below, covered by Vitest):
//   * GIFs are never re-encoded — animation would be lost.
//   * Images whose long edge is ≤ 2048 px and whose raw size is ≤ 2 MiB are
//     staged byte-identically (no needless quality loss, no re-encode cost).
//   * Anything larger is tried at three quality/dimension steps:
//       1. long edge ≤ 2048 px, WebP q 0.85
//       2. long edge ≤ 1568 px, WebP q 0.80   (only if step 1 was > 2 MiB)
//       3. long edge ≤ 1280 px, WebP q 0.75   (only if step 2 was > 2 MiB)
//     Never upscales; the first candidate ≤ 2 MiB wins, otherwise the
//     smallest candidate is used — and only when it is strictly smaller than
//     the original. The original bytes stay untouched if the result would be
//     larger, equal, over the host's 8 MiB cap, or if the output magic does
//     not match the format the host accepts.
//   * If `createImageBitmap`, canvas, `toBlob`/`convertToBlob`, WebP encoding
//     or the final base64 conversion is unavailable/fails, the original bytes
//     are used unchanged (the host still validates them).
//
// The functions here never touch the DOM at module load time, so the pure
// policy can be imported by the node-environment Vitest suite.

/** Image MIME types the host accepts (mirrors `ALLOWED_IMAGE_TYPES` in attachments). */
export type OptimizedImageMime = 'image/png' | 'image/jpeg' | 'image/webp' | 'image/gif';

/** Tunable policy constants (also used by the tests and README). */
export const IMAGE_OPTIMIZE_POLICY = {
  /** Long-edge cap for step 1 (smaller images are never upscaled). */
  maxEdge: 2048,
  /** Trigger re-encoding when the long edge exceeds this many pixels. */
  maxEdgeTrigger: 2048,
  /** Trigger re-encoding when the raw file exceeds this many bytes (2 MiB). */
  triggerBytes: 2 * 1024 * 1024,
  /** Preferred upper bound for one re-encoded image (2 MiB). */
  targetBytes: 2 * 1024 * 1024,
  /** WebP quality for step 1. */
  quality: 0.85,
  /** Downscale/quality fallback steps when the previous result was > 2 MiB. */
  fallbackSteps: [
    { maxEdge: 1568, quality: 0.8 },
    { maxEdge: 1280, quality: 0.75 },
  ],
} as const;

/** Hard per-image cap the host enforces (8 MiB raw); outputs above it are dropped. */
export const OPTIMIZED_MAX_BYTES = 8 * 1024 * 1024;

export interface ImageDimensions {
  width: number;
  height: number;
}

/** Metadata recorded only when an image was actually re-encoded. */
export interface ImageOptimizationInfo {
  originalWidth: number;
  originalHeight: number;
  originalBytes: number;
  originalMediaType: OptimizedImageMime;
  /** Final encoded dimensions (possibly equal to the originals for a pure re-encode). */
  width: number;
  height: number;
}

/** One encode attempt planned for an image. */
export interface OptimizeStep extends ImageDimensions {
  quality: number;
  /** Stop trying further steps once a candidate is at most this many bytes. */
  maxBytes: number;
}

/** Inputs to the pure policy decision. */
export interface ImageOptimizeInput {
  width: number;
  height: number;
  /** Raw byte size of the original image. */
  size: number;
  mediaType: OptimizedImageMime;
}

/** The optimizer's input: an original image already validated by the caller. */
export interface OptimizeImageInput {
  mediaType: OptimizedImageMime;
  /** Original raw base64 (no data-URL prefix). Returned unchanged on fallback. */
  data: string;
  /** Original raw byte size. */
  size: number;
  /** Existing Blob/File for the same bytes; lets the picker/drop path skip a base64 decode. */
  blob?: Blob;
}

/** Result of [`optimizeImageData`]; `optimization` is present only when bytes changed. */
export interface OptimizeImageResult {
  media_type: OptimizedImageMime;
  data: string;
  size: number;
  optimization?: ImageOptimizationInfo;
}

// ---------------------------------------------------------------------------
// Pure policy helpers
// ---------------------------------------------------------------------------

/** Clamp a positive integer dimension (defensive against NaN / 0 / negatives). */
function positiveInt(value: number): number {
  if (!Number.isFinite(value) || value < 1) return 1;
  return Math.round(value);
}

/**
 * Fit `width × height` inside a square of `maxEdge` pixels on its longest side,
 * preserving aspect ratio. Never upscales: an image already within the bound is
 * returned unchanged. Rounds to whole pixels, minimum 1×1.
 */
export function fitWithin(width: number, height: number, maxEdge: number): ImageDimensions {
  const w = positiveInt(width);
  const h = positiveInt(height);
  if (!Number.isFinite(maxEdge) || maxEdge < 1) return { width: w, height: h };
  const longest = Math.max(w, h);
  if (longest <= maxEdge) return { width: w, height: h };
  const scale = maxEdge / longest;
  return {
    width: Math.max(1, Math.round(w * scale)),
    height: Math.max(1, Math.round(h * scale)),
  };
}

/**
 * Whether an image should be re-encoded at all. GIFs are always skipped
 * (animation), and small screenshots stay byte-identical. Dimensions are the
 * image's (EXIF-oriented) natural dimensions as decoded.
 */
export function shouldOptimizeImage(input: ImageOptimizeInput): boolean {
  if (input.mediaType === 'image/gif') return false;
  if (!Number.isFinite(input.size) || input.size <= 0) return false;
  if (!Number.isFinite(input.width) || !Number.isFinite(input.height)) return false;
  if (input.width < 1 || input.height < 1) return false;
  const longEdge = Math.max(input.width, input.height);
  return (
    longEdge > IMAGE_OPTIMIZE_POLICY.maxEdgeTrigger ||
    input.size > IMAGE_OPTIMIZE_POLICY.triggerBytes
  );
}

/**
 * Ordered encode steps for an image (empty when it should stay untouched).
 * Step 1 may keep the original dimensions (a > 2 MiB image whose long edge is
 * already ≤ 2048): re-encoding alone is enough. Fallback steps lower the edge
 * and quality; `fitWithin` guarantees they never upscale.
 */
export function planImageOptimization(input: ImageOptimizeInput): OptimizeStep[] {
  if (!shouldOptimizeImage(input)) return [];
  const passes = [
    { maxEdge: IMAGE_OPTIMIZE_POLICY.maxEdge, quality: IMAGE_OPTIMIZE_POLICY.quality },
    ...IMAGE_OPTIMIZE_POLICY.fallbackSteps,
  ];
  const steps: OptimizeStep[] = [];
  for (const pass of passes) {
    const dims = fitWithin(input.width, input.height, pass.maxEdge);
    const last = steps[steps.length - 1];
    if (last && last.width === dims.width && last.height === dims.height && last.quality === pass.quality) {
      continue;
    }
    steps.push({ ...dims, quality: pass.quality, maxBytes: IMAGE_OPTIMIZE_POLICY.targetBytes });
  }
  return steps;
}

/**
 * Pick which encoded candidate to use, or `null` to keep the original bytes.
 *
 * The first candidate at or under `targetBytes` wins. Otherwise the smallest
 * candidate is used only if it is strictly smaller than the original; a
 * re-encode that is not smaller (or invalid) means "keep the original".
 */
export function chooseOptimizedCandidate(
  originalBytes: number,
  candidateBytes: readonly number[],
  targetBytes: number = IMAGE_OPTIMIZE_POLICY.targetBytes,
): number | null {
  let smallestIndex = -1;
  for (let index = 0; index < candidateBytes.length; index += 1) {
    const size = candidateBytes[index];
    if (!Number.isFinite(size) || size <= 0) continue;
    if (size <= targetBytes) return index;
    if (smallestIndex < 0 || size < candidateBytes[smallestIndex]) smallestIndex = index;
  }
  if (smallestIndex < 0) return null;
  return candidateBytes[smallestIndex] < originalBytes ? smallestIndex : null;
}

// ---------------------------------------------------------------------------
// Shared byte helpers (also re-exported from attachments.ts for T34 callers)
// ---------------------------------------------------------------------------

/** Human-readable raw byte size: `512 B`, `1.5 KB`, `8 MB`. */
export function formatImageSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) {
    const kb = bytes / 1024;
    return `${kb >= 10 ? Math.round(kb) : kb.toFixed(1).replace(/\.0$/, '')} KB`;
  }
  const mb = bytes / (1024 * 1024);
  return `${mb >= 10 ? Math.round(mb) : mb.toFixed(1).replace(/\.0$/, '')} MB`;
}

/** Extract raw base64 from a `data:<mime>;base64,...` URL, or null. */
export function base64FromDataUrl(dataUrl: string): string | null {
  if (typeof dataUrl !== 'string') return null;
  const comma = dataUrl.indexOf(',');
  if (comma < 0) return null;
  const header = dataUrl.slice(0, comma);
  if (!/;base64$/i.test(header)) return null;
  const data = dataUrl.slice(comma + 1);
  return data.length > 0 ? data : null;
}

const PNG_SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const GIF_SIGNATURES = ['GIF87a', 'GIF89a'];

/**
 * Sniff the image type from the first bytes of a base64 payload (same magic
 * signatures as the Rust host) so dropped/pasted files with a lying MIME type
 * are rejected before staging. Returns null when the prefix is unreadable or
 * not one of the allowed image formats.
 */
export function sniffImageBytes(bytes: Uint8Array): OptimizedImageMime | null {
  if (bytes.length >= 8 && PNG_SIGNATURE.every((byte, index) => bytes[index] === byte)) {
    return 'image/png';
  }
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return 'image/jpeg';
  }
  if (bytes.length >= 6) {
    const head = String.fromCharCode(...bytes.slice(0, 6));
    if (GIF_SIGNATURES.includes(head)) return 'image/gif';
  }
  if (
    bytes.length >= 12 &&
    String.fromCharCode(...bytes.slice(0, 4)) === 'RIFF' &&
    String.fromCharCode(...bytes.slice(8, 12)) === 'WEBP'
  ) {
    return 'image/webp';
  }
  return null;
}

export function sniffBase64ImageMime(data: string): OptimizedImageMime | null {
  if (typeof data !== 'string' || data.length < 8 || typeof atob !== 'function') return null;
  let bytes: Uint8Array;
  try {
    const binary = atob(data.slice(0, 24));
    bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) {
      bytes[index] = binary.charCodeAt(index);
    }
  } catch {
    return null;
  }
  return sniffImageBytes(bytes);
}

/** Sniff the first bytes of a Blob without converting the whole payload to base64. */
async function sniffBlobMime(blob: Blob): Promise<OptimizedImageMime | null> {
  try {
    const head = new Uint8Array(await blob.slice(0, 16).arrayBuffer());
    return sniffImageBytes(head);
  } catch {
    return null;
  }
}

/** Decode raw base64 into a Blob with the given MIME type (for canvas/picker paths). */
export function base64ToBlob(data: string, mediaType: string): Blob | null {
  if (typeof atob !== 'function' || typeof Blob === 'undefined') return null;
  try {
    const binary = atob(data);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) {
      bytes[index] = binary.charCodeAt(index);
    }
    return new Blob([bytes], { type: mediaType });
  } catch {
    return null;
  }
}

function blobToBase64(blob: Blob): Promise<string | null> {
  return new Promise((resolve) => {
    if (typeof FileReader === 'undefined') {
      resolve(null);
      return;
    }
    try {
      const reader = new FileReader();
      reader.onload = () => {
        const url = typeof reader.result === 'string' ? reader.result : null;
        resolve(url === null ? null : base64FromDataUrl(url));
      };
      reader.onerror = () => resolve(null);
      reader.onabort = () => resolve(null);
      reader.readAsDataURL(blob);
    } catch {
      resolve(null);
    }
  });
}

// ---------------------------------------------------------------------------
// Staged-metadata labels
// ---------------------------------------------------------------------------

/** Short composer note, e.g. `Resized 4032×3024 → 2048×1536` or `Compressed 7.4 MB → 1.2 MB`. */
export function imageOptimizationNote(
  info: ImageOptimizationInfo,
  outputBytes: number,
): string {
  const resized = info.width !== info.originalWidth || info.height !== info.originalHeight;
  if (resized) {
    return `Resized ${info.originalWidth}×${info.originalHeight} → ${info.width}×${info.height}`;
  }
  return `Compressed ${formatImageSize(info.originalBytes)} → ${formatImageSize(outputBytes)}`;
}

/** Full tooltip/aria summary, e.g. `Resized 4032×3024 → 2048×1536 · 7.4 MB → 1.2 MB (WebP)`. */
export function imageOptimizationSummary(
  info: ImageOptimizationInfo,
  outputBytes: number,
  outputMediaType?: string,
): string {
  const note = imageOptimizationNote(info, outputBytes);
  const bytes = `${formatImageSize(info.originalBytes)} → ${formatImageSize(outputBytes)}`;
  const resized = info.width !== info.originalWidth || info.height !== info.originalHeight;
  const format = outputMediaType === 'image/webp' ? ' (WebP)' : outputMediaType === 'image/jpeg' ? ' (JPEG)' : '';
  return resized ? `${note} · ${bytes}${format}` : `${note}${format}`;
}

// ---------------------------------------------------------------------------
// DOM / canvas pipeline
// ---------------------------------------------------------------------------

type Surface = {
  ctx: OffscreenCanvasRenderingContext2D | CanvasRenderingContext2D;
  toBlob: (type: string, quality: number | undefined) => Promise<Blob | null>;
};

function createSurface(width: number, height: number): Surface | null {
  if (typeof OffscreenCanvas !== 'undefined') {
    try {
      const canvas = new OffscreenCanvas(width, height);
      const ctx = canvas.getContext('2d');
      if (ctx) {
        return {
          ctx,
          toBlob: (type, quality) =>
            canvas.convertToBlob({ type, ...(quality === undefined ? {} : { quality }) }),
        };
      }
    } catch {
      // Fall through to the detached <canvas> path.
    }
  }
  if (typeof document === 'undefined' || typeof document.createElement !== 'function') return null;
  try {
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    if (!ctx) return null;
    return {
      ctx,
      toBlob: (type, quality) =>
        new Promise<Blob | null>((resolve) => {
          try {
            canvas.toBlob(resolve, type, quality);
          } catch {
            resolve(null);
          }
        }),
    };
  } catch {
    return null;
  }
}

async function renderToBlob(
  bitmap: ImageBitmap,
  width: number,
  height: number,
  type: string,
  quality: number | undefined,
): Promise<Blob | null> {
  const surface = createSurface(width, height);
  if (!surface) return null;
  try {
    surface.ctx.imageSmoothingEnabled = true;
    surface.ctx.imageSmoothingQuality = 'high';
    surface.ctx.drawImage(bitmap, 0, 0, width, height);
    return await surface.toBlob(type, quality);
  } catch {
    return null;
  }
}

/** Sample a tiny downscale of the bitmap to see whether it has transparent pixels. */
async function bitmapHasAlpha(bitmap: ImageBitmap): Promise<boolean> {
  try {
    const size = 32;
    const surface = createSurface(size, size);
    if (!surface) return true;
    surface.ctx.drawImage(bitmap, 0, 0, size, size);
    const pixels = surface.ctx.getImageData(0, 0, size, size).data;
    for (let index = 3; index < pixels.length; index += 4) {
      if (pixels[index] < 255) return true;
    }
    return false;
  } catch {
    // Unknown transparency: prefer a lossless format over blackening pixels.
    return true;
  }
}

const LOSSLESS_FALLBACK = 'image/png' as const;

function isAllowedOutput(mime: OptimizedImageMime | null): mime is OptimizedImageMime {
  return mime === 'image/png' || mime === 'image/jpeg' || mime === 'image/webp';
}

/**
 * Optimize one already-validated image for upload/send.
 *
 * Always resolves: any unsupported environment, decode error, encode failure
 * or non-improving result falls back to the original bytes unchanged.
 */
export async function optimizeImageData(input: OptimizeImageInput): Promise<OptimizeImageResult> {
  const original: OptimizeImageResult = {
    media_type: input.mediaType,
    data: input.data,
    size: input.size,
  };
  if (input.mediaType === 'image/gif') return original;
  if (typeof createImageBitmap !== 'function') return original;
  if (!Number.isFinite(input.size) || input.size <= 0) return original;

  const blob = input.blob ?? base64ToBlob(input.data, input.mediaType);
  if (!blob) return original;

  let bitmap: ImageBitmap | null = null;
  try {
    bitmap = await createImageBitmap(blob, { imageOrientation: 'from-image' });
  } catch {
    // Some engines reject the options bag: retry with defaults before giving up.
    try {
      bitmap = await createImageBitmap(blob);
    } catch {
      bitmap = null;
    }
  }
  if (!bitmap) return original;

  const originalWidth = bitmap.width;
  const originalHeight = bitmap.height;
  if (
    !shouldOptimizeImage({
      width: originalWidth,
      height: originalHeight,
      size: input.size,
      mediaType: input.mediaType,
    })
  ) {
    try {
      bitmap.close();
    } catch {
      // Ignore: the bitmap is garbage-collected either way.
    }
    return original;
  }

  const steps = planImageOptimization({
    width: originalWidth,
    height: originalHeight,
    size: input.size,
    mediaType: input.mediaType,
  });
  if (steps.length === 0) {
    try {
      bitmap.close();
    } catch {
      // Ignore.
    }
    return original;
  }

  type Candidate = { blob: Blob; width: number; height: number; mediaType: OptimizedImageMime };
  const candidates: Candidate[] = [];
  let webpSupported = true;
  let fallbackType: OptimizedImageMime | null = null;
  try {
    for (const step of steps) {
      let type: OptimizedImageMime = webpSupported ? 'image/webp' : (fallbackType ?? 'image/jpeg');
      let encoded: Blob | null = null;
      if (webpSupported) {
        encoded = await renderToBlob(bitmap, step.width, step.height, 'image/webp', step.quality);
        if (encoded !== null && encoded.type !== 'image/webp') {
          // Engines without a WebP encoder silently hand back a PNG.
          webpSupported = false;
          encoded = null;
        }
      }
      if (!webpSupported && encoded === null) {
        if (fallbackType === null) {
          if (input.mediaType === 'image/jpeg') {
            fallbackType = 'image/jpeg';
          } else {
            fallbackType = (await bitmapHasAlpha(bitmap)) ? LOSSLESS_FALLBACK : 'image/jpeg';
          }
        }
        type = fallbackType;
        encoded = await renderToBlob(
          bitmap,
          step.width,
          step.height,
          type,
          type === 'image/png' ? undefined : step.quality,
        );
      }
      if (encoded === null || encoded.size <= 0) continue;
      const sniffed = await sniffBlobMime(encoded);
      if (!isAllowedOutput(sniffed)) continue;
      candidates.push({
        blob: encoded,
        width: step.width,
        height: step.height,
        mediaType: sniffed,
      });
      if (encoded.size <= step.maxBytes) break;
    }
  } catch {
    // Any unexpected canvas failure: keep the original bytes.
  } finally {
    try {
      bitmap.close();
    } catch {
      // Ignore.
    }
  }

  const index = chooseOptimizedCandidate(
    input.size,
    candidates.map((candidate) => candidate.blob.size),
  );
  if (index === null) return original;
  const chosen = candidates[index];
  if (chosen.blob.size >= input.size || chosen.blob.size > OPTIMIZED_MAX_BYTES) return original;
  const data = await blobToBase64(chosen.blob);
  if (data === null) return original;
  // Re-sniff from the final base64 so the staged media type can never disagree
  // with the host's magic check.
  const finalMime = sniffBase64ImageMime(data);
  if (!isAllowedOutput(finalMime)) return original;
  return {
    media_type: finalMime,
    data,
    size: chosen.blob.size,
    optimization: {
      originalWidth,
      originalHeight,
      originalBytes: input.size,
      originalMediaType: input.mediaType,
      width: chosen.width,
      height: chosen.height,
    },
  };
}
