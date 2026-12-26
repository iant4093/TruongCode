import { createContext } from 'react';
import { readChatRecording, validChatImageId as validRecordId, type SessionDto } from '../contract';
import type { TurnView } from './ledger';
import { attachmentDigest, recordingDetails } from './recordings';
import { recordingBlob, type ReplyMediaSlot, type SavedClip } from './replyMedia';
import { recordingProof } from './requestDraft';
import { readSessionState } from './sessionState';
import { validAccessWorkspace } from './workspaceAccess';

export interface ChatRecordingScope {
  session: SessionDto;
  workspace: string;
  slot: ReplyMediaSlot;
  turns: readonly TurnView[];
  current(anchor: HTMLElement, turnId: string): readonly TurnView[] | null;
}

export const ChatRecordingContext = createContext<ChatRecordingScope | null>(null);

/** The transcript only has a digest and metadata. Require the exact
 * mounted request, even if a reload reuses the ID and timestamp. */
export function recordingClip(scope: ChatRecordingScope, turn: TurnView, index: number): SavedClip | undefined {
  const request = turn.request;
  const { session, workspace } = scope;
  if (!request || turn.steerPending || turn.status === 'streaming' || !validAccessWorkspace(workspace) ||
      !Number.isSafeInteger(index) || index < 0 || !validRecordId(session.id) || session.parent_id !== null ||
      !Number.isSafeInteger(session.created_at) || session.created_at <= 0) return;
  const file = recordingProof(request, index);
  if (!file || file.sessionId !== session.id || !validRecordId(file.messageId) ||
      !Number.isSafeInteger(file.createdAt) || file.createdAt <= 0) return;

  const target = {
    workspace, session_id: session.id, session_created_at: session.created_at,
    message_id: file.messageId, message_created_at: file.createdAt,
  };

  function matches(rows: readonly TurnView[] | null) {
    if (!rows || !request || turn.request !== request || turn.steerPending || turn.status === 'streaming' ||
        scope.workspace !== target.workspace || session.parent_id !== null ||
        session.id !== target.session_id || session.created_at !== target.session_created_at ||
        recordingProof(request, index) !== file) return false;
    const owners = rows.filter(row => row.id === turn.id || row.request?.id === target.message_id);
    return owners.length === 1 && owners[0] === turn;
  }
  if (!matches(scope.turns)) return;

  function available() {
    const state = readSessionState();
    const same = (id: string) => id.toLowerCase() === target.session_id;
    return !!state && !state.archived.some(same) && !state.hidden.some(same);
  }

  return {
    name: file.name, mime: file.mediaType,
    current: anchor => matches(scope.current(anchor, turn.id)),
    async read(current) {
      if (!current() || !available()) return;
      const { ordinal, sha256, mediaType, name } = file;
      const value = await readChatRecording({ target, ordinal, sha256, mediaType, name });
      if (!current() || !value || value.name !== name || value.media_type !== mediaType || value.size !== file.size) return;
      const checked = recordingDetails(value.media_type, value.name, value.size, value.data);
      if (typeof checked === 'string' || await attachmentDigest(checked.data) !== sha256 ||
          !current() || !available()) return;
      return recordingBlob(checked);
    },
  };
}
