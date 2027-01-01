import { draftStorageKey, loadDrafts, type DraftMap } from './drafts';
import type { QueueStore } from './followups';
import type { QueueEdits } from './queueEdits';
import { runningSessionIdsOf, type WorkbenchState } from './workbench';
import type { DraftBook, WorkspaceDraftQueues } from './workspaceDrafts';

type ReviewTray = { files: readonly unknown[]; quotes?: { cards: readonly unknown[] } };

type RestartContext = {
  board: Pick<WorkbenchState, 'workspacePath' | 'busy' | 'activeSessionId' | 'runningSessionId' | 'runningSessionIds'>;
  draft: string;
  historyDraft: string;
  pendingAttachments: readonly unknown[];
  parkedAttachments?: readonly ReviewTray[];
  inactiveAttachments?: readonly ReviewTray[];
  quotes: readonly unknown[];
  rejected: readonly unknown[];
  sourceComments: readonly { session: string | null }[];
  attachmentRead: symbol | null;
  sendingTurnId: string | null;
};

type PendingInputs = {
  queues: QueueStore;
  edits: Pick<QueueEdits, 'editing'>;
  drafts: DraftMap;
  book: DraftBook;
  projects: Pick<WorkspaceDraftQueues, 'project'>;
  storageFailed: boolean;
  recoveries: readonly unknown[];
  terminals: readonly Element[];
  reviewDrafts?: readonly object[];
};

/** Counts only. Do not keep a copy of a draft, attachment or terminal name
 * on the release offer. Weak membership also distinguishes replacement queues
 * and terminals with unchanged counts. */
export interface UpdateReview {
  items: string[];
  sources: WeakSet<object>;
}

export function liveTerminalPanes(): Element[] {
  return Array.from(document.querySelectorAll(
    '.terminal-panel .terminal-panes > [data-terminal-key]:is([data-status="starting"], [data-status="running"])',
  ));
}

function sources(input: PendingInputs, s: RestartContext) {
  return [input.queues, input.drafts, input.book, input.recoveries, ...input.terminals, ...(input.reviewDrafts ?? []),
    ...(s.parkedAttachments ? [s.parkedAttachments] : []),
    ...(s.inactiveAttachments ? [s.inactiveAttachments] : [])];
}

export function reviewUpdateWork(s: RestartContext, input: PendingInputs): UpdateReview {
  const { queues, edits, drafts, book, storageFailed, recoveries, terminals } = input;
  const items: string[] = [];
  const add = (n: number, singular: string, plural: string) => {
    if (n) items.push(n + ' ' + (n === 1 ? singular : plural));
  };

  // Do not repeatedly prompt for inactive drafts known to be saved. A failed
  // save, including a full or inaccessible store, needs the same care as an edit.
  const activeKey = draftStorageKey(s.board.activeSessionId);
  const saved = loadDrafts();
  let draftCount = s.draft || s.historyDraft ? 1 : 0;
  for (const [key, text] of Object.entries(drafts)) {
    if (key !== activeKey && key !== 'new' && text && text !== saved[key]) draftCount++;
  }
  if (storageFailed && book.entries.some(entry => entry.text)) items.push('Project drafts may be unsaved');
  add(draftCount, 'draft to review', 'drafts to review');
  const trays = [...(s.parkedAttachments ?? []), ...(s.inactiveAttachments ?? [])];
  const parked = trays.reduce((sum, row) => sum + row.files.length, 0);
  const quotes = trays.reduce((sum, row) => sum + (row.quotes?.cards.length ?? 0), 0);
  add(s.pendingAttachments.length + parked, 'unsent attachment', 'unsent attachments');
  add(s.quotes.length + quotes, 'unsent quote', 'unsent quotes');
  add(s.sourceComments.filter(note => note.session === null).length, 'draft file comment', 'draft file comments');
  add(input.reviewDrafts?.length ?? 0, 'unfinished review comment', 'unfinished review comments');
  add(s.rejected.length + recoveries.length, 'message awaiting recovery', 'messages awaiting recovery');
  if (s.attachmentRead) items.push('An attachment is loading');
  if (s.sendingTurnId) items.push('A message is being sent');

  // The live "new" bucket projects the active project's draft queue. Count
  // those rows once even with several parked projects.
  const groups = Object.values(queues);
  for (const entry of book.entries) {
    if (queues.new && entry.workspace === s.board.workspacePath) continue;
    const rows = input.projects.project(entry);
    if (rows) groups.push(rows);
  }
  if (book.unassigned?.queue) groups.push(book.unassigned.queue);
  add(groups.reduce((sum, rows) => sum + rows.length, 0), 'queued message', 'queued messages');
  add(groups.filter(rows => edits.editing(rows)).length, 'open queue edit', 'open queue edits');
  add(terminals.length, 'live terminal', 'live terminals');
  const running = runningSessionIdsOf(s.board);
  const active = s.board.busy && !running.includes(s.board.activeSessionId ?? '');
  add(running.length + Number(active), 'active turn', 'active turns');
  return { items, sources: new WeakSet(sources(input, s)) };
}

/** Recheck on activation as well as during the review. A keyboard or pointer
 * event can race the next render after a background job or terminal exits. */
export function currentUpdateWork(review: UpdateReview, s: RestartContext, input: PendingInputs): boolean {
  if (!sources(input, s).every(source => review.sources.has(source))) return false;
  const { items } = reviewUpdateWork(s, input);
  return items.length === review.items.length && items.every((item, i) => item === review.items[i]);
}
