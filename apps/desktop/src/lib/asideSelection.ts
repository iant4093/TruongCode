import type { AsideSelection } from '../contract';
import { clusterAt, graphemes } from './grapheme';
import { savedAsideReply, savedQuoteTime, savedTurnRequest, type TurnView } from './ledger';
import { historyContext } from './localContextHistory';
import { currentTranscriptSelection, type SelectionQuote } from './messageQuotesDom';
import { draftTarget } from './requestDraft';
import { isPrivateCommand, isPrivatePrefix } from './secretCommands';
import { normalizeSessionId } from './sessionMentions';
import { safeAsideSelection, type SideExcerpt } from './sideQuestion';
import type { WorkbenchState } from './workbench';

export type OfferSideQuestion = (quote: SelectionQuote) => (() => void) | undefined;

function id(value: string | null): value is string {
  return !!value && value !== '00000000-0000-0000-0000-000000000000' && normalizeSessionId(value) === value;
}

function savedText(board: WorkbenchState, turn: TurnView, { message_id, role }: AsideSelection) {
  const chat = board.activeSession;
  if (!chat || chat.parent_id !== null || chat.id !== board.activeSessionId || !id(chat.id) ||
      turn.status !== 'completed' || turn.steerPending || !Number.isSafeInteger(savedQuoteTime(turn, chat.id, role))) return;
  const matches = board.turns.filter(item => item.id === turn.id);
  if (matches.length !== 1 || matches[0] !== turn) return;
  const request = savedTurnRequest(turn, chat.id);
  if (!request || !id(request.id) || request.report) return;
  if (role === 'user') {
    if (message_id !== request.id || request.attachments?.length || request.images?.length ||
        historyContext(request) || !draftTarget(request, chat, board.workspacePath)) return;
    return request.text;
  }
  if (message_id === request.id || !savedAsideReply(turn, message_id)) return;
  const blocks = turn.blocks.filter(block => block.kind === 'text' && block.messageId === message_id);
  if (blocks.length === 1 && blocks[0].kind === 'text') return blocks[0].text;
}

/** Do not put a DOM node, a tool result or a formatted quote card in the
 * side dialog. Only an unambiguous literal from one saved text block can
 * be proposed. Native independently checks the complete persisted source. */
export function selectedAside(quote: SelectionQuote, read: () => WorkbenchState): SideExcerpt | undefined {
  const { role, messageId } = quote;
  if ((role !== 'user' && role !== 'assistant') || !id(messageId)) return;
  const live = currentTranscriptSelection(quote);
  if (!live?.turn || !(live.anchor instanceof Text) || !(live.focus instanceof Text) || !safeAsideSelection(live.raw)) return;
  const selector = role === 'user' ? '.turn-bubble-text' : '.md-body';
  const scope = live.anchor.parentElement?.closest<HTMLElement>(selector);
  if (!scope || !scope.contains(live.focus) || scope.matches('.is-folded') ||
      (role === 'assistant' && (scope.dataset.findMessageId !== messageId || scope.parentElement !== live.container))) return;
  const excluded = '.turn-prompt-quote, .turn-steered-tag, .md-mermaid, button, [data-quote-ignore], [aria-hidden="true"]';
  if (live.anchor.parentElement?.closest(excluded) || live.focus.parentElement?.closest(excluded)) return;
  if (live.turn.id !== quote.turnId) return;
  const selection = Object.freeze({ message_id: messageId, role, text: live.raw });
  return bindExcerpt(read(), live.turn, selection, read);
}

function bindExcerpt(board: WorkbenchState, turn: TurnView, value: AsideSelection, read: () => WorkbenchState) {
  const raw = savedText(board, turn, value);
  if (!safeAsideSelection(raw, 65536) || isPrivateCommand(raw) || isPrivatePrefix(raw)) return;
  const offset = raw.indexOf(value.text);
  if (offset < 0 || raw.indexOf(value.text, offset + 1) >= 0) return;
  const end = offset + value.text.length;
  if (/[^\x00-\x7f]/.test(raw)) {
    const segments = graphemes?.segment(raw);
    if ((offset && clusterAt(segments, raw, offset)?.index !== offset) ||
        (end < raw.length && clusterAt(segments, raw, end)?.index !== end)) return;
  }
  const { workspacePath, activeSessionId } = board;
  const created = board.activeSession?.created_at;
  const current = () => {
    const next = read();
    return next.activeSessionId === activeSessionId && next.activeSession?.created_at === created &&
      next.workspacePath === workspacePath && savedText(next, turn, value) === raw;
  };
  return { value, current };
}
