import type { MessageDto, MessagePart, RequestDraftTarget, SessionDto } from '../contract';
import {
  MAX_ATTACHMENT_COUNT, MAX_IMAGE_BYTES, MAX_PDF_BYTES, MAX_TOTAL_ATTACHMENT_BYTES,
  displayDocumentName, displayImageName, normalizeImageMime, sniffBase64ImageMime,
  sniffBase64Pdf, stageAttachments, stageLocalContext, type PendingAttachment,
} from './attachments';
import { MAX_DRAFT_LENGTH } from './drafts';
import { startsBackgroundReport } from './backgroundReport';
import type { TurnRequest } from './ledger';
import { historyContext } from './localContextHistory';
import {
  attachmentDigest, MAX_RECORDINGS, MAX_RECORDING_BYTES, recordingBytes, recordingMime, recordingName,
} from './recordings';

export interface DraftAction {
  enabled: boolean;
  description: string;
  onSelect: () => void;
}

type Media = Extract<MessagePart, { type: 'document' | 'image' | 'recording' }>;
interface RecordProof {
  sessionId: string;
  media: {
    name?: string;
    type: Media['type'];
    digest?: Promise<string | null> | string;
    recording?: ReturnType<typeof recordingPart>;
  }[];
}

// Images and text are visible in the immutable request. Keep a digest for
// PDFs and recordings, so a different file under the same name, id and
// timestamp cannot replace the selected attachment.
const proofs = new WeakMap<TurnRequest, RecordProof>();
const encoder = new TextEncoder();

function split(message: MessageDto, restoring = false) {
  if (message.role !== 'user' || !Array.isArray(message.parts) || !message.parts.length ||
      message.parts.length > MAX_ATTACHMENT_COUNT + 1) return null;
  const text = message.parts[0]?.type === 'text' ? message.parts[0].text : undefined;
  if (text !== undefined && (typeof text !== 'string' || !text.trim() || text.length > 4 * 1024 * 1024)) return null;
  const media = message.parts.slice(text === undefined ? 0 : 1);
  if (media.length > MAX_ATTACHMENT_COUNT || !media.every((part): part is Media =>
      part?.type === 'document' || part?.type === 'image' || part?.type === 'recording')) return null;
  let remaining = MAX_TOTAL_ATTACHMENT_BYTES;
  let recordings = 0;
  for (const file of media) {
    if (file.type === 'recording') {
      if (++recordings > MAX_RECORDINGS || !recordingMime(file.media_type) ||
          (file.name !== undefined && file.name !== recordingName(file.media_type, file.name))) return null;
      if (!restoring && (file.data !== undefined || typeof file.sha256 !== 'string' ||
          !/^[a-f0-9]{64}$/.test(file.sha256))) return null;
      const size = restoring ? recordingBytes(file.data) : file.size;
      if (!size || !Number.isSafeInteger(size) || size < 1 || size > MAX_RECORDING_BYTES || size > remaining) return null;
      remaining -= size;
      continue;
    }
    const pdf = file.type === 'document';
    if (pdf ? file.media_type !== 'application/pdf' : normalizeImageMime(file.media_type) !== file.media_type) return null;
    if (file.name !== undefined && ((pdf ? displayDocumentName(file.name) : displayImageName(file.name)) !== file.name ||
        /[\u202a-\u202e\u2066-\u2069]/.test(file.name))) return null;
    const { data } = file;
    if (typeof data !== 'string' || !data || data.length % 4) return null;
    const size = byteLength(data);
    if (size > remaining || size > (pdf ? MAX_PDF_BYTES : MAX_IMAGE_BYTES)) return null;
    remaining -= size;
  }
  return { text: text ?? '', media };
}

function proofName(file: Media) {
  // The metadata projection supplies the canonical fallback for an unnamed
  // CLI recording. An explicit restore returns the original optional field.
  return file.type === 'recording' && file.name === undefined ? recordingName(file.media_type) : file.name;
}

function byteLength(data: string) {
  return data.length / 4 * 3 - (data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0);
}

function recordingPart(message: MessageDto, file: Media, index: number, offset: number, request: TurnRequest) {
  const shown = request.attachments?.[index];
  if (file.type !== 'recording' || !file.name || !file.size || !file.sha256 ||
      !shown || !('kind' in shown) || shown.kind !== 'recording') return;
  return Object.freeze({
    shown, ordinal: index + offset, sessionId: message.session_id, messageId: message.id, createdAt: message.created_at,
    name: file.name, mediaType: file.media_type, size: file.size, sha256: file.sha256,
  });
}

/** Only a validated immutable request can identify a persisted recording.
 * The displayed list omits text, while the storage ordinal counts it. */
export function recordingProof(request: TurnRequest, index: number) {
  const proof = proofs.get(request);
  const file = proof?.media[index]?.recording;
  const shown = request.attachments?.[index];
  if (!file || shown !== file.shown ||
      request.attachments?.length !== proof?.media.length || file.messageId !== request.id ||
      file.createdAt !== request.createdAt || file.mediaType !== shown.media_type ||
      file.name !== shown.name || file.size !== shown.size) return;
  return file;
}

/** Match the displayed media metadata against the saved message without
 * reading, decoding or requesting any attachment data. */
