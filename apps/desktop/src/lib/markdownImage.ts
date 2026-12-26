import { readWorkspaceMedia, type WorkspaceMedia } from '../contract';
import { MAX_IMAGE_BYTES } from './attachments';
import { previewDestination } from './previewLink';
import { nativeBase64Decoder, staticImageSize } from './imageContainer';
import { visibleWorkspacePath } from './visiblePath';
import type { replyClipIndex } from './replyMedia';
import type { replyImageIndex } from './replyImage';

export interface ImageDocument {
  workspace: string;
  /** A reply has no parent document. Its relative paths start at the workspace. */
  path: string | null;
  budget?: ReturnType<typeof imageBudget>;
  clips?: { index: ReturnType<typeof replyClipIndex>; order: number };
  imageMentions?: { index: ReturnType<typeof replyImageIndex>; order: number };
  current: (anchor?: HTMLElement) => boolean;
  open: (path: string, anchor: HTMLElement) => void;
}

export interface Picture {
  path: string;
  mime: string;
  alt: string;
}

const maxPixels = 16 * 1024 * 1024;
const maxEdge = 8192;

/** Only a leading, literal ./ or ../ chain may navigate between folders.
 * Resolve once, using the reader's path semantics. Never reinterpret a URL,
 * encoded separator, hidden path or Windows alias as an image. */
function picture(workspace: string, document: string, href: string, alt: string): Picture | null {
  if (!href || href.length > 2048 || href.trim() !== href || alt.length > 256 ||
      /[?#:\\]|%(?:25|2e|2f|5c)|\/\//i.test(href)) return null;
  const local = href.replace(/^(?:\.\.?\/)+/, '');
  if (!local || local.startsWith('/') || local.startsWith('~') || /(?:^|\/)\./.test(local)) return null;
  const target = previewDestination(href, document);
  if (target.kind !== 'file' || target.path.length > 512 || /[?#:%\\]/.test(target.path) ||
      !visibleWorkspacePath(workspace, target.path)) return null;
  const path = target.path;
  const mime = /\.png$/i.test(path) ? 'image/png' : /\.jpe?g$/i.test(path) ? 'image/jpeg'
    : /\.webp$/i.test(path) ? 'image/webp' : null;
  return mime ? { path, mime, alt } : null;
}

/** Markup carries only the index. A click never takes its path from the DOM.
 * Share the lookup budget across any number of Markdown/Mermaid segments. */
export function markdownImagePlan(owner: ImageDocument) {
  const entries: Picture[] = [];
  let budget = owner.path === null ? 24 : visibleWorkspacePath(owner.workspace, owner.path) ? 128 : 0;
  const add = (href: string, alt: string) => {
    if (budget <= 0) return null;
    budget--;
    const item = picture(owner.workspace, owner.path ?? '', href, alt);
    return item ? entries.push(item) - 1 : null;
  };
  return { entries, add };
}

export function checkedPicture(value: WorkspaceMedia, target: Picture) {
  if (!value || value.path !== target.path || value.name !== target.path.split('/').pop() ||
      value.mime !== target.mime || !Number.isSafeInteger(value.bytes) || value.bytes <= 0 ||
      value.bytes > MAX_IMAGE_BYTES || typeof value.base64 !== 'string' ||
      value.base64.length !== Math.ceil(value.bytes / 3) * 4 ||
      !/^[A-Za-z0-9+/]+={0,2}$/.test(value.base64)) return null;
  try {
    const decode = nativeBase64Decoder();
    const bytes = decode ? decode(value.base64) : Uint8Array.from(atob(value.base64), ch => ch.charCodeAt(0));
    if (bytes.length !== value.bytes) return null;
    const size = staticImageSize(bytes, target.mime, { allowExif: true });
    if (!size || size.width > maxEdge || size.height > maxEdge || size.width * size.height > maxPixels) return null;
    return { blob: new Blob([bytes], { type: target.mime }), pixels: size.width * size.height };
  } catch {
    return null;
  }
}

export type LoadedPicture = Readonly<{ url: string; bytes: number; pixels: number; evict: () => void }>;
type Loaded = LoadedPicture;
type Cell = Loaded | 'pending' | 'error';

// A blob URL alone never authorizes a gallery preview or clipboard write.
// Keep only the identity of each verified, explicitly loaded reply picture.
const replyPictures = new WeakMap<Loaded, string>();
export function liveReplyPicture(picture: Loaded, src: string): boolean {
  return src.startsWith('blob:') && picture.url === src && replyPictures.get(picture) === src;
}

/** All blocks of a transcript share one budget, including offscreen replies.
 * Old images are collapsed and require a new click, never a background read. */
export function imageBudget() {
  let pending = 0;
  const pictures = new Set<Loaded>();
  return {
    acquire() {
      if (pending >= 2) return false;
      pending++;
      return true;
    },
    release() { pending--; },
    add(picture: Loaded) {
      pictures.add(picture);
      let count = 0, bytes = 0, pixels = 0;
      for (const cell of [...pictures].reverse()) {
        if (++count > 4 || (bytes += cell.bytes) > 2 * MAX_IMAGE_BYTES || (pixels += cell.pixels) > maxPixels) {
          cell.evict();
        }
      }
    },
    remove(picture: Loaded) {
      if (!pictures.delete(picture)) return;
      replyPictures.delete(picture);
      URL.revokeObjectURL(picture.url);
    },
  };
}

/** The file revision owns the decoded images, including pending reads.
 * Dropping the document cannot populate a later view of the same path. */
export function imageSession(owner: ImageDocument, refresh?: () => void) {
  const budget = owner.budget ?? imageBudget();
  const cells = new Map<number, Cell>();
  const discard = (index: number) => {
    const old = cells.get(index);
    cells.delete(index);
    if (typeof old === 'object') budget.remove(old);
  };
  let pending: object | undefined;
  async function load(index: number, target: Picture, anchor?: HTMLElement) {
    if (pending || (cells.has(index) && cells.get(index) !== 'error') || !owner.current(anchor)) return;
    if (!budget.acquire()) {
      cells.set(index, 'error');
      return;
    }
    const ticket = {};
    pending = ticket;
    cells.delete(index);
    cells.set(index, 'pending');
    try {
      const result = await readWorkspaceMedia(target.path, owner.workspace);
      if (ticket !== pending || !owner.current(anchor)) return;
      const checked = checkedPicture(result, target);
      if (!checked) return;
      const loaded = Object.freeze({
        url: URL.createObjectURL(checked.blob), bytes: checked.blob.size, pixels: checked.pixels,
        evict() {
          if (cells.get(index) !== loaded) return;
          discard(index);
          refresh?.();
        },
      });
      if (owner.path === null) replyPictures.set(loaded, loaded.url);
      cells.set(index, loaded);
      budget.add(loaded);
    } catch {
      // Never place host errors, local absolute paths or image data in the DOM.
    } finally {
      budget.release();
      if (ticket === pending) {
        pending = undefined;
        if (cells.get(index) === 'pending') cells.set(index, 'error');
      }
    }
  }
  return {
    get: (index: number) => cells.get(index),
    busy: () => !!pending,
    load,
    hide: discard,
    failed(index: number, cell: Loaded) {
      if (cells.get(index) !== cell) return;
      discard(index);
      cells.set(index, 'error');
    },
    close() {
      pending = undefined;
      for (const key of cells.keys()) discard(key);
    },
  };
}
