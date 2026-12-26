import { validNativeTicket, type ReviewFile, type SessionReview, type WorkspaceMedia } from '../contract';
import { MAX_IMAGE_BYTES } from './attachments';
import { nativeBase64Decoder, sniffImageBytes, staticImageSize } from './imageContainer';
import { reviewLocation, type ReviewView } from './reviewFileMemory';
import { untrackedPath } from './reviewUntracked';
import { visibleWorkspacePath } from './visiblePath';

export function reviewImageMime(path: string) {
  return /\.png$/i.test(path) ? 'image/png' : /\.jpe?g$/i.test(path) ? 'image/jpeg' :
    /\.gif$/i.test(path) ? 'image/gif' : /\.webp$/i.test(path) ? 'image/webp' : null;
}

function visible(root: string, path: string) {
  return untrackedPath(path, false) && visibleWorkspacePath(root, path) &&
    !/[#%]|\p{Default_Ignorable_Code_Point}/u.test(path);
}

/** The row must belong to this exact, complete native review. Paths in a
 * rendered diff, historical side, search result or DOM are never targets. */
export function reviewImageTarget(view: ReviewView, review: SessionReview, file: ReviewFile) {
  const root = view.owner.workspace;
  const ticket = review.review_ticket;
  if (!validNativeTicket(ticket) || view.source !== 'uncommitted' || view.base !== null || view.whitespace ||
      review.ignore_whitespace !== false || !reviewLocation(view, review, true) || review.baseline !== null ||
      !Array.isArray(review.files) || review.files.length > 200 ||
      review.totals?.truncated !== false || review.totals.files !== review.files.length ||
      file.binary !== true || file.truncated !== false || file.diff !== '' || file.additions !== 0 || file.deletions !== 0 ||
      !review.files.includes(file) || !visible(root, file.path)) return null;
  const mime = reviewImageMime(file.path);
  if (!mime || !['added', 'modified', 'renamed'].includes(file.status)) return null;
  if (file.status === 'renamed'
    ? !file.old_path || file.path === file.old_path || !visible(root, file.old_path)
    : file.old_path != null) return null;
  const matches = review.files.filter(row => row.path === file.path || row.old_path === file.path ||
    (file.old_path && (row.path === file.old_path || row.old_path === file.old_path)));
  if (matches.length !== 1 || matches[0] !== file || review.files.some(row => row.truncated !== false)) return null;
  return { ticket, path: file.path, status: file.status, old: file.old_path ?? null, mime };
}

export type ReviewImageTarget = NonNullable<ReturnType<typeof reviewImageTarget>>;

const pixels = 16 * 1024 * 1024;
const edge = 8192;

/** Budget the logical canvas, not only each compressed GIF rectangle.
 * Skip color tables and sub-blocks, leaving decompression to the WebView. */
function gifSize(bytes: Uint8Array) {
  if (bytes.length < 14 || sniffImageBytes(bytes) !== 'image/gif') return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const word = (offset: number) => view.getUint16(offset, true);
  const table = (flags: number) => flags & 128 ? 6 << (flags & 7) : 0;
  const width = word(6);
  const height = word(8);
  let offset = 13 + table(bytes[10]);
  let frames = 0;
  let blocks = 0;
  while (offset < bytes.length && ++blocks <= 65536) {
    const block = bytes[offset++];
    if (block === 0x3b) return frames && offset === bytes.length ? { width, height } : null;
    if (block === 0x21) {
      offset++; // extension label
    } else if (block === 0x2c && offset + 9 < bytes.length) {
      if (!word(offset + 4) || !word(offset + 6) || word(offset) + word(offset + 4) > width ||
          word(offset + 2) + word(offset + 6) > height || ++frames > 256 || frames * width * height > pixels) return null;
      offset += 9 + table(bytes[offset + 8]);
      if (offset >= bytes.length || bytes[offset] < 2 || bytes[offset] > 8) return null;
      offset++; // LZW minimum code size
    } else return null;
    while (offset < bytes.length && bytes[offset]) {
      if (++blocks > 65536) return null;
      offset += bytes[offset] + 1;
    }
    offset++; // terminating zero
  }
  return null;
}

/** No URL exists until the body is bounded and matches the visible path,
 * extension, signature, byte length and decoded frame budget. */
export function reviewRaster(media: WorkspaceMedia, target: ReviewImageTarget) {
  if (!media || media.path !== target.path || media.name !== target.path.split('/').at(-1) ||
      media.mime !== target.mime || !Number.isSafeInteger(media.bytes) || media.bytes <= 0 ||
      media.bytes > MAX_IMAGE_BYTES || typeof media.base64 !== 'string' ||
      media.base64.length !== Math.ceil(media.bytes / 3) * 4 || !/^[A-Za-z0-9+/]+={0,2}$/.test(media.base64)) return null;
  try {
    const decode = nativeBase64Decoder();
    const bytes = decode ? decode(media.base64) : Uint8Array.from(atob(media.base64), ch => ch.charCodeAt(0));
    if (bytes.length !== media.bytes) return null;
    const size = target.mime === 'image/gif' ? gifSize(bytes) :
      staticImageSize(bytes, target.mime, { allowExif: true });
    if (!size || !size.width || !size.height || size.width > edge || size.height > edge ||
        size.width * size.height > pixels) return null;
    return { blob: new Blob([bytes], { type: target.mime }), size };
  } catch {
    return null;
  }
}
