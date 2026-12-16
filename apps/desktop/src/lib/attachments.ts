// Image attachment staging helpers for the composer (T34).
//
// Pure/validation logic lives here so the composer, the App send path and the
// Vitest suite share one definition of the limits and error copy. The Rust
// host re-validates everything in `src-tauri/src/attachments.rs`; these checks
// exist to give fast, short toasts before anything is staged or sent.
//
// Pending images are in-memory only: base64 data is never written to
// localStorage (text drafts keep their existing persistence) and images are not
// restored after a reload. Staged state is cleared on a successful send and
// retained when `send_prompt` rejects.

import type { ImageAttachmentInput, ReadImageAttachment } from '../contract';
import {
  base64FromDataUrl,
  optimizeImageData,
  sniffBase64ImageMime,
  type ImageOptimizationInfo,
  type OptimizeImageResult,
} from './imageOptimize';

// T63: the pure image-optimization policy and its byte helpers live in
// `imageOptimize.ts`; re-export them here so the composer and the existing
// attachment tests keep one import surface.
export {
  IMAGE_OPTIMIZE_POLICY,
  OPTIMIZED_MAX_BYTES,
  base64FromDataUrl,
  base64ToBlob,
  chooseOptimizedCandidate,
  fitWithin,
  formatImageSize,
  imageOptimizationNote,
  imageOptimizationSummary,
  planImageOptimization,
  shouldOptimizeImage,
  sniffBase64ImageMime,
  type ImageDimensions,
  type ImageOptimizationInfo,
  type ImageOptimizeInput,
  type OptimizedImageMime,
  type OptimizeStep,
} from './imageOptimize';

/** Maximum images staged / sent per message (matches the Rust host). */
export const MAX_IMAGE_COUNT = 4;
/** Maximum raw bytes per image: 8 MiB (matches the Rust host). */
export const MAX_IMAGE_BYTES = 8 * 1024 * 1024;
/** Maximum raw bytes for all images on one message: 16 MiB. */
export const MAX_TOTAL_IMAGE_BYTES = 16 * 1024 * 1024;

/** Accepted MIME types, in display order. */
export const ALLOWED_IMAGE_TYPES = [
  'image/png',
  'image/jpeg',
  'image/webp',
  'image/gif',
] as const;

export type ImageMime = (typeof ALLOWED_IMAGE_TYPES)[number];

/** `accept` attribute for the browser fallback file input. */
export const IMAGE_ACCEPT = ALLOWED_IMAGE_TYPES.join(',');

/** Short user-facing messages (same wording as the Rust host). */
export const IMAGE_ERRORS = {
  type: 'Only PNG, JPEG, WebP or GIF images.',
  tooLarge: 'Image is too large (max 8 MB).',
  tooMany: 'You can attach up to 4 images.',
  totalTooLarge: 'Attached images are too large together (max 16 MB).',
  empty: 'Image is empty.',
  mismatch: 'Image data does not match its file type.',
  unreadable: 'Could not read the image.',
  /** Busy + staged images: text-only queueing must never drop the images. */
  busy: 'Wait for the turn to finish to send images.',
  /** T55: steering is text-only in v1; staged images stay put until the turn ends. */
  steer: 'Wait for the turn to finish to steer images.',
  /** Alt+Enter while idle with images staged (queue is text-only). */
  notQueueable: 'Images can’t be queued — press Enter to send.',
} as const;

/** A validated image read from a File/drop/paste, before staging. */
export interface IncomingImage {
  media_type: string;
  name: string;
  size: number;
  data: string;
  /** T63: present only when the image was downscaled/re-encoded before staging. */
  optimization?: ImageOptimizationInfo;
}

