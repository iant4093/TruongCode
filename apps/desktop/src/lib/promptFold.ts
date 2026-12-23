import type { TurnRequest } from './ledger';
import { historyContext } from './localContextHistory';
import { oversizedPrompt } from './promptLayout';
import { attachmentDigest } from './recordings';
import {
  locateTurn, transcriptOwner, sameTranscriptOwner, transcriptKey,
  type TranscriptBoard, type TranscriptOwner,
} from './transcriptPlace';

type Display = () => TranscriptBoard | null;
export interface PromptFoldControls {
  restore(request: TurnRequest): Promise<boolean> | null;
  change(request: TurnRequest, expanded: boolean): void;
}

interface Choice {
  owner: TranscriptOwner;
  id: string;
  created: number;
  size: number;
  digest: Promise<string | null>;
}

// Never hash a file, a pending steer, partial data or an optimistic request.
// TextEncoder replaces unpaired surrogates, which could otherwise alias.
function displayed(board: TranscriptBoard, request: TurnRequest) {
  if (!request.id || request.createdAt === null || !request.text || oversizedPrompt(request.text) ||
      request.images?.length || request.attachments?.length || request.steered ||
      /[\ud800-\udfff]/u.test(request.text) || historyContext(request)) return false;
  const found = locateTurn(board.turns, 'turn-' + request.id);
  return !!found && board.turns[found.index]!.request === request;
}

/** Only a manual Read more can record an expansion. Saved entries retain
 * no request, body, view or owner callbacks. Keep at most eight open rows
 * per chat and 96 KiB of expansion across the window. */
export class PromptFolds {
  private readonly choices = new Set<Choice>();

  clear() { this.choices.clear(); }

  forget(workspace: string, ids: Iterable<string>) {
    if (!this.choices.size) return;
    const retired = new Set(Array.from(ids, id => transcriptKey(workspace, id)));
    for (const choice of this.choices) {
      if (retired.has(choice.owner.key)) this.choices.delete(choice);
    }
  }

  reconcile(board: TranscriptBoard) {
    if (!this.choices.size) return;
    const chat = transcriptOwner(board);
    if (!chat) return;
    for (const choice of this.choices) {
      if (choice.owner.key !== chat.key) continue;
      const turn = locateTurn(board.turns, 'turn-' + choice.id);
      if (!sameTranscriptOwner(choice.owner, chat) || !turn?.request || turn.started !== choice.created ||
          !board.turns[turn.index]!.request?.text) {
        this.choices.delete(choice);
      }
    }
  }

  // One stable object per display. Unmarked prompts do no digest work.
  bind(current: Display): PromptFoldControls {
    return {
      change: (request, expanded) => {
        const board = current();
        const chat = board && transcriptOwner(board);
        if (!board || !chat || !request.id || request.createdAt === null || !displayed(board, request)) return;
        for (const row of this.choices) {
          if (row.id === request.id && row.owner.key === chat.key) this.choices.delete(row);
        }
        if (!expanded || typeof WeakRef === 'undefined') return;
        this.remember({
          id: request.id, created: request.createdAt, owner: chat,
          size: new TextEncoder().encode(request.text).length, digest: attachmentDigest(request.text),
        });
      },
      restore: request => {
        if (!request.id || !this.choices.size || typeof WeakRef === 'undefined') return null;
        const board = current();
        if (!board) return null;
        for (const choice of this.choices) {
          if (choice.id !== request.id || !sameTranscriptOwner(choice.owner, transcriptOwner(board))) continue;
          if (request.createdAt !== choice.created || !displayed(board, request)) {
            this.choices.delete(choice);
            return null;
          }
          return this.verify(choice, attachmentDigest(request.text), new WeakRef(request), current);
        }
        return null;
      },
    };
  }

  private remember(choice: Choice) {
    this.choices.add(choice);
    let count = 0;
    let bytes = 0;
    for (const row of this.choices) {
      if (sameTranscriptOwner(choice.owner, row.owner)) count++;
      bytes += row.size;
    }
    for (const row of this.choices) {
      const here = sameTranscriptOwner(choice.owner, row.owner);
      if (this.choices.size <= 48 && bytes <= 96 * 1024 && (!here || count <= 8)) continue;
      this.choices.delete(row);
      bytes -= row.size;
      if (here) count--;
    }
  }

  private async verify(choice: Choice, digest: Choice['digest'], active: WeakRef<TurnRequest>, current: Display) {
    const [saved, actual] = await Promise.all([choice.digest, digest]);
    if (!this.choices.has(choice)) return false;
    const board = current();
    const request = active.deref();
    if (!board || !request || !sameTranscriptOwner(choice.owner, transcriptOwner(board)) || !displayed(board, request)) return false;
    if (!saved || saved !== actual) {
      this.choices.delete(choice);
      return false;
    }
    return true;
  }
}
