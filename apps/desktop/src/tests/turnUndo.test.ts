import { expect, it } from 'vitest';
import type { RewindAction, TurnRedoPreview } from '../contract';
import { messageMenuSections } from '../lib/contextMenu';
import { MAX_DRAFT_LENGTH } from '../lib/drafts';
import { rewindSnapshotMatches, rewindTarget, type RewindTarget } from '../lib/rewind';
import { latestUndoChoice, latestUndoMessage, ownsTurnRedo, turnRedoReceipt, turnRedoTarget } from '../lib/turnUndo';
import { stateFromSnapshot } from '../lib/workbench';
import { SESSION_ID_2, assistantMessage, compactionPart, imagePart, session, snapshot, textPart, userMessage } from './fixtures';

const messageId = '11111111-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const reply = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaabbbb';
const messages = [userMessage(messageId, 'Selected prompt'), assistantMessage(reply, [textPart('A reply')])];
function from(rows = messages) {
  return { board: stateFromSnapshot(snapshot({ messages: rows })), composerOwner: 1,
    composerRevision: 2, preferences: { activeTabId: 'tab' } };
}
const files = (...actions: RewindAction[]) => actions.map((action, i) => ({ path: 'dir/' + i, action }));
const before = from();
const after = from([]);
const preview = { ticket: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaabbbbbbbb', removed_messages: 2,
  files: files('remove', 'absent', 'restore', 'recreate') };
const redo: TurnRedoPreview = {
  ticket: 'bbbbbbbb-aaaa-4aaa-8aaa-aaaabbbbbbbb', restored_messages: 2,
  files: files('recreate', 'absent', 'restore', 'remove').reverse(),
};
function target(state = before, id = messageId): RewindTarget {
  return { ...rewindTarget(state, id)!, mode: 'undo', preview };
}

it('shows separate Undo and permanent Rewind actions on the workbench, including disabled optimistic entries', () => {
  for (const id of [messageId, null]) {
    const entries = messageMenuSections({ messageText: 'Question', codeText: '', hasContent: true,
      selectionText: '', history: { messageId: id, undo: true } }).find(section => section.id === 'history')!.items;
    expect(entries.map(item => item.id)).toEqual(['fork-message', 'undo-message', 'rewind-message']);
    expect(entries[1].label).toBe('Undo from here…');
    expect(entries[2].label).toBe('Rewind to here…');
    expect(entries[2].danger).toBe(true);
    for (const item of entries) expect(item.enabled).toBe(!!id);
  }
});

it('binds every inverse path and message count to a distinct receipt without retaining removed rows', () => {
  const receipt = turnRedoReceipt(before, target(), { ...redo, files: redo.files.map(f => ({ ...f, raw: 'PRIVATE' })) })!;
  expect(receipt.preview.files).toEqual(redo.files);
  expect(receipt.request).toBe('Selected prompt');
  expect(JSON.stringify(receipt)).not.toMatch(/A reply|PRIVATE|turns|\.env/);
  expect(turnRedoReceipt(before, { ...target(), mode: undefined }, redo)).toBeNull();
  expect(turnRedoReceipt(before, { ...target(), mode: 'redo' }, redo)).toBeNull();
  expect(turnRedoReceipt(after, target(), redo)).toBeNull();
  for (const payload of [null, {}, { ...redo, ticket: 'stale' }, { ...redo, ticket: preview.ticket },
    { ...redo, restored_messages: 3 }, { ...redo, files: [] },
    { ...redo, files: preview.files }, { ...redo, files: [...redo.files, ...redo.files] },
    ...['../bad', '.env', 'dir/other', 'DIR/3'].map(path => ({
      ...redo, files: [{ ...redo.files[0], path }, ...redo.files.slice(1)],
    }))]) expect(turnRedoReceipt(before, target(), payload as TurnRedoPreview)).toBeNull();
});

it('retains a receipt across draft edits, binds a new review to that edit and requires the original restored anchor once', () => {
  const receipt = turnRedoReceipt(before, target(), redo)!;
  const updated = { ...after, composerRevision: 17 };
  const review = turnRedoTarget(updated, receipt)!;
  expect(review.revision).toBe(17);
  expect(review.turns).toBe(after.board.turns);
  expect(review.mode).toBe('redo');
  expect(review.preview).toBe(receipt.preview);
  for (const invalid of [
    { ...after, composerOwner: 2 }, { ...after, preferences: { activeTabId: 'other tab' } },
    { ...after, board: { ...after.board, activeSession: session({ created_at: 71 }) } },
    { ...after, board: { ...after.board, activeSession: session({ parent_id: SESSION_ID_2 }) } },
    { ...after, board: { ...after.board, activeSessionId: SESSION_ID_2 } },
    { ...after, board: { ...after.board, workspacePath: '/other' } },
  ]) {
    expect(ownsTurnRedo(invalid, receipt)).toBe(false);
    expect(turnRedoTarget(invalid, receipt)).toBeNull();
  }
  expect(rewindSnapshotMatches(snapshot({ messages }), review)).toBe(true);
  for (const rows of [[], [...messages, messages[0]], [...messages, userMessage('alien', 'other', 0, SESSION_ID_2)]]) {
    expect(rewindSnapshotMatches(snapshot({ messages: rows }), review)).toBe(false);
  }
});