export function matchesRequestMedia(request: TurnRequest, session: string, index: number): boolean {
  const proof = proofs.get(request);
  const files = request.attachments ?? request.images;
  const source = proof?.media[index];
  const shown = files?.[index];
  if (!source || !shown || proof?.sessionId !== session || files.length !== proof.media.length) return false;
  if (!('kind' in shown)) return source.type === 'image' && shown.name === source.name &&
    normalizeImageMime(shown.media_type) === shown.media_type;
  if (shown.kind === 'pdf') return source.type === 'document' && shown.name === displayDocumentName(source.name);
  return shown.kind === 'recording' && source.type === 'recording' && !!recordingProof(request, index);
}

export function rememberRequest(request: TurnRequest, message: MessageDto) {
  const fields = split(message);
  if (!fields || message.id !== request.id || fields.text !== request.text ||
      message.created_at !== request.createdAt || !message.session_id) return;
  proofs.set(request, {
    sessionId: message.session_id,
    media: fields.media.map((file, index) => ({
      recording: recordingPart(message, file, index, message.parts.length - fields.media.length, request),
      type: file.type, name: proofName(file), digest: file.type === 'document' ? attachmentDigest(file.data) :
        file.type === 'recording' ? file.sha256 : undefined,
    })),
  });
}

function promptOf(request: TurnRequest) {
  if (request.report) return null;
  const context = historyContext(request);
  const draft = context?.prompt ?? request.text;
  const head = draft.trimStart();
  // A command, generated placeholder or partially clipped context must
  // never become typed input. Inside an intact file these are literal data.
  if (draft.length > MAX_DRAFT_LENGTH || (draft && !head) || /^[!/]/.test(head) ||
      startsBackgroundReport(head) || /^\[(?:image|PDF|audio|video|recording)(?:: |\]\s*$)/.test(head) ||
      /(?:^|\n)Local (?:file|folder) "/.test(draft) ||
      /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(draft)) return null;
  return { draft, files: context?.files ?? [] };
}

export function draftTarget(request: TurnRequest, chat: SessionDto, workspace: string): RequestDraftTarget | null {
  if (!workspace || chat.parent_id !== null || !request.id || request.createdAt === null ||
      !Number.isSafeInteger(chat.created_at) || !Number.isSafeInteger(request.createdAt) ||
      proofs.get(request)?.sessionId !== chat.id || !promptOf(request)) return null;
  return {
    workspace, session_id: chat.id, session_created_at: chat.created_at,
    message_id: request.id, message_created_at: request.createdAt,
  };
}

function validData(file: Media): file is Media & { data: string } {
  const { data } = file;
  if (typeof data !== 'string') return false;
  if (file.type === 'recording') return true; // Exact canonical bytes checked by split and digest.
  if (/[^A-Za-z0-9+/]/.test(data.slice(0, -4))) return false;
  try {
    const tail = data.slice(-4);
    if (btoa(atob(tail)) !== tail) return false;
    return file.type === 'document' ? sniffBase64Pdf(data) : sniffBase64ImageMime(data) === file.media_type;
  } catch {
    return false;
  }
}

/** Match every byte against the selected request before staging anything.
 * Apply the same aggregate limits as a fresh local selection. */
export async function recoverRequest(request: TurnRequest, message: MessageDto) {
  const proof = proofs.get(request);
  if (!proof || !message || message.session_id !== proof.sessionId ||
      message.id !== request.id || message.created_at !== request.createdAt) return null;
  const fields = split(message, true);
  const prompt = promptOf(request);
  const displayed = request.attachments ?? request.images ?? [];
  if (!prompt || !fields || fields.text !== request.text || displayed.length !== fields.media.length ||
      fields.media.length !== proof.media.length) return null;
  let nextId = 0;
  const makeId = () => 'request-file-' + ++nextId;
  let pendingAttachments: PendingAttachment[] = [];
  for (const file of prompt.files) {
    const staged = stageLocalContext(pendingAttachments, { ...file, size: encoder.encode(file.data).length },
      file.media_type === 'text/x-directory-list', makeId);
    if (staged.errors.length) return null;
    pendingAttachments = staged.attachments;
  }
  for (const [index, file] of fields.media.entries()) {
    const shown = displayed[index];
    const source = proof.media[index];
    if (!shown || !source || source.type !== file.type || source.name !== proofName(file) || !validData(file)) return null;
    if (file.type === 'document' || file.type === 'recording') {
      if (!('kind' in shown)) return null;
      if (file.type === 'recording') {
        if (shown.kind !== 'recording' || shown.media_type !== file.media_type || shown.size !== byteLength(file.data) ||
            shown.name !== recordingName(file.media_type, file.name)) return null;
      } else if (shown.kind !== 'pdf' || shown.name !== displayDocumentName(file.name)) return null;
      const digest = await source.digest;
      if (!digest || await attachmentDigest(file.data) !== digest) return null;
    } else if ('kind' in shown || shown.data !== file.data || shown.media_type !== file.media_type ||
        shown.name !== file.name) return null;
    const staged = stageAttachments(pendingAttachments, [{
      media_type: file.media_type, data: file.data, size: byteLength(file.data),
      name: file.type === 'recording' ? recordingName(file.media_type, file.name) :
        file.type === 'document' ? displayDocumentName(file.name) : displayImageName(file.name),
    }], makeId);
    if (staged.errors.length) return null;
    pendingAttachments = staged.attachments;
  }
  return { draft: prompt.draft, pendingAttachments };
}
