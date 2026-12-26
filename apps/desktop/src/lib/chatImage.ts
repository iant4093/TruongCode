import { createContext } from 'react';
import { saveChatImage, validChatImageId, validChatImageOwner, type ImageAttachmentInput } from '../contract';
import { copyableRaster, rasterByteLength } from './imageClipboard';
import { isTimelineHiddenTool, type ToolStepView, type TurnView } from './ledger';
import { attachmentDigest } from './recordings';

/** Only the main workbench supplies this scope. A detached transcript, an
 * optimistic send or an orphaned tool result must not start a native save. */
export interface ChatImageScope {
  expectedWorkspace: string;
  sessionId: string;
  turns: readonly TurnView[];
  current(anchor: HTMLElement, turnId: string, tool: ToolStepView | null): readonly TurnView[] | null;
}
export const ChatImageContext = createContext<ChatImageScope | null>(null);

// Tool results have a stricter budget than user attachments (core::image).
const MAX_TOOL_IMAGE_BYTES = 4 * 1024 * 1024;
const MAX_IMAGES = 4;

interface Origin {
  turnId: string;
  messageId: string;
  tool: ToolStepView | null;
}

/** Bind by the actual rendered attachment object, never a filename, DOM
 * attribute, position in a filtered gallery or a potentially reused call ID. */
function locate(turns: readonly TurnView[], image: ImageAttachmentInput): Origin | null {
  let found: Origin | null = null;
  for (const turn of turns) {
    if (turn.request?.images?.includes(image)) {
      if (found || !turn.request.id || turn.request.images.length > MAX_IMAGES) return null;
      found = { turnId: turn.id, messageId: turn.request.id, tool: null };
    }
    for (const tool of turn.tools) {
      if (!tool.images.some(value => value === image)) continue;
      if (found || !tool.messageId || !validChatImageId(tool.resultId) || typeof tool.callId !== 'string' ||
          tool.status !== 'completed' || tool.isError || tool.images.length > MAX_IMAGES ||
          typeof tool.name !== 'string' || !tool.name.trim() || isTimelineHiddenTool(tool.name)) return null;
      found = { turnId: turn.id, messageId: tool.messageId, tool };
    }
  }
  if (!found) return null;
  const { messageId, tool } = found;
  let count = 0;
  for (const turn of turns) {
    if (turn.request?.id === messageId) count++;
    for (const row of turn.tools) {
      if (row.messageId === messageId && (!tool || row.callId === tool.callId)) count++;
    }
  }
  return count === 1 ? found : null;
}

export type SaveImageResult = 'saved' | 'saveFailed' | 'saveBusy' | 'chooseNew' | 'invalidImage';
export type SaveOriginal = (active: () => boolean) => Promise<SaveImageResult | null>;
let saving = false;

export function saveOriginalAction(
  scope: ChatImageScope,
  image: ImageAttachmentInput,
  src: string,
  anchor: HTMLElement,
  visible: () => boolean,
): SaveOriginal | null {
  const origin = locate(scope.turns, image);
  if (!origin) return null;
  const { expectedWorkspace, sessionId } = scope;
  const { messageId, turnId, tool } = origin;
  const owner = { expectedWorkspace, sessionId, messageId, callId: tool?.callId ?? null };
  if (!validChatImageOwner(owner)) return null;
  const { data, media_type } = image;
  if (typeof media_type !== 'string' || typeof data !== 'string' ||
      (tool && rasterByteLength(data) > MAX_TOOL_IMAGE_BYTES)) return null;
  const header = 'data:' + media_type + ';base64,';
  if (!src.startsWith(header)) return null;
  const resultId = tool?.resultId;
  return async active => {
    let interrupted = false;
    const interrupt = () => { interrupted = true; };
    const current = () => {
      if (interrupted || document.hidden || !document.hasFocus() || !active() || !visible() ||
          image.data !== data || image.media_type !== media_type) return false;
      const turns = scope.current(anchor, turnId, tool);
      const row = turns && locate(turns, image);
      return row?.turnId === turnId && row.messageId === messageId && row.tool === tool &&
        row.tool?.resultId === resultId && (row.tool?.callId ?? null) === owner.callId;
    };
    if (!current() || !copyableRaster(src) || src.slice(header.length) !== data) return null;
    if (saving) return 'saveBusy';
    saving = true;
    try {
      // A native dialog takes focus. Cancel only a focus loss that happens
      // before dispatch, even if focus is back when the digest finishes.
      window.addEventListener('blur', interrupt);
      document.addEventListener('visibilitychange', interrupt);
      const sha256 = await attachmentDigest(data).finally(() => {
        window.removeEventListener('blur', interrupt);
        document.removeEventListener('visibilitychange', interrupt);
      });
      if (!current()) return null;
      if (!sha256) return 'saveFailed';
      const saved = await saveChatImage(owner, sha256);
      return saved && current() ? 'saved' : null;
    } catch (error) {
      if (!current()) return null;
      if (error === 'This image is too large, incomplete or unsupported.') return 'invalidImage';
      return error === 'Choose a new local file with the suggested extension.' ? 'chooseNew' : 'saveFailed';
    } finally {
      saving = false;
    }
  };
}