/** One staged composer attachment (in-memory only, never persisted). */
export interface PendingImage {
  /** Local staging id (not sent to the host). */
  id: string;
  media_type: ImageMime;
  name: string;
  size: number;
  /** Raw base64 without a data-URL prefix. */
  data: string;
  /** `data:image/...;base64,...` URL used for the local thumbnail only. */
  previewUrl: string;
  /** T63: original dimensions/bytes when the staged bytes were downscaled or re-encoded. */
  optimization?: ImageOptimizationInfo;
}

/** `ReadImageAttachment` plus the T63 optimization metadata when bytes changed. */
export type StagedReadAttachment = ReadImageAttachment & {
  optimization?: ImageOptimizationInfo;
};

export interface StageResult {
  images: PendingImage[];
  errors: string[];
}

/**
 * What to do when the composer's submit chord resolves to `queue` (busy
 * Enter/Alt+Enter/Queue) while images are staged.
 *
 * The T23 follow-up queue is text-only, so image prompts must never be
 * silently queued (and never silently dropped):
 * * `'block'` — a turn is running: show `Wait for the turn to finish to send
 *   images.` and keep the prompt + staged images in the composer;
 * * `'send'` — idle Alt+Enter: the queue drains immediately while idle, so
 *   send directly with the images (same outcome without losing them);
 * * `'ignore'` — locked/syncing or otherwise not sendable: do nothing.
 */
export type ImageQueueAction = 'block' | 'send' | 'ignore';

export function resolveImageQueueAction(input: {
  busy: boolean;
  locked: boolean;
  canSend: boolean;
}): ImageQueueAction {
  if (input.locked) return 'ignore';
  if (input.busy) return 'block';
  return input.canSend ? 'send' : 'ignore';
}

/** Normalize a declared MIME type to an allowed one, or null when unsupported. */
export function normalizeImageMime(raw: string | null | undefined): ImageMime | null {
  if (typeof raw !== 'string') return null;
  const normalized = raw.trim().toLowerCase();
  // Some browsers/platforms report the non-standard `image/jpg`; map it to the
  // IANA spelling the host accepts.
  if (normalized === 'image/jpg') return 'image/jpeg';
  return (ALLOWED_IMAGE_TYPES as readonly string[]).includes(normalized)
    ? (normalized as ImageMime)
    : null;
}

/**
 * Resolve the declared MIME first (`image/svg+xml` stays unsupported even if
 * the filename ends in `.png`); only an absent/empty declared type falls back
 * to the filename extension.
 */
function resolveImageMime(
  declared: string | null | undefined,
  name: string | null | undefined,
): ImageMime | null {
  const raw = typeof declared === 'string' ? declared.trim() : '';
  if (raw.length > 0) return normalizeImageMime(raw);
  return imageMimeFromName(name);
}

/** Infer an allowed MIME type from a filename extension (fallback when `File.type` is empty). */
export function imageMimeFromName(name: string | null | undefined): ImageMime | null {
  if (typeof name !== 'string') return null;
  const base = name.trim().split(/[\\/]/).pop() ?? '';
  const dot = base.lastIndexOf('.');
  if (dot < 0) return null;
  switch (base.slice(dot + 1).toLowerCase()) {
    case 'png':
      return 'image/png';
    case 'jpg':
    case 'jpeg':
      return 'image/jpeg';
    case 'webp':
      return 'image/webp';
    case 'gif':
      return 'image/gif';
    default:
      return null;
  }
}

/** Basename-only display filename, bounded to 200 chars; never a path. */
export function displayImageName(raw: string | null | undefined): string {
  if (typeof raw !== 'string') return 'image';
  const base = raw.trim().split(/[\\/]/).pop() ?? '';
  const cleaned = base
    .split('')
    .filter((character) => character.charCodeAt(0) >= 32 && character.charCodeAt(0) !== 127)
    .join('')
    .trim()
    .slice(0, 200);
  return cleaned.length > 0 ? cleaned : 'image';
}

/** `data:` URL for one image part (used for transcript thumbnails/previews). */
export function imageDataUrl(mediaType: string, data: string): string {
  return `data:${mediaType};base64,${data}`;
}

