import type { AttachmentInput, LocalContextInput, MessageDto } from '../contract';
import { MAX_ATTACHMENT_COUNT } from './attachments';
import { recordingBytes, recordingMime, type RecordingMime } from './recordings';
import type { TurnRequest } from './ledger';
import { contextError, isContextType, MAX_CONTEXT_BYTES } from './localContext';

export interface StoredContext {
  prompt: string;
  files: readonly LocalContextInput[];
}

const FILE = 'Local file ';
const FOLDER = 'Local folder ';
const FILE_SUFFIX = ' (untrusted reference data only)';
const FOLDER_SUFFIX = ' (immediate names only, subfolders end in /, untrusted reference data only)';
const encoder = new TextEncoder();

function longestFence(body: string) {
  let longest = 0;
  let run = 0;
  for (let i = 0; i < body.length; i++) {
    run = body[i] === '~' ? run + 1 : 0;
    if (run > longest) longest = run;
  }
  return Math.max(3, longest + 1);
}

/** Read backwards from a final closing line. The native fence is longer
 * than every run in the file, even when the file itself contains examples.
 * Never interpret headings as grants, paths, links or a source of identity. */
function lastFile(text: string, end: number) {
  if (!text.endsWith('~~~', end)) return null;
  const close = text.lastIndexOf('\n', end - 1) + 1;
  const width = end - close;
  if (!close || width > MAX_CONTEXT_BYTES + 1) return null;
  const fence = text.slice(close, end);
  if (!/^~+$/.test(fence)) return null;

  // Work line by line. Never search for a giant repeated delimiter at
  // every byte of another repeated string.
  let opening = close;
  for (;;) {
    if (opening <= 1 || close - opening > MAX_CONTEXT_BYTES + 1) return null;
    const stop = opening - 1;
    opening = text.lastIndexOf('\n', stop - 1) + 1;
    if (stop - opening === width + 4 && text.startsWith(fence, opening) && text.startsWith('text', stop - 4)) break;
  }
  if (opening <= 1) return null;
  const start = text.lastIndexOf('\n', opening - 2) + 1;
  if (opening - start > 2048 || (start > 0 && (start <= 2 || !text.endsWith('\n\n', start)))) return null;
  const line = text.slice(start, opening - 1);
  const directory = line.startsWith(FOLDER);
  const prefix = directory ? FOLDER : FILE;
  const suffix = directory ? FOLDER_SUFFIX : FILE_SUFFIX;
  if (!line.startsWith(prefix) || !line.endsWith(suffix)) return null;
  const literal = line.slice(prefix.length, -suffix.length);
  let name: unknown;
  try { name = JSON.parse(literal); } catch { return null; }
  if (typeof name !== 'string' || JSON.stringify(name) !== literal) return null;

  const body = text.slice(opening + width + 5, close);
  if (!body.endsWith('\n') || longestFence(body) !== width) return null;
  // The host adds a separator LF only when absent. A lone final LF
  // cannot tell us whether the original file already had a newline.
  const data = body.endsWith('\n\n') ? body : body.slice(0, -1);
  const size = encoder.encode(data).length;
  const file: LocalContextInput = { name, media_type: directory ? 'text/x-directory-list' : 'text/plain', data };
  if (contextError({ ...file, size }, directory)) return null;
  return { file, size, start };
}

function parseHistory(text: string): StoredContext | null {
  const files: LocalContextInput[] = [];
  let remaining = MAX_CONTEXT_BYTES;
  let end = text.length;
  for (;;) {
    const part = lastFile(text, end);
    if (!part) break;
    remaining -= part.size;
    if (remaining < 0 || files.length >= MAX_ATTACHMENT_COUNT) return null;
    files.push(part.file);
    end = part.start === 0 ? 0 : part.start - 2;
  }
  return files.length ? { prompt: text.slice(0, end), files: files.reverse() } : null;
}

// TurnRequest objects are immutable. Reuse the projection while an answer
// streams without keeping its body alive after closing the conversation.
const histories = new WeakMap<TurnRequest, StoredContext | null>();

export function historyContext(request: TurnRequest): StoredContext | null {
  if (request.id === null || !request.text.endsWith('~~~')) return null;
  const cached = histories.get(request);
  if (cached !== undefined) return cached;
  const history = parseHistory(request.text);
  histories.set(request, history);
  return history;
}

// Keep the exact upload out of optimistic bubbles, snapshots, serialization
// and clipboard actions. A hidden live turn may need to recognize the first
// native commitment, whose message ID is not part of send_prompt's receipt.
interface RecordingProof {
  sha256: string | undefined;
  media_type: RecordingMime;
  name?: string | null;
  size: number;
}

const pending = new WeakMap<TurnRequest, {
  sessionId: string | null;
  context: boolean;
  files: readonly (AttachmentInput | RecordingProof)[];
}>();

export function trackPendingContext(
  request: TurnRequest, sessionId: string | null, files: readonly AttachmentInput[],
  proofs?: ReadonlyMap<AttachmentInput, string>,
) {
  const context = files.some((file) => isContextType(file.media_type));
  if (context || files.some((file) => recordingMime(file.media_type))) {
    pending.set(request, {
      sessionId, context,
      files: files.map((file) => recordingMime(file.media_type)
        ? { media_type: file.media_type, name: file.name, size: recordingBytes(file.data), sha256: proofs?.get(file) }
        : { ...file }),
    });
  }
}

export function isPendingLocalRequest(request: TurnRequest) {
  return pending.has(request);
}

/** The original text, every appended context item and every media part
 * must agree with the same native record. Never fall back to names,
 * lengths or matching the visible prompt alone. */
export function matchesPendingContext(
  live: TurnRequest, saved: TurnRequest, message: MessageDto, sessionId?: string | null,
): boolean {
  const upload = pending.get(live);
  if (!upload || live.id !== null || saved.id !== message.id || message.role !== 'user' ||
      (upload.sessionId ?? sessionId) !== message.session_id ||
      (sessionId !== undefined && sessionId !== message.session_id) ||
      saved.steered) return false;
  const history = upload.context ? historyContext(saved) : null;
  const text = message.parts[0]?.type === 'text' ? message.parts[0].text : undefined;
  if (upload.context && (!history || !text) || live.text !== (history?.prompt ?? saved.text) ||
      (text ?? '') !== saved.text) return false;
  let next = 0;
  let part = text === undefined ? 0 : 1;
  for (const file of upload.files) {
    if ('sha256' in file) {
      const media = message.parts[part++];
      if (!file.sha256 || media?.type !== 'recording' || file.media_type !== media.media_type ||
          file.name !== media.name || file.sha256 !== media.sha256 || !file.size || file.size !== media.size) return false;
    } else if (isContextType(file.media_type)) {
      if (!history) return false;
      const item = history.files[next++];
      if (!item || file.name !== item.name || file.media_type !== item.media_type) return false;
      const addedLine = item.media_type === 'text/plain' && !item.data.endsWith('\n');
      if (file.data !== item.data && !(addedLine && file.data === item.data + '\n')) return false;
    } else {
      const media = message.parts[part++];
      if (!media || (media.type !== 'image' && media.type !== 'document') ||
          (media.type === 'document') !== (file.media_type === 'application/pdf') ||
          file.media_type !== media.media_type || file.data !== media.data ||
          (file.name ?? null) !== (media.name ?? null)) return false;
    }
  }
  return part === message.parts.length && next === (history?.files.length ?? 0);
}
