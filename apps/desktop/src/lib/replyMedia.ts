import { readWorkspaceMedia, type ReadRecordingAttachment, type WorkspaceMedia } from '../contract';
import { nativeBase64Decoder } from './imageContainer';
import { leaveNativeVideo } from './fileVideo';
import type { ImageDocument } from './markdownImage';
import { recordingDetails, type RecordingMime } from './recordings';
import { visibleWorkspacePath } from './visiblePath';
import { windowVisible } from './visibility';
import { validAccessWorkspace } from './workspaceAccess';

const formats = new Map<string, RecordingMime>([
  ['wav', 'audio/wav'], ['mp3', 'audio/mpeg'], ['m4a', 'audio/mp4'], ['ogg', 'audio/ogg'],
  ['flac', 'audio/flac'], ['mp4', 'video/mp4'], ['m4v', 'video/mp4'],
  ['webm', 'video/webm'], ['mov', 'video/quicktime'],
]);
const maxRows = 8;

interface Mention {
  path: string;
  mime: RecordingMime;
  text: string;
  linked?: boolean;
}

export interface ReplyClip extends Mention {
  owner: ImageDocument;
  source: HTMLElement;
}

/** A stored user attachment has no local path or Open file capability. */
export interface SavedClip {
  name: string;
  mime: RecordingMime;
  current(anchor: HTMLElement): boolean;
  read(current: () => boolean): Promise<Blob | undefined>;
}

/** Keep the literal source for display and revalidation. The host accepts
 * slash-relative paths, including on Windows. A backslash on a POSIX root
 * could instead be a literal filename character. */
export function relativeMediaPath(workspace: string, text: string) {
  if (text.length > 512) return;
  if (text.includes('\\')) {
    if (text.includes('/') || !/^(?:[a-z]:\/|\/\/)/i.test(workspace) || !validAccessWorkspace(workspace)) return;
    text = text.replaceAll('\\', '/');
  }
  const path = text.startsWith('./') ? text.slice(2) : text;
  if (path.startsWith('/') || path.includes('//') || /(^|\/)[.-]|\.(?:secret|secrets)(?:[./]|$)/i.test(path)) return;
  if (/^[\p{L}\p{M}\p{N}\p{Extended_Pictographic}_.\/-]+$/u.test(path)) return path;
}

export function clipMention(workspace: string, text: string): Mention | undefined {
  if (text.length > 512) return;
  const extension = /\.([a-z0-9]{3,4})$/i.exec(text)?.[1];
  const mime = extension && formats.get(extension.toLowerCase());
  const path = mime && relativeMediaPath(workspace, text);
  if (!mime || !path || !visibleWorkspacePath(workspace, path)) return;
  return { path, mime, text };
}

/** Collect only actual inline code or stand-alone links in rendered prose.
 * An index in the sanitized markup cannot supply or replace a file path. */
export function clipPlan(workspace: string) {
  const entries: Mention[] = [];
  let remaining = 128;
  return {
    entries,
    add(text: string, linked = false) {
      if (remaining-- <= 0 || entries.length >= 24) return null;
      const item = clipMention(workspace, text);
      if (!item) return null;
      if (linked) item.linked = true;
      return entries.push(item) - 1;
    },
  };
}

const hidden = '[hidden],[inert],[aria-hidden="true"],details:not([open])';

function visible(item: ReplyClip) {
  const { source } = item;
  if (!source.isConnected || source.closest('button,a,pre,del,[data-md-mermaid],' + hidden)) return false;
  if (!item.linked) return source.tagName === 'CODE' && source.textContent === item.text;
  // The original button must remain a visible, independent Open action.
  // Match it to the lexer entry; never derive an IPC argument from DOM.
  const link = source.previousElementSibling;
  return source.matches('.md-body > p > span, .md-segment > p > span') &&
    link instanceof HTMLButtonElement && link.matches('.md-reply-link:enabled') &&
    link.dataset.replyLink === item.text && !link.matches(hidden) && !link.querySelector(hidden) &&
    !!link.textContent?.trim() && !/[\p{Cc}\p{Cf}]/u.test(link.textContent);
}

/** One ordered list per reply, across text blocks and diagram splits. Only
 * mounted, visible prose contributes. A collapsed progress block never binds. */
export function replyClipIndex() {
  const sections = new Map<number, ReplyClip[]>();
  const listeners = new Set<() => void>();
  let snapshot: ReplyClip[] = [];
  function update() {
    const unique = new Map<string, ReplyClip>();
    for (const [, rows] of [...sections].sort(([a], [b]) => a - b)) {
      for (const row of rows) {
        const old = unique.get(row.path);
        if (!old ? unique.size < maxRows : row.linked && !old.linked) unique.set(row.path, row);
      }
    }
    snapshot = [...unique.values()];
    listeners.forEach(listener => listener());
  }
  return {
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    snapshot: () => snapshot,
    bind(order: number, owner: ImageDocument, root: HTMLElement, entries: Mention[]) {
      const nodes = Array.from(root.querySelectorAll<HTMLElement>('[data-md-clip]'));
      if (nodes.length !== entries.length || nodes.some((node, i) => node.dataset.mdClip !== String(i))) return;
      const rows = entries.map((item, i) => ({ ...item, owner, source: nodes[i]! })).filter(visible);
      if (!rows.length) return;
      sections.set(order, rows);
      update();
      return () => {
        if (sections.get(order) === rows) {
          sections.delete(order);
          update();
        }
      };
    },
  };
}

