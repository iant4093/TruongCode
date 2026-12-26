import { numberedHunks } from './diffAccessibility';
import { savedQuoteTime, type ToolStepView, type TurnView } from './ledger';
import type { ReviewFindIndex } from './reviewFind';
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
    const checks = new Map<ToolStepView, () => boolean>();
    for (const file of files) for (const edit of file.edits) checks.set(edit.tool, edit.current);
    return {
      files, partial: summary.partial, repeated: summary.repeated,
      current() {
        for (const [tool, check] of checks) if (tool.changeChecked !== true || !check()) return false;
        return true;
      },
    };
  }
  return null;
}

export type SavedReviewTurn = NonNullable<ReturnType<typeof reviewTurn>>;

export const PAGE_ROWS = 400;

/** Parse just the chosen operation. The timeline already bounds the whole
 * batch, and at most one page of diff lines is mounted in the document. */
export function reviewEdit(edit: RecordedEdit, workspace: string) {
  if (!edit.current() || edit.tool.changeChecked !== true) return null;
  return savedPages(edit, recordedToolFiles(edit.tool, workspace));
}

type Patch = ReturnType<typeof recordedToolFiles>;

function savedPages(edit: RecordedEdit, patch: Patch) {
  if (!patch || patch.tool !== edit.tool || !patch.current()) return null;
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

interface TurnPage {
  path: string;
  detail: string;
  file: number;
  edit: number;
  page: number;
}

/** Build on Find only. Parse each operation at most once, including when
 * it changed several files. A new destination per page keeps repeated edits
 * to the same line separate. No metadata or operation output is searched. */
export function indexTurn(review: SavedReviewTurn, workspace: string): ReviewFindIndex<TurnPage> {
  const index: ReviewFindIndex<TurnPage> = { rows: [], text: [], partial: review.partial };
  if (!review.current()) return { ...index, partial: true };
  const parsed = new Map<ToolStepView, Patch>();
  // Bound parsed inputs separately from the live literal search index.
  let remaining = 2 * 1024 * 1024;
  let searchable = 512 * 1024;
  for (const [file, change] of review.files.entries()) {
    for (const [edit, operation] of change.edits.entries()) {
      const tool = operation.tool;
      if (!parsed.has(tool)) {
        if (!tool.diff || tool.diff.length > remaining) {
          parsed.set(tool, null);
        } else {
          remaining -= tool.diff.length;
          parsed.set(tool, recordedToolFiles(tool, workspace));
        }
      }
      const entry = savedPages(operation, parsed.get(tool) ?? null);
      if (!entry) {
        index.partial = true;
        continue;
      }
      for (const [page, { hunk, numbered, label }] of entry.pages.entries()) {
        const detail = 'Edit ' + (change.edits.length - edit) + ' of ' + change.edits.length + ' · ' + label;
        const destination = { file, edit, page, path: change.path, detail };
        for (const [i, line] of hunk.lines.entries()) {
          if (!line.text) continue;
          const side = line.kind === 'remove' ? 'old' : 'new';
          const number = side === 'old' ? line.oldLine : line.newLine;
          if (!numbered || number == null) {
            index.partial = true;
            continue;
          }
          if (line.text.length > searchable || index.rows.length >= 20_000) {
            index.partial = true;
            return index;
          }
          searchable -= line.text.length;
          index.rows.push({ file: destination, key: String(i), side, line: number });
          index.text.push(line.text);
        }
      }
    }
  }
  return index;
}