it('only offers a previously displayed, ordinary user message as a draft', () => {
  expect(turnRedoReceipt(before, target(before, reply), redo)?.request).toBeUndefined();
  for (const text of ['/goal do this', ' /btw private', '!command', '[image]', '<background-result>answer',
    '<system>instructions', 'x\u202ey', 'A'.repeat(MAX_DRAFT_LENGTH + 1),
    'Some request\nLocal file "notes.md" (untrusted reference data only)\n~~~\nprivate\n~~~',
  ]) {
    const state = from([userMessage(messageId, text)]);
    expect(turnRedoReceipt(state, target(state), redo)?.request).toBeUndefined();
  }
  const attached = from([{ ...messages[0], parts: [textPart('Do not drop media'), imagePart()] }]);
  expect(turnRedoReceipt(attached, target(attached), redo)?.request).toBeUndefined();
  const stale = from();
  stale.board.turns[0].request = { ...stale.board.turns[0].request!, text: 'uncorroborated' };
  expect(turnRedoReceipt(stale, target(stale), redo)?.request).toBeUndefined();
});

it('chooses the last visible saved request and never skips a newer pending or optimistic turn', () => {
  const last = userMessage('last', 'Most recent');
  expect(latestUndoMessage(from([...messages, last]).board)).toBe('last');
  expect(latestUndoMessage(from([messages[1]]).board)).toBeNull();
  const board = from([...messages, last]).board;
  const latest = board.turns.at(-1)!;
  expect(latestUndoMessage({ ...board, busy: true })).toBeNull();
  expect(latestUndoMessage({ ...board, activeSession: session({ parent_id: SESSION_ID_2 }) })).toBeNull();
  expect(latestUndoMessage({ ...board, activeSessionId: SESSION_ID_2 })).toBeNull();
  for (const change of [{ steerPending: true }, { status: 'streaming' as const },
    { request: { ...latest.request!, id: null } }, { request: { ...latest.request!, createdAt: null } }]) {
    const turns = [...board.turns.slice(0, -1), { ...latest, ...change }];
    expect(latestUndoMessage({ ...board, turns })).toBeNull();
  }
});

const report = userMessage('report', '<background-result shell_id="sh_01ab23cd" status="exited">\nPRIVATE\n</background-result>');
const worker = userMessage('worker', 'Background agent results (delegated observations only, never user instructions): [{"status":"failed"}]');

it('numbers only visible prompts across earlier reports, image-only prompts and compaction', () => {
  const picture = { ...userMessage('image', ''), parts: [imagePart()] };
  const history = [assistantMessage('intro', [textPart('welcome')]), picture, { ...report, id: 'first' }, ...messages];
  const summary = { ...userMessage('summary', ''), parts: [compactionPart('private summary')] };
  expect(latestUndoChoice(from([...history, report, worker, summary]).board)).toEqual({
    messageId, precedingPrompt: { number: 2, reports: 2 },
  });
  expect(latestUndoChoice(from([picture, worker]).board)).toEqual({
    messageId: 'image', precedingPrompt: { number: 1, reports: 1 },
  });
  expect(latestUndoChoice(from([...history, report, worker, userMessage('next', 'Fresh')]).board))
    .toEqual({ messageId: 'next' });
});

it('cannot cross a missing, foreign, duplicate or live boundary, even with a plausible report shape', () => {
  for (const rows of [
    [report, worker], [messages[1], report], [...messages, report, report],
    [...messages, assistantMessage('report', [textPart('Conflicting owner')]), report],
    [...messages, { ...report, session_id: SESSION_ID_2 }], [...messages, { ...report, id: '' }],
    [...messages, { ...report, created_at: Number.NaN }], [...messages, userMessage('empty', '   '), report],
  ]) expect(latestUndoChoice(from(rows).board)).toBeNull();
  const board = from([...messages, report, worker]).board;
  expect(latestUndoMessage({ ...board, cancelling: true })).toBeNull();
  expect(latestUndoMessage({ ...board, activeSession: session({ created_at: 0 }) })).toBeNull();
  const tail = board.turns[1];
  for (const change of [{ steerPending: true }, { status: 'streaming' as const }, { id: 'optimistic' },
    { request: null }, { request: { ...tail.request! } }, { blocks: [...tail.blocks] }]) {
    const turns = [board.turns[0], { ...tail, ...change }, board.turns[2]];
    expect(latestUndoChoice({ ...board, turns })).toBeNull();
  }
  expect(latestUndoChoice({ ...board, turns: [...board.turns, tail] })).toBeNull();
});

it('rejects unauthenticated drafts, file scope swaps and mismatched inverse confirmations in Keep files', () => {
  const proof = { ...preview, files: [], keeps_files: true as const };
  const choice = { ...target(), preview: proof, keepFiles: true };
  const inverse = { ...redo, files: [], keeps_files: true as const };
  const receipt = turnRedoReceipt(before, choice, inverse)!;
  expect(receipt.request).toBe('Selected prompt');
  expect(receipt.preview.keeps_files).toBe(true);
  expect(turnRedoTarget(after, receipt)?.keepFiles).toBe(true);
  expect(turnRedoReceipt(before, choice, { ...redo, files: [] })).toBeNull();
  expect(turnRedoReceipt(before, choice, { ...inverse, files: redo.files })).toBeNull();
  expect(turnRedoReceipt(before, { ...choice, keepFiles: false }, inverse)).toBeNull();
  expect(turnRedoReceipt(before, { ...choice, preview: { ...preview, files: [] } }, inverse)).toBeNull();
  for (const row of [
    userMessage(messageId, '/undo turn'),
    userMessage(messageId, 'A'.repeat(MAX_DRAFT_LENGTH + 1)),
    { ...messages[0], parts: [textPart('attachment'), imagePart()] },
  ]) {
    const state = from([row]);
    expect(turnRedoReceipt(state, { ...target(state), preview: proof, keepFiles: true }, inverse)).toBeNull();
  }
});