/** `data:` URL for a staged pending image. */
export function pendingImageUrl(image: Pick<PendingImage, 'media_type' | 'data'>): string {
  return imageDataUrl(image.media_type, image.data);
}

/** Build an attachment input for `send_prompt` from a staged image. */
export function toAttachmentInput(image: PendingImage): ImageAttachmentInput {
  return { media_type: image.media_type, name: image.name, data: image.data };
}

/** Payload `attachments` array for `send_prompt` (never includes local ids). */
export function attachmentInputs(images: readonly PendingImage[]): ImageAttachmentInput[] {
  return images.map(toAttachmentInput);
}

/** Remove one staged image by id (returns the same array when unknown). */
export function removePendingImage(
  images: readonly PendingImage[],
  id: string,
): PendingImage[] {
  const next = images.filter((image) => image.id !== id);
  return next.length === images.length ? (images as PendingImage[]) : next;
}

/** Deduplicate short error copy while preserving first-seen order. */
export function uniqueErrors(errors: readonly string[]): string[] {
  const seen = new Set<string>();
  const result: string[] = [];
  for (const error of errors) {
    if (typeof error !== 'string' || error.length === 0 || seen.has(error)) continue;
    seen.add(error);
    result.push(error);
  }
  return result;
}

/**
 * Add incoming images to the staged list, enforcing type, per-image size, the
 * 4-image cap and the 16 MiB total bound. Valid candidates are staged; rejected
 * ones produce short error copy (deduplicated). `makeId` supplies a unique
 * local id per candidate index.
 */
export function stageImages(
  existing: readonly PendingImage[],
  incoming: readonly IncomingImage[],
  makeId: (index: number) => string,
): StageResult {
  const images = existing.slice();
  const errors: string[] = [];
  let total = images.reduce((sum, image) => sum + image.size, 0);
  incoming.forEach((candidate, index) => {
    const mediaType = resolveImageMime(candidate.media_type, candidate.name);
    if (mediaType === null) {
      errors.push(IMAGE_ERRORS.type);
      return;
    }
    if (!Number.isFinite(candidate.size) || candidate.size <= 0) {
      errors.push(IMAGE_ERRORS.empty);
      return;
    }
    if (candidate.size > MAX_IMAGE_BYTES) {
      errors.push(IMAGE_ERRORS.tooLarge);
      return;
    }
    if (images.length >= MAX_IMAGE_COUNT) {
      errors.push(IMAGE_ERRORS.tooMany);
      return;
    }
    if (total + candidate.size > MAX_TOTAL_IMAGE_BYTES) {
      errors.push(IMAGE_ERRORS.totalTooLarge);
      return;
    }
    const name = displayImageName(candidate.name);
    images.push({
      id: makeId(index),
      media_type: mediaType,
      name,
      size: candidate.size,
      data: candidate.data,
      previewUrl: imageDataUrl(mediaType, candidate.data),
      ...(candidate.optimization ? { optimization: candidate.optimization } : {}),
    });
    total += candidate.size;
  });
  return { images, errors: uniqueErrors(errors) };
}

/** Stage already-host-validated `read_image_attachment` results (picker path). */
export function stageReadAttachments(
  existing: readonly PendingImage[],
  read: readonly StagedReadAttachment[],
  makeId: (index: number) => string,
): StageResult {
  return stageImages(
    existing,
    read.map((item) => ({
      media_type: item.media_type,
      name: item.name,
      size: item.size,
      data: item.data,
      ...(item.optimization ? { optimization: item.optimization } : {}),
    })),
    makeId,
  );
}

/**
 * T63: optimize one host-validated picker read before staging. The native
 * dialog path hands us base64 from `read_image_attachment`; when the image is
 * large (or over 2048 px), re-encode/downscale it in the WebView so the
 * `send_prompt` IPC payload, SQLite row and provider upload shrink. Falls back
 * to the original bytes unchanged whenever optimization is unavailable/fails.
 */
