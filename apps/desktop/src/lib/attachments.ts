// Chat attachment staging helpers for the composer (T34 images, T115 PDFs).
//
// Pure/validation logic lives here so the composer, the App send path and the
// Vitest suite share one definition of the limits and error copy. The Rust
// host re-validates everything in `src-tauri/src/attachments.rs` (and the TUI
// importer does the same for `opencode-rs import`); these checks exist to give
// fast, short toasts before anything is staged or sent.
//
// Pending attachments are in-memory only: base64 data is never written to
// localStorage (text drafts keep their existing persistence) and attachments
// are not restored after a reload. Staged state is cleared on a successful
// send and retained when `send_prompt` rejects.

import type { AttachmentMark } from './attachmentMentions';
import {
  isRecordingFile, MAX_RECORDINGS, MAX_RECORDING_BYTES, readRecordingFile, recordingDetails,
  recordingLabel, recordingMime, RECORDING_ERRORS, type InspectRecording,
} from './recordings';
import { canReadTextDrop, CONTEXT_ERRORS, contextError, isContextType, MAX_CONTEXT_BYTES, readTextDrop } from './localContext';
import type {
  AttachmentInput,
  DocumentAttachmentInput,
  ReadImageAttachment,
  ReadLocalContext,
  ReadPdfAttachment,
  ReadRecordingAttachment,
} from '../contract';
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
/** Maximum attachments staged / sent per message (images + PDFs, T115). */
export const MAX_ATTACHMENT_COUNT = 8;
/** Maximum raw bytes per PDF document: 16 MiB (T115). */
export const MAX_PDF_BYTES = 16 * 1024 * 1024;
/** Maximum raw bytes for all images + PDFs on one message: 20 MiB (T115). */
export const MAX_TOTAL_ATTACHMENT_BYTES = 20 * 1024 * 1024;
/** The only MIME type accepted for PDF documents. */
export const PDF_MEDIA_TYPE = 'application/pdf' as const;
/** `accept` attribute for the browser preview PDF fallback input. */
export const PDF_ACCEPT = 'application/pdf,.pdf';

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
/** `accept` attribute for the browser fallback input accepting both kinds. */
export const ATTACHMENT_ACCEPT = `${IMAGE_ACCEPT},${PDF_ACCEPT}`;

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

/** Short user-facing PDF errors (same wording as the Rust host, T115). */
export const DOCUMENT_ERRORS = {
  type: 'Only PNG, JPEG, WebP, GIF images or PDF documents.',
  tooLarge: 'PDF is too large (max 16 MB).',
  tooMany: 'You can attach up to 8 files.',
  totalTooLarge: 'Attached files are too large together (max 20 MB).',
  empty: 'PDF is empty.',
  invalid: 'PDF data is not a valid PDF document.',
  unreadable: 'Could not read the PDF.',
} as const;

/**
 * Generic attachment copy used while any PDF is staged: queueing/steering are
 * text-only, so attachment prompts must never be silently queued or steered.
 */
