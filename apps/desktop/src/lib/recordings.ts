import type { AttachmentInput, ReadRecordingAttachment, RecordingDetails } from '../contract';

// Native validation inspects the container tracks, not the browser's MIME
// hint. A microphone capture saved with .webm may be audio only.
const formats = {
  'audio/wav': 'wav', 'audio/mpeg': 'mp3', 'audio/mp4': 'm4a', 'audio/ogg': 'ogg',
  'audio/webm': 'weba', 'audio/flac': 'flac', 'video/webm': 'webm', 'video/mp4': 'mp4',
  'video/quicktime': 'mov',
} as const;
export type RecordingMime = keyof typeof formats;
export const RECORDING_EXTENSIONS: string[] = [...Object.values(formats), 'm4v'];
export const MAX_RECORDINGS = 4;
export const MAX_RECORDING_BYTES = 16 * 1024 * 1024;

export const RECORDING_ERRORS = {
  type: 'Choose a supported audio or video file.',
  invalid: 'Could not read that recording.',
  tooLarge: 'This recording exceeds the 16 MiB limit.',
  tooMany: 'Attach at most 4 recordings per message.',
  unsupported: 'This model does not support that recording.',
  native: 'Open TruongCode for desktop to verify and attach audio or video.',
} as const;

export function recordingError(reason: unknown) {
  for (const error of Object.values(RECORDING_ERRORS)) if (reason === error) return error;
  return RECORDING_ERRORS.invalid;
}

export function recordingMime(mime: unknown): mime is RecordingMime {
  return typeof mime === 'string' && Object.hasOwn(formats, mime);
}

export function recordingKind(mime: RecordingMime) {
  return mime.startsWith('audio/') ? 'audio' : 'video';
}

export function recordingLabel(mime: RecordingMime) {
  return recordingKind(mime) === 'audio' ? 'Audio' : 'Video';
}

export function recordingName(mime: RecordingMime, name?: string | null) {
  const fallback = recordingKind(mime) + '.' + formats[mime];
  if (typeof name !== 'string' || /:\/\/|^\s*(?:data|blob|file):/i.test(name)) return fallback;
  const leaf = name.split(/[\\/]/).at(-1) ?? '';
  const clean = Array.from(leaf.replace(/[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/g, ''))
    .slice(0, 120).join('').trim();
  return !clean || clean === '.' || clean === '..' ? fallback : clean;
}

function extension(name: string) {
  return /\.([a-z0-9]+)$/i.exec(name)?.[1].toLowerCase();
}

export function isRecordingFile(file: File) {
  return RECORDING_EXTENSIONS.includes(extension(file.name) ?? '');
}

/** Constant memory validation for the native wire. Container validation
 * remains in the host, both at selection time and before any send. */
export function recordingBytes(data: unknown) {
  if (typeof data !== 'string' || !data || data.length > Math.ceil(MAX_RECORDING_BYTES / 3) * 4 ||
      data.length % 4 || /[^A-Za-z0-9+/]/.test(data.slice(0, -4))) return 0;
  try {
    const tail = data.slice(-4);
    const bytes = atob(tail);
    return btoa(bytes) === tail ? data.length / 4 * 3 - 3 + bytes.length : 0;
  } catch {
    return 0;
  }
}

export function recordingDetails(mime: unknown, name: unknown, size: number, data: unknown): ReadRecordingAttachment | string {
  if (!recordingMime(mime)) return RECORDING_ERRORS.type;
  if (size > MAX_RECORDING_BYTES) return RECORDING_ERRORS.tooLarge;
  if (typeof data !== 'string' || !Number.isSafeInteger(size) || size < 1 || size !== recordingBytes(data) ||
      typeof name !== 'string' || (extension(name) === 'm4v' && mime !== 'video/mp4')) return RECORDING_ERRORS.invalid;
  return { media_type: mime, name: recordingName(mime, name), size, data };
}

export type InspectRecording = (name: string, data: string) => Promise<RecordingDetails>;

export async function readRecordingFile(
  file: File, inspect?: InspectRecording, current?: () => boolean,
): Promise<ReadRecordingAttachment | string> {
  if (!inspect) return RECORDING_ERRORS.native;
  if (!isRecordingFile(file) || /[\\/]/.test(file.name)) return RECORDING_ERRORS.type;
  if (file.size > MAX_RECORDING_BYTES) return RECORDING_ERRORS.tooLarge;
  if (!Number.isSafeInteger(file.size) || file.size < 1) return RECORDING_ERRORS.invalid;
  try {
    // Encode complete groups of three bytes. Never create a playable URL,
    // attach a media element or ask the webview to decode the file.
    const bytes = new Uint8Array(await file.arrayBuffer());
    if (bytes.length !== file.size || (current && !current())) return RECORDING_ERRORS.invalid;
    const chunks: string[] = [];
    for (let i = 0; i < bytes.length; i += 24576) {
      chunks.push(btoa(String.fromCharCode(...bytes.subarray(i, i + 24576))));
    }
    const data = chunks.join('');
    const { media_type, size, name } = await inspect(file.name, data);
    const suffix = extension(file.name);
    if (!recordingMime(media_type) || size !== file.size || name !== recordingName(media_type, file.name) ||
        (suffix !== formats[media_type] &&
         !(media_type === 'video/mp4' && suffix === 'm4v') &&
         !(media_type === 'audio/webm' && suffix === 'webm'))) return RECORDING_ERRORS.invalid;
    return { media_type, name, size, data };
  } catch (reason) {
    return recordingError(reason);
  }
}

// The normal transcript receives a digest, never the recording. Verify the
// exact canonical bytes before reattaching or matching a pending request.
export async function attachmentDigest(data: string) {
  try {
    const digest = await globalThis.crypto.subtle.digest('SHA-256', new TextEncoder().encode(data));
    return digest.byteLength === 32
      ? Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, '0')).join('')
      : null;
  } catch {
    return null;
  }
}

export async function recordingProofs(files: readonly AttachmentInput[]) {
  const proofs = new Map<AttachmentInput, string>();
  for (const file of files) {
    if (!recordingMime(file.media_type)) continue;
    const digest = await attachmentDigest(file.data);
    if (digest) proofs.set(file, digest);
  }
  return proofs;
}