export async function optimizeReadAttachment(
  read: ReadImageAttachment,
): Promise<StagedReadAttachment> {
  const mediaType = normalizeImageMime(read.media_type);
  if (mediaType === null) return read;
  const optimized: OptimizeImageResult = await optimizeImageData({
    mediaType,
    data: read.data,
    size: read.size,
  });
  return {
    ...read,
    media_type: optimized.media_type,
    data: optimized.data,
    size: optimized.size,
    ...(optimized.optimization ? { optimization: optimized.optimization } : {}),
  };
}

/**
 * T63: picker path optimized staging — one `read_image_attachment` result per
 * selected file, optimized sequentially (bounded memory) then staged through
 * the same caps as every other path. `stageReadAttachments` stays synchronous
 * and unchanged for callers that already hold final bytes.
 */
export async function stageReadAttachmentFiles(
  existing: readonly PendingImage[],
  read: readonly ReadImageAttachment[],
  makeId: (index: number) => string,
): Promise<StageResult> {
  const optimized: StagedReadAttachment[] = [];
  for (const item of read) {
    optimized.push(await optimizeReadAttachment(item));
  }
  return stageReadAttachments(existing, optimized, makeId);
}

// ---------------------------------------------------------------------------
// File / clipboard / drop helpers
// ---------------------------------------------------------------------------

function readFileAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    if (typeof FileReader === 'undefined') {
      reject(new Error(IMAGE_ERRORS.unreadable));
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === 'string') {
        resolve(reader.result);
      } else {
        reject(new Error(IMAGE_ERRORS.unreadable));
      }
    };
    reader.onerror = () => reject(new Error(IMAGE_ERRORS.unreadable));
    reader.onabort = () => reject(new Error(IMAGE_ERRORS.unreadable));
    reader.readAsDataURL(file);
  });
}

/**
 * Read browser `File` objects (drop / paste / hidden file-input fallback) into
 * validated incoming images + short errors. Type/size are checked before any
 * read; the base64 payload is sniffed against the declared MIME; files are read
 * one at a time via FileReader so huge batches cannot lock the UI. T63: each
 * validated file is then optimized (downscaled/re-encoded WebP when large)
 * before it is returned for staging; small images and all fallback paths keep
 * the original bytes byte-identical.
 */
export async function readImageFiles(files: readonly File[]): Promise<{
  images: IncomingImage[];
  errors: string[];
}> {
  const images: IncomingImage[] = [];
  const errors: string[] = [];
  for (const file of files) {
    const mediaType = resolveImageMime(file.type, file.name);
    if (mediaType === null) {
      errors.push(IMAGE_ERRORS.type);
      continue;
    }
    const size = typeof file.size === 'number' ? file.size : 0;
    if (size <= 0) {
      errors.push(IMAGE_ERRORS.empty);
      continue;
    }
    if (size > MAX_IMAGE_BYTES) {
      errors.push(IMAGE_ERRORS.tooLarge);
      continue;
    }
    try {
      const dataUrl = await readFileAsDataUrl(file);
      const data = base64FromDataUrl(dataUrl);
      if (data === null) {
        errors.push(IMAGE_ERRORS.unreadable);
        continue;
      }
      if (sniffBase64ImageMime(data) !== mediaType) {
        errors.push(IMAGE_ERRORS.mismatch);
        continue;
      }
      const optimized = await optimizeImageData({ mediaType, data, size, blob: file });
      images.push({
        media_type: optimized.media_type,
        name: displayImageName(file.name),
        size: optimized.size,
        data: optimized.data,
        ...(optimized.optimization ? { optimization: optimized.optimization } : {}),
      });
    } catch {
      errors.push(IMAGE_ERRORS.unreadable);
    }
  }
  return { images, errors: uniqueErrors(errors) };
}