export const ATTACHMENT_ERRORS = {
  type: DOCUMENT_ERRORS.type,
  tooMany: DOCUMENT_ERRORS.tooMany,
  totalTooLarge: DOCUMENT_ERRORS.totalTooLarge,
  busy: 'Wait for the turn to finish to send attachments.',
  steer: 'Wait for the turn to finish to steer attachments.',
  notQueueable: 'Attachments can’t be queued — press Enter to send.',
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
  /** Exact in-memory spans inserted in the current draft. Never part of the upload. */
  mentions?: readonly AttachmentMark[];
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

/** A validated PDF read from a File/drop/paste, before staging (T115). */
export interface IncomingDocument {
  media_type: 'application/pdf';
  name: string;
  size: number;
  data: string;
}

/** One staged PDF document (in-memory only, never persisted as a draft). */
export interface PendingDocument {
  /** Exact in-memory spans inserted in the current draft. Never part of the upload. */
  mentions?: readonly AttachmentMark[];
  /** Local staging id (not sent to the host). */
  id: string;
  media_type: 'application/pdf';
  name: string;
  size: number;
  /** Raw base64 without a data-URL prefix. */
  data: string;
}

export interface PendingContext extends ReadLocalContext {
  id: string;
  /** Live tray only. No filename or IPC value can imply clipboard origin. */
  pasted?: true;
  mentions?: readonly AttachmentMark[];
}

export interface PendingRecording extends ReadRecordingAttachment {
  id: string;
  mentions?: readonly AttachmentMark[];
}

export type PendingAttachment = PendingImage | PendingDocument | PendingContext | PendingRecording;

export function isPendingRecording(file: PendingAttachment): file is PendingRecording {
  return recordingMime(file.media_type);
}

export function isPendingContext(file: PendingAttachment): file is PendingContext {
  return isContextType(file.media_type);
}

export function isPendingImage(file: PendingAttachment): file is PendingImage {
  return !isPendingDocument(file) && !isPendingContext(file) && !isPendingRecording(file);
}

export function attachmentKind(file: PendingAttachment): string {
  switch (file.media_type) {
    case 'application/pdf': return 'PDF';
    case 'text/plain': return 'Text';
    case 'text/x-directory-list': return 'Folder';
    default: return isPendingRecording(file) ? recordingLabel(file.media_type) : 'Image';
  }
}

/** Any incoming validated attachment before staging. */
export type IncomingAttachment = IncomingImage | IncomingDocument | ReadRecordingAttachment;

/** Result of staging any mix of images and PDFs (T115). */
export interface AttachmentStageResult {
  /** Every staged attachment in staging order (images and PDFs). */
  attachments: PendingAttachment[];
  errors: string[];
}

/** Whether a pending attachment is a PDF document. */
export function isPendingDocument(attachment: PendingAttachment): attachment is PendingDocument {
  return attachment.media_type === PDF_MEDIA_TYPE;
}

function isIncomingRecording(file: IncomingAttachment): file is ReadRecordingAttachment {
  return recordingMime(file.media_type);
}

/** Whether an incoming attachment is a PDF document. */
export function isIncomingDocument(attachment: IncomingAttachment): attachment is IncomingDocument {
  return attachment.media_type === PDF_MEDIA_TYPE;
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

/**
 * Normalize a declared PDF MIME type to `application/pdf`, or null when
 * unsupported. Only `application/pdf` (and the legacy `application/x-pdf`
 * spelling browsers occasionally report) are accepted.
 */
export function normalizePdfMime(raw: string | null | undefined): 'application/pdf' | null {
  if (typeof raw !== 'string') return null;
  const normalized = raw.trim().toLowerCase();
  return normalized === 'application/pdf' || normalized === 'application/x-pdf'
    ? 'application/pdf'
    : null;
}

/** Infer a PDF MIME type from a filename extension (fallback when `File.type` is empty). */
export function pdfMimeFromName(name: string | null | undefined): 'application/pdf' | null {
  if (typeof name !== 'string') return null;
  const base = name.trim().split(/[\\/]/).pop() ?? '';
  return base.toLowerCase().endsWith('.pdf') ? 'application/pdf' : null;
}

/**
 * Resolve the declared MIME first (`text/plain` named `report.pdf` stays
 * unsupported); only an absent/empty declared type falls back to the `.pdf`
 * extension. Mirrors the image resolver above.
 */
function resolvePdfMime(
  declared: string | null | undefined,
  name: string | null | undefined,
): 'application/pdf' | null {
  const raw = typeof declared === 'string' ? declared.trim() : '';
  if (raw.length > 0) return normalizePdfMime(raw);
  return pdfMimeFromName(name);
}

/** Basename-only PDF display filename, bounded to 120 chars, fallback `document.pdf`. */
export function displayDocumentName(raw: string | null | undefined): string {
  if (typeof raw !== 'string') return 'document.pdf';
  const base = raw.trim().split(/[\\/]/).pop() ?? '';
  const cleaned = Array.from(base.replace(/\p{Cc}/gu, '')).slice(0, 120).join('').trim();
  return cleaned.length > 0 ? cleaned : 'document.pdf';
}

/**
 * Sniff a base64 PDF payload the same way the Rust host does: a `%PDF-`
 * header followed by `1.` or `2.` within the first 1024 decoded bytes.
 */
export function sniffBase64Pdf(data: string): boolean {
  if (typeof data !== 'string' || data.length === 0) return false;
  // Decode just enough of the prefix to cover the 1024-byte magic window.
  const prefixLength = Math.ceil(1024 / 3) * 4 + 4;
  const prefix = data.slice(0, prefixLength);
  const usable = prefix.slice(0, prefix.length - (prefix.length % 4));
  if (usable.length === 0) return false;
  let bytes: Uint8Array;
  try {
    const binary = atob(usable);
    bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) {
      bytes[index] = binary.charCodeAt(index);
    }
  } catch {
    return false;
  }
  const window = bytes.subarray(0, Math.min(bytes.length, 1024));
  for (let index = 0; index + 7 <= window.length; index += 1) {
    if (
      window[index] === 0x25 &&
      window[index + 1] === 0x50 &&
      window[index + 2] === 0x44 &&
      window[index + 3] === 0x46 &&
      window[index + 4] === 0x2d
    ) {
      const major = window[index + 5];
      return (major === 0x31 || major === 0x32) && window[index + 6] === 0x2e;
    }
  }
  return false;
}

/** `data:` URL for one image part (used for transcript thumbnails/previews). */
export function imageDataUrl(mediaType: string, data: string): string {
  return `data:${mediaType};base64,${data}`;
}

/** `data:` URL for a staged pending image. */
export function pendingImageUrl(image: Pick<PendingImage, 'media_type' | 'data'>): string {
  return imageDataUrl(image.media_type, image.data);
}

/** Build an attachment input for `send_prompt` from a staged image or PDF. */
export function toAttachmentInput(attachment: PendingAttachment): AttachmentInput {
  if (attachment.media_type === PDF_MEDIA_TYPE) {
    const document: DocumentAttachmentInput = {
      media_type: PDF_MEDIA_TYPE,
      name: attachment.name,
      data: attachment.data,
    };
    return document;
  }
  return { media_type: attachment.media_type, name: attachment.name, data: attachment.data };
}

/**
 * Payload `attachments` array for `send_prompt` (never includes local ids).
 * Staging order is preserved, so a mixed image/PDF prompt reaches the host
 * (and the persisted message parts) in the order the user staged them.
 */
export function attachmentInputs(attachments: readonly PendingAttachment[]): AttachmentInput[] {
  return attachments.map(toAttachmentInput);
}

/** Remove one staged attachment by id (returns the same array when unknown). */
export function removePendingAttachment<T extends { id: string }>(
  attachments: readonly T[],
  id: string,
): T[] {
  const next = attachments.filter((attachment) => attachment.id !== id);
  return next.length === attachments.length ? (attachments as T[]) : next;
}

/** T34 name kept as a thin wrapper: remove one staged image by id. */
export function removePendingImage(
  images: readonly PendingImage[],
  id: string,
): PendingImage[] {
  return removePendingAttachment(images, id);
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
 * Add incoming images and PDFs to the staged list in order, enforcing type,
 * per-file size, the 4-image cap, the 8-attachment cap, the 16 MiB image total
 * and the 20 MiB combined total. Valid candidates are staged; rejected ones
 * produce short error copy (deduplicated). `makeId` supplies a unique local id
 * per candidate index.
 */
export function stageAttachments(
  existing: readonly PendingAttachment[],
  incoming: readonly IncomingAttachment[],
  makeId: (index: number) => string,
): AttachmentStageResult {
  const attachments = existing.slice();
  const errors: string[] = [];
  let imageCount = attachments.filter(isPendingImage).length;
  let imageBytes = attachments.reduce(
    (sum, attachment) => sum + (isPendingImage(attachment) ? attachment.size : 0),
    0,
  );
  let total = attachments.reduce((sum, attachment) => sum + attachment.size, 0);
  incoming.forEach((candidate, index) => {
    if (isIncomingRecording(candidate)) {
      if (attachments.filter(isPendingRecording).length >= MAX_RECORDINGS) {
        errors.push(RECORDING_ERRORS.tooMany);
        return;
      }
      if (attachments.length >= MAX_ATTACHMENT_COUNT) {
        errors.push(ATTACHMENT_ERRORS.tooMany);
        return;
      }
      if (total + candidate.size > MAX_TOTAL_ATTACHMENT_BYTES) {
        errors.push(ATTACHMENT_ERRORS.totalTooLarge);
        return;
      }
      const file = recordingDetails(candidate.media_type, candidate.name, candidate.size, candidate.data);
      if (typeof file === 'string') {
        errors.push(file);
        return;
      }
      attachments.push({ id: makeId(index), ...file });
      total += file.size;
      return;
    }
    if (isIncomingDocument(candidate)) {
      const mediaType = resolvePdfMime(candidate.media_type, candidate.name);
      if (mediaType === null) {
        errors.push(ATTACHMENT_ERRORS.type);
        return;
      }
      if (!Number.isFinite(candidate.size) || candidate.size <= 0) {
        errors.push(DOCUMENT_ERRORS.empty);
        return;
      }
      if (candidate.size > MAX_PDF_BYTES) {
        errors.push(DOCUMENT_ERRORS.tooLarge);
        return;
      }
      if (attachments.length >= MAX_ATTACHMENT_COUNT) {
        errors.push(DOCUMENT_ERRORS.tooMany);
        return;
      }
      if (total + candidate.size > MAX_TOTAL_ATTACHMENT_BYTES) {
        errors.push(DOCUMENT_ERRORS.totalTooLarge);
        return;
      }
      attachments.push({
        id: makeId(index),
        media_type: PDF_MEDIA_TYPE,
        name: displayDocumentName(candidate.name),
        size: candidate.size,
        data: candidate.data,
      });
      total += candidate.size;
      return;
    }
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
    if (imageCount >= MAX_IMAGE_COUNT) {
      errors.push(IMAGE_ERRORS.tooMany);
      return;
    }
    if (attachments.length >= MAX_ATTACHMENT_COUNT) {
      errors.push(ATTACHMENT_ERRORS.tooMany);
      return;
    }
    if (imageBytes + candidate.size > MAX_TOTAL_IMAGE_BYTES) {
      errors.push(IMAGE_ERRORS.totalTooLarge);
      return;
    }
    if (total + candidate.size > MAX_TOTAL_ATTACHMENT_BYTES) {
      errors.push(ATTACHMENT_ERRORS.totalTooLarge);
      return;
    }
    const name = displayImageName(candidate.name);
    attachments.push({
      id: makeId(index),
      media_type: mediaType,
      name,
      size: candidate.size,
      data: candidate.data,
      previewUrl: imageDataUrl(mediaType, candidate.data),
      ...(candidate.optimization ? { optimization: candidate.optimization } : {}),
    });
    imageCount += 1;
    imageBytes += candidate.size;
    total += candidate.size;
  });
  return { attachments, errors: uniqueErrors(errors) };
}

/**
 * T34 image-only staging wrapper around [`stageAttachments`]: returns just the
 * staged images so the existing image tests and callers keep their shape.
 */
export function stageImages(
  existing: readonly PendingImage[],
  incoming: readonly IncomingImage[],
  makeId: (index: number) => string,
): StageResult {
  const result = stageAttachments(existing, incoming, makeId);
  return {
    images: result.attachments.filter(isPendingImage),
    errors: result.errors,
  };
}

/** Stage already-host-validated `read_pdf_attachment` results (T115 picker). */
export function stageReadDocuments(
  existing: readonly PendingAttachment[],
  read: readonly ReadPdfAttachment[],
  makeId: (index: number) => string,
): AttachmentStageResult {
  return stageAttachments(
    existing,
    read.map((item) => ({
      media_type: PDF_MEDIA_TYPE,
      name: item.name,
      size: item.size,
      data: item.data,
    })),
    makeId,
  );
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

/**
 * T115: picker path for images that keeps any already staged images/PDFs and
 * returns the unified staged list. Same optimize-then-stage pipeline as
 * [`stageReadAttachmentFiles`], but preserves the mixed `PendingAttachment`
 * list for the composer.
 */
export async function stageReadImageAttachments(
  existing: readonly PendingAttachment[],
  read: readonly ReadImageAttachment[],
  makeId: (index: number) => string,
): Promise<AttachmentStageResult> {
  const optimized: StagedReadAttachment[] = [];
  for (const item of read) {
    optimized.push(await optimizeReadAttachment(item));
  }
  return stageAttachments(
    existing,
    optimized.map((item) => ({
      media_type: item.media_type,
      name: item.name,
      size: item.size,
      data: item.data,
      ...(item.optimization ? { optimization: item.optimization } : {}),
    })),
    makeId,
  );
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

/**
 * Read browser `File` objects (drop / paste / browser-preview picker) into
 * validated PDFs + short errors (T115). Type/size are checked before any read;
 * the base64 payload is sniffed for a `%PDF-` header; files are read one at a
 * time via FileReader so huge batches cannot lock the UI. No optimization:
 * PDF bytes are staged byte-identical.
 */
export async function readDocumentFiles(files: readonly File[]): Promise<{
  documents: IncomingDocument[];
  errors: string[];
}> {
  const documents: IncomingDocument[] = [];
  const errors: string[] = [];
  for (const file of files) {
    const mediaType = resolvePdfMime(file.type, file.name);
    if (mediaType === null) {
      errors.push(ATTACHMENT_ERRORS.type);
      continue;
    }
    const size = typeof file.size === 'number' ? file.size : 0;
    if (size <= 0) {
      errors.push(DOCUMENT_ERRORS.empty);
      continue;
    }
    if (size > MAX_PDF_BYTES) {
      errors.push(DOCUMENT_ERRORS.tooLarge);
      continue;
    }
    try {
      const dataUrl = await readFileAsDataUrl(file);
      const data = base64FromDataUrl(dataUrl);
      if (data === null) {
        errors.push(DOCUMENT_ERRORS.unreadable);
        continue;
      }
      if (!sniffBase64Pdf(data)) {
        errors.push(DOCUMENT_ERRORS.invalid);
        continue;
      }
      documents.push({
        media_type: 'application/pdf',
        name: displayDocumentName(file.name),
        size,
        data,
      });
    } catch {
      errors.push(DOCUMENT_ERRORS.unreadable);
    }
  }
  return { documents, errors: uniqueErrors(errors) };
}

/**
 * Read browser `File` objects of either kind in their original order: images
 * go through the T63 read/optimize pipeline, PDFs through the T115 document
 * reader. Unsupported files become one short type error (image-specific copy
 * for `image/*` types, generic attachment copy otherwise).
 */
export async function readAttachmentFiles(files: readonly File[]): Promise<{
  attachments: IncomingAttachment[];
  errors: string[];
}> {
  const attachments: IncomingAttachment[] = [];
  const errors: string[] = [];
  for (const file of files) {
    const declared = typeof file.type === 'string' ? file.type.trim().toLowerCase() : '';
    if (resolveImageMime(file.type, file.name) !== null) {
      const read = await readImageFiles([file]);
      attachments.push(...read.images);
      errors.push(...read.errors);
    } else if (resolvePdfMime(file.type, file.name) !== null) {
      const read = await readDocumentFiles([file]);
      attachments.push(...read.documents);
      errors.push(...read.errors);
    } else {
      errors.push(declared.startsWith('image/') ? IMAGE_ERRORS.type : ATTACHMENT_ERRORS.type);
    }
  }
  return { attachments, errors: uniqueErrors(errors) };
}

function remainingContext(files: readonly PendingAttachment[]) {
  return MAX_CONTEXT_BYTES - files.reduce((size, file) => size + (isPendingContext(file) ? file.size : 0), 0);
}

/** Explicit selections only. A host response can never change picker kind or
 * smuggle unreviewed fields into the pending tray. */
export function stageLocalContext(
  existing: readonly PendingAttachment[], file: ReadLocalContext, directory: boolean, makeId: () => string,
): AttachmentStageResult {
  const attachments = existing.slice();
  const error = contextError(file, directory);
  if (error) return { attachments, errors: [error] };
  if (existing.length >= MAX_ATTACHMENT_COUNT) return { attachments, errors: [ATTACHMENT_ERRORS.tooMany] };
  if (file.size > remainingContext(existing)) return { attachments, errors: [CONTEXT_ERRORS.size] };
  if (existing.reduce((size, item) => size + item.size, file.size) > MAX_TOTAL_ATTACHMENT_BYTES) {
    return { attachments, errors: [ATTACHMENT_ERRORS.totalTooLarge] };
  }
  const { media_type, name, data, size } = file;
  attachments.push({ id: makeId(), media_type, name, data, size });
  return { attachments, errors: [] };
}

/**
 * Read + stage mixed `File` objects in one step (the composer's drop / paste /
 * browser-picker path): combines read errors with staging errors (caps/total).
 */
export async function stageAttachmentFiles(
  existing: readonly PendingAttachment[],
  files: readonly File[],
  makeId: (index: number) => string,
  textDrop = false,
  inspect?: InspectRecording,
  current?: () => boolean,
): Promise<AttachmentStageResult> {
  let attachments = existing.slice();
  const errors: string[] = [];
  for (const [index, file] of files.entries()) {
    if (current && !current()) break;
    if (attachments.length >= MAX_ATTACHMENT_COUNT) {
      errors.push(ATTACHMENT_ERRORS.tooMany);
      break;
    }
    if (isRecordingFile(file)) {
      if (attachments.filter(isPendingRecording).length >= MAX_RECORDINGS) {
        errors.push(RECORDING_ERRORS.tooMany);
      } else if (file.size > MAX_RECORDING_BYTES) {
        errors.push(RECORDING_ERRORS.tooLarge);
      } else if (attachments.reduce((sum, item) => sum + item.size, file.size) > MAX_TOTAL_ATTACHMENT_BYTES) {
        errors.push(ATTACHMENT_ERRORS.totalTooLarge);
      } else {
        const read = await readRecordingFile(file, inspect, current);
        if (typeof read === 'string') errors.push(read);
        else {
          const staged = stageAttachments(attachments, [read], () => makeId(index));
          attachments = staged.attachments;
          errors.push(...staged.errors);
        }
      }
      continue;
    }
    if (textDrop && canReadTextDrop(file)) {
      const context = await readTextDrop(file, remainingContext(attachments));
      if (typeof context === 'string') errors.push(context);
      else {
        const staged = stageLocalContext(attachments, context, false, () => makeId(index));
        attachments = staged.attachments;
        errors.push(...staged.errors);
      }
      continue;
    }
    if (/^(?:audio|video)\//i.test(file.type)) {
      errors.push(RECORDING_ERRORS.type);
      continue;
    }
    const read = await readAttachmentFiles([file]);
    const staged = stageAttachments(attachments, read.attachments, () => makeId(index));
    attachments = staged.attachments;
    errors.push(...read.errors, ...staged.errors);
  }
  return { attachments, errors: uniqueErrors(errors) };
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

/** Items and FileList may wrap the same file in different JS objects.
 * Match across the two views one-for-one, never by name within a view.
 * This step reads no bytes and never consults string items or paths. */
export function transferFiles(transfer: FileTransferLike | null | undefined): File[] {
  if (!transfer || typeof File === 'undefined') return [];
  const files = new Set<File>();
  const listed = Array.from(transfer.files ?? []);
  const items = Array.from(transfer.items ?? []).filter(item => item?.kind === 'file');
  const mirrors = new Map<string, number>();
  const key = (file: File) => JSON.stringify([file.name, file.type, file.size, file.lastModified]);
  for (const [i, item] of items.entries()) {
    let file: File | null | undefined;
    try { file = item.getAsFile?.(); } catch { /* A protected item may still have a FileList entry. */ }
    if (!(file instanceof File) && listed.length === items.length) file = listed[i];
    if (!(file instanceof File) || files.has(file)) continue;
    files.add(file);
    const id = key(file);
    mirrors.set(id, (mirrors.get(id) ?? 0) + 1);
  }
  for (const file of listed) {
    if (!(file instanceof File)) continue;
    const id = key(file);
    const copies = mirrors.get(id) ?? 0;
    if (copies) mirrors.set(id, copies - 1);
    else files.add(file);
  }
  return [...files];
}

/** Whether a File looks like an image by declared MIME or filename extension. */
export function isImageFile(file: File): boolean {
  return normalizeImageMime(file.type) !== null || imageMimeFromName(file.name) !== null;
}

/** Whether a File looks like a PDF by declared MIME or filename extension (T115). */
export function isPdfFile(file: File): boolean {
  return resolvePdfMime(file.type, file.name) !== null;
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

/** The prompt editor can also accept explicit text files. Other form
 * controls retain the media-only behavior. Recordings require a drop or
 * picker and never grant permission through clipboard representations. */
export function clipboardAttachmentFiles(
  transfer: FileTransferLike | null | undefined,
  includeContext = false,
): File[] {
  return transferFiles(transfer).filter(file => !isRecordingFile(file) &&
    (isImageFile(file) || isPdfFile(file) || (includeContext && canReadTextDrop(file))));
}

/** Explicit file drops may also carry local UTF-8 text. */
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

type ComposerOrigin = { activeSessionId: string | null; workspacePath: string };

/** A pending file read or failed send belongs only to its original composer.
 * Two new threads have null IDs, so comparing IDs alone is insufficient. */
export function sameComposerOrigin(origin: ComposerOrigin, current: ComposerOrigin): boolean {
  return origin.activeSessionId === current.activeSessionId &&
    origin.workspacePath === current.workspacePath;
}