/** read_workspace_media verifies file signatures and workspace containment.
 * Require the exact expected envelope again before creating a local object
 * URL. recordingDetails enforces a canonical payload of at most 16 MiB. */
export function clipBlob(item: Mention, value: WorkspaceMedia) {
  if (!value || value.path !== item.path || value.name !== item.path.split('/').pop() ||
      value.mime !== item.mime) return;
  const recording = recordingDetails(value.mime, value.name, value.bytes, value.base64);
  if (typeof recording === 'string') return;
  return recordingBlob(recording);
}

/** Both paths validate recordingDetails before decoding a bounded payload. */
export function recordingBlob(recording: ReadRecordingAttachment) {
  try {
    const decode = nativeBase64Decoder();
    const data = decode ? decode(recording.data) : Uint8Array.from(atob(recording.data), c => c.charCodeAt(0));
    if (data.length === recording.size) return new Blob([data], { type: recording.media_type });
  } catch { /* Invalid payload. Never fall back to a remote source. */ }
}

/** A transcript owns at most one pending read and one player. An explicit
 * switch releases the old decoder before asking for another file. */
export function replyMediaSlot() {
  let active: { verify: () => void; close: () => void } | undefined;
  let reading = false;
  return {
    verify() { active?.verify(); },
    claim(next: NonNullable<typeof active>) {
      if (reading) return;
      active?.close();
      reading = true;
      active = next;
      return () => { reading = false; };
    },
    release(entry: NonNullable<typeof active>) {
      if (active === entry) active = undefined;
    },
  };
}

export type ReplyMediaSlot = ReturnType<typeof replyMediaSlot>;

export function clipSession(slot: ReplyMediaSlot, item: ReplyClip | SavedClip, refresh: () => void) {
  let state: 'idle' | 'loading' | 'ready' | 'error' = 'idle';
  let blob: Blob | undefined;
  let url: string | undefined;
  let anchor: HTMLElement | undefined;
  let player: HTMLMediaElement | null = null;
  const valid = (element?: HTMLElement) => !!element && windowVisible() &&
    ('read' in item ? item.current(element) : visible(item) && item.owner.current(element));
  function releaseMedia() {
    if (player) {
      if (!player.paused) player.pause();
      if (player instanceof HTMLVideoElement) leaveNativeVideo(player);
      if (player.srcObject) player.srcObject = null;
      player.removeAttribute('src');
      player.load();
      player = null;
    }
    if (url) URL.revokeObjectURL(url);
    url = undefined;
  }
  function stop(next: 'idle' | 'error' = 'idle') {
    slot.release(entry);
    anchor = undefined;
    blob = undefined;
    releaseMedia();
    state = next;
  }
  function close() {
    stop();
    refresh();
  }
  function bound(node: HTMLMediaElement) {
    return node === player && !!blob && (url
      ? !node.srcObject && node.src === url
      : node.srcObject === blob && !node.hasAttribute('src'));
  }
  function verify() {
    if (anchor && (!valid(anchor) || (player && !bound(player)))) close();
  }
  const entry = { verify, close };
  return {
    get state() { return state; },
    get blob() { return blob; },
    get url() { return url; },
    bind(node: HTMLMediaElement | null) {
      if (player === node) return;
      releaseMedia();
      if (!node || !blob) return;
      if (!valid(anchor)) return close();
      player = node;
      // WebKit can consume the local Blob directly. This avoids a late
      // byte-range request for a revoked URL when leaving native fullscreen.
      if ('srcObject' in node) {
        try {
          node.srcObject = blob;
          if (node.srcObject === blob) return;
        } catch { /* Some WebViews accept only MediaStream here. */ }
      }
      try {
        if (node.srcObject) node.srcObject = null;
        url = URL.createObjectURL(blob);
        node.src = url;
      } catch {
        stop('error');
        refresh();
      }
    },
    close, verify, valid, bound,
    dispose() { stop(); },
    fail(source: Blob) {
      if (blob !== source) return;
      stop('error');
      refresh();
    },
    async load(button: HTMLElement, row: HTMLElement) {
      if (anchor || !valid(button) || !row.contains(button)) return;
      const done = slot.claim(entry);
      if (!done) {
        state = 'error';
        refresh();
        return;
      }
      state = 'loading';
      anchor = button;
      refresh();
      try {
        const current = () => anchor === button && valid(button);
        if ('read' in item) {
          const data = await item.read(current);
          if (!current()) return;
          blob = data;
        } else {
          const result = await readWorkspaceMedia(item.path, item.owner.workspace);
          if (!current()) return;
          blob = clipBlob(item, result);
        }
        if (!blob) return;
        state = 'ready';
        anchor = row;
      } catch { /* Keep host paths and errors out of the transcript. */ }
      finally {
        done();
        if (anchor) {
          if (!valid(anchor)) stop();
          else if (!blob) stop('error');
          refresh();
        }
      }
    },
  };
}
