import { numberedHunks } from './diffAccessibility';
import { savedQuoteTime, type ToolStepView, type TurnView } from './ledger';
import { recordedToolFiles, turnChanges, type RecordedEdit } from './turnChanges';

/** Background reports can split an actual prompt into multiple ledger cards.
 * Never skip a newer prompt with no authorized edits to show an older one.
 * Only persisted, unambiguous user rows from this exact session can contribute. */
export function reviewTurn(turns: readonly TurnView[], workspace: string, sessionId: string) {
  const prompts: TurnView[] = [];
  let count = 0;
  for (let i = turns.length - 1; i >= 0 && prompts.length < 256; i--) {
    const turn = turns[i];
    const request = turn.request;
    if (!request?.id || turn.id !== 'turn-' + request.id || turn.status !== 'completed' || turn.steerPending ||
        !Number.isSafeInteger(savedQuoteTime(turn, sessionId, 'user')) || (count += turn.tools.length) > 1024) return null;
    prompts.push(turn);
    if (request.report) continue;

    const tools: ToolStepView[] = [];
    for (const row of prompts.reverse()) tools.push(...row.tools);
    const summary = turnChanges({ ...turn, tools }, workspace, sessionId, { savedOnly: true });
    if (!summary) return null;
    // Each operation has its own preimage. Never merge them into one patch.
    const files = summary.files.map(file => ({ ...file, edits: [...file.edits].reverse() }));
    return { files, partial: summary.partial, repeated: summary.repeated };
  }
  return null;
}

export type SavedReviewTurn = NonNullable<ReturnType<typeof reviewTurn>>;

export const PAGE_ROWS = 400;

/** Parse just the chosen operation. The timeline already bounds the whole
 * batch, and at most one page of diff lines is mounted in the document. */
export function reviewEdit(edit: RecordedEdit, workspace: string) {
  if (!edit.current() || edit.tool.changeChecked !== true) return null;
  const patch = recordedToolFiles(edit.tool, workspace);
  if (!patch) return null;
  const file = patch.files[patch.paths.indexOf(edit.path)];
  if (!file || file.additions !== edit.additions || file.deletions !== edit.deletions) return null;
  const numbered = numberedHunks([file]);
  const pages = [];
  for (const [index, hunk] of file.hunks.entries()) {
    for (let start = 0; start < hunk.lines.length; start += PAGE_ROWS) {
      const end = Math.min(start + PAGE_ROWS, hunk.lines.length);
      const range = hunk.lines.length > PAGE_ROWS ? ' · rows ' + (start + 1) + '–' + end + ' of ' + hunk.lines.length : '';
      pages.push({
        label: 'Hunk ' + (index + 1) + ' of ' + file.hunks.length + range,
        numbered: numbered.has(hunk),
        hunk: { ...hunk, lines: hunk.lines.slice(start, end) },
      });
    }
  }
  return { pages };
}
