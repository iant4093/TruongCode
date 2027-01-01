import type { ContextEntry } from './contextHistory';
import { contextTurn } from './contextHistory';
import { type TurnView, isTimelineHiddenTool } from './ledger';
import { historyContext } from './localContextHistory';
import { isPrompt } from './messageNavTargets';
import { knownToolLabel } from './toolSummary';

/** Only the visible exchange associated with this exact chart reading.
 * The usage report is not a copy of the request sent to the provider. */
export interface StepTarget {
  entry: ContextEntry;
  turn: string;
  prompt: string;
  number: number;
}

export interface StepRow {
  group: 'Prompt' | 'Reply' | 'Tools';
  label: string;
  text: string;
  issue?: boolean;
  clipped?: boolean;
}

export function stepTarget(entry: ContextEntry, entries: readonly ContextEntry[], turns: readonly TurnView[]): StepTarget | null {
  const link = contextTurn(entry, turns);
  const turn = link && turns.find(t => t.id === link.id);
  if (entry.kind !== 'step' || !entry.message || !link || !turn || !isPrompt(turn) || !turn.request.id ||
      turn.request.id === entry.message || !entries.includes(entry) ||
      turns.some(t => t !== turn && (t.request?.id === turn.request.id || t.request?.id === entry.message)) ||
      entries.filter(other => other.kind === 'step' && other.message === entry.message).length !== 1) return null;
  const visible = turn.blocks.some(b => b.kind === 'text' && b.messageId === entry.message && b.text.length > 0) ||
    turn.tools.some(t => t.messageId === entry.message && !isTimelineHiddenTool(t.name));
  return visible ? { entry, turn: turn.id, prompt: turn.request.id, number: link.number } : null;
}

const MAX_ROWS = 96;
const MAX_TEXT = 8192;
const MAX_TOTAL = 32768;

export function visibleStep(target: StepTarget, entries: readonly ContextEntry[], turns: readonly TurnView[]) {
  const { entry } = target;
  if (entry.kind !== 'step' || !entry.message) return null;
  const owner = stepTarget(entry, entries, turns);
  if (!owner || owner.turn !== target.turn || owner.prompt !== target.prompt) return null;
  const turn = turns.find(t => t.id === owner.turn);
  if (!turn?.request) return null;

  const request = turn.request;
  const history = historyContext(request);
  const count = (request.attachments ?? request.images ?? []).length + (history?.files.length ?? 0);
  const rows: StepRow[] = [];
  let remaining = MAX_TOTAL;
  function excerpt(group: 'Prompt' | 'Reply', label: string, text: string) {
    let end = Math.min(text.length, MAX_TEXT, remaining);
    if (end < text.length && end && /[\uD800-\uDBFF]/.test(text[end - 1])) end -= 1;
    remaining -= end;
    rows.push({ group, label, text: text.slice(0, end), clipped: end < text.length });
  }
  const attached = count ? ' · ' + count + (count === 1 ? ' attachment' : ' attachments') : '';
  excerpt('Prompt', 'Turn prompt' + attached, history?.prompt ?? request.text);

  // Keep tool data out of the summary, even for a reported error. Only
  // visible assistant prose and statuses from this one message are eligible.
  const parts = [
    ...turn.blocks.filter(b => b.kind === 'text' && b.messageId === entry.message && b.text.length > 0),
    ...turn.tools.filter(t => t.messageId === entry.message && !isTimelineHiddenTool(t.name)),
  ].sort((a, b) => a.seq - b.seq);
  for (const part of parts.slice(0, MAX_ROWS - 1)) {
    if ('kind' in part) {
      if (part.kind === 'text') excerpt('Reply', 'Assistant reply', part.text);
    } else {
      const label = knownToolLabel(part.name);
      const outcome = part.status === 'cancelled' ? 'Cancelled'
        : part.status === 'error' || part.isError ? 'Failed'
        : part.status === 'completed' ? 'Completed'
        : part.status === 'running' ? 'Running' : 'Outcome unavailable';
      rows.push({ group: 'Tools', label, text: outcome, issue: outcome !== 'Completed' && outcome !== 'Running' });
    }
  }
  return { number: owner.number, rows, omitted: parts.length + 1 - rows.length };
}
