import type { LocalContextInput, ReadLocalContext } from '../contract';
import { isRecordingFile } from './recordings';

export const MAX_CONTEXT_BYTES = 1024 * 1024;
const MAX_ENTRIES = 1000;
export const CONTEXT_ERRORS = {
  file: 'That file is not supported as text context.',
  directory: 'Could not read this folder listing.',
  changed: 'The active chat changed. Pick the attachment again.',
  busy: 'Another attachment picker is already open.',
  size: 'Text attachments can total at most 1 MiB.',
} as const;

export function contextPickError(reason: unknown) {
  return Object.values(CONTEXT_ERRORS).find((safe) => safe === reason) ??
    'Could not attach local context. Try choosing the file or folder again.';
}

export function isContextType(type: string): type is LocalContextInput['media_type'] {
  return type === 'text/plain' || type === 'text/x-directory-list';
}

const unsafeName = /[\/\\\p{Cc}\p{Cs}\u061c\u200b-\u200f\u2028-\u202e\u2066-\u2069\ufeff]/u;
const unsafeText = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\p{Cs}]/u;

function safeName(name: string) {
  return !!name && name !== '.' && name !== '..' && name === name.trim() &&
    name.length <= 400 && !unsafeName.test(name) && [...name].length <= 200;
}

// Rust compares valid UTF-8 in code point order. JS string comparison
// orders surrogate pairs by their first UTF-16 unit instead.
function before(a: string, b: string) {
  let i = 0;
  while (i < a.length && i < b.length) {
    const left = a.codePointAt(i)!;
    const right = b.codePointAt(i)!;
    if (left !== right) return left < right;
    i += left > 0xffff ? 2 : 1;
  }
  return a.length < b.length;
}

function validListing(text: string) {
  const lines = text.split('\n', MAX_ENTRIES + 1);
  return lines.length <= MAX_ENTRIES && lines.every((line, i) => {
    const entry = line.endsWith('/') ? line.slice(0, -1) : line;
    return !!entry && !entry.startsWith('.') && !unsafeName.test(entry) && (!i || before(lines[i - 1]!, line));
  });
}

export function contextError(file: ReadLocalContext, directory: boolean) {
  const error = directory ? CONTEXT_ERRORS.directory : CONTEXT_ERRORS.file;
  if (!file || file.media_type !== (directory ? 'text/x-directory-list' : 'text/plain') ||
      typeof file.name !== 'string' || !safeName(file.name) || typeof file.data !== 'string' ||
      !Number.isSafeInteger(file.size) || file.size < 1) return error;
  const body = file.data;
  if (body.length > MAX_CONTEXT_BYTES || file.size > MAX_CONTEXT_BYTES) return CONTEXT_ERRORS.size;
  if (new TextEncoder().encode(body).length !== file.size || unsafeText.test(body)) return error;
  if (directory) return validListing(body) ? undefined : error;
  if (!body.trim() || /^(?:%PDF-|GIF8[79]a)/.test(body) ||
      (body.startsWith('RIFF') && body.slice(8, 12) === 'WEBP')) return error;
}

/** A dropped File is an explicit byte source. Never reinterpret a paste, URL,
 * directory handle or failed image/PDF as a grant to read a local path. */
export function canReadTextDrop(file: File) {
  if (!file || typeof file.name !== 'string' || typeof file.type !== 'string' || isRecordingFile(file)) return false;
  const mime = file.type.toLowerCase().split(';', 1)[0].trim();
  if (/\.(?:pdf|png|gif|webp|jpe?g|svg|bmp|avif|heic|tiff?)$/i.test(file.name)) return false;
  // Browsers may classify .ts source as a transport stream. It still has
  // to pass strict text decoding, control and byte checks.
  if (mime === 'video/mp2t' && /\.ts$/i.test(file.name)) return true;
  return !mime || mime.startsWith('text/') || mime === 'application/octet-stream' ||
    /^application\/(?:[a-z0-9._-]+\+)?(?:json|xml|javascript|x-javascript|typescript|x-sh|sql|toml|yaml|x-yaml)$/i.test(mime);
}

export async function readTextDrop(file: File, remaining: number): Promise<ReadLocalContext | string> {
  if (!canReadTextDrop(file) || !Number.isSafeInteger(file.size) || file.size <= 0) return CONTEXT_ERRORS.file;
  if (file.size > Math.min(remaining, MAX_CONTEXT_BYTES)) return CONTEXT_ERRORS.size;
  try {
    const bytes = await file.arrayBuffer();
    if (bytes.byteLength !== file.size) return CONTEXT_ERRORS.file;
    const data = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
    const base = file.name.split(/[\\/]/).at(-1)?.trim() ?? '';
    const name = safeName(base) ? base : 'context.txt';
    return { media_type: 'text/plain', name, data, size: file.size };
  } catch {
    return CONTEXT_ERRORS.file;
  }
}