/**
 * Read `File` objects and stage them in one step (the composer's drop / paste /
 * browser-picker path): combines read errors (type/size/mismatch) with staging
 * errors (cap/total).
 */
export async function stageImageFiles(
  existing: readonly PendingImage[],
  files: readonly File[],
  makeId: (index: number) => string,
): Promise<StageResult> {
  const read = await readImageFiles(files);
  const staged = stageImages(existing, read.images, makeId);
  return { images: staged.images, errors: uniqueErrors([...read.errors, ...staged.errors]) };
}

/** Minimal shape shared by `DataTransfer` (drop) and `DataTransfer` on paste. */
export interface FileTransferLike {
  items?: ArrayLike<{
    kind?: string;
    type?: string;
    getAsFile?: () => File | null;
  }> | null;
  files?: ArrayLike<File> | null;
  types?: ArrayLike<string> | readonly string[] | null;
}

/** Whether a drag carries files at all (so text/URL drags are not hijacked). */
export function transferHasFiles(transfer: FileTransferLike | null | undefined): boolean {
  if (!transfer) return false;
  const types = transfer.types ? Array.from(transfer.types) : [];
  if (types.includes('Files')) return true;
  return transferFiles(transfer).length > 0;
}

/** Every file in a drop/paste transfer (items first, then `files`), deduped. */
export function transferFiles(transfer: FileTransferLike | null | undefined): File[] {
  if (!transfer) return [];
  const files: File[] = [];
  const items = transfer.items ? Array.from(transfer.items) : [];
  for (const item of items) {
    if (!item || item.kind !== 'file' || typeof item.getAsFile !== 'function') continue;
    const file = item.getAsFile();
    if (file && !files.includes(file)) files.push(file);
  }
  const listed = transfer.files ? Array.from(transfer.files) : [];
  for (const file of listed) {
    if (file && !files.includes(file)) files.push(file);
  }
  return files;
}

/** Whether a File looks like an image by declared MIME or filename extension. */
export function isImageFile(file: File): boolean {
  return normalizeImageMime(file.type) !== null || imageMimeFromName(file.name) !== null;
}

/**
 * Image files from a clipboard transfer: only images are returned, so a paste
 * that carries plain text (or a non-image file) is left to the browser's
 * normal paste handling. A clipboard that carries both text and an image (for
 * example copying from a browser) attaches the image and suppresses the text.
 */
export function clipboardImageFiles(transfer: FileTransferLike | null | undefined): File[] {
  return transferFiles(transfer).filter(isImageFile);
}

/** All files from a drop transfer (non-images become a type error toast). */
export function droppedFiles(transfer: FileTransferLike | null | undefined): File[] {
  return transferFiles(transfer);
}

/** Allowed media types for tool-result images (T75; mirrors the host caps). */
export const TOOL_RESULT_IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/webp', 'image/gif'] as const;

/**
 * Safe `data:` URL for one tool-result image, or `null` when the MIME type is
 * not allowlisted or the payload is empty. The Rust runner validates every
 * tool image, but the UI never turns an unexpected `media_type` into a URL.
 */
export function toolResultImageUrl(mediaType: string, data: string): string | null {
  if (typeof mediaType !== 'string' || typeof data !== 'string') return null;
  const normalized = mediaType.trim().toLowerCase();
  if (!(TOOL_RESULT_IMAGE_TYPES as readonly string[]).includes(normalized)) return null;
  if (data.length === 0) return null;
  return imageDataUrl(normalized, data);
}

/** Accessible alt text for a tool-result image (never empty, never a path). */
export function toolResultImageAlt(name: string | null | undefined): string {
  const display = displayImageName(name);
  return display === 'image' ? 'Tool result image' : `Tool result image: ${display}`;
}

/** Alt text for a stored/optimistic image part. */
export function imageAltText(name: string | null | undefined): string {
  const display = displayImageName(name);
  return display === 'image' ? 'Attached image' : display;
}
