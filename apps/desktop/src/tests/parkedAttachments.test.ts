// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { session, SESSION_ID, SESSION_ID_2 } from './fixtures';
import {
  afterExternalEdit, appendedFiles, canHoldFiles, currentParkedFiles, heldAfterExternalEdit, heldFiles, ownsHeldFollowUp,
  reconcileAttachments, retainSavedSubmission, stillSaved, type ParkedFiles,
} from '../lib/parkedAttachments';
import { saveDrafts, DRAFTS_STORAGE_KEY, draftStorageKey } from '../lib/drafts';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { moveHeldMarks, saveMarks } from '../lib/attachmentMentions';
import { HeldEdits } from '../lib/heldEdit';
import { removeHeldForUndo } from '../lib/heldUndo';
import { recoveryFull, MAX_UNSENT_MEDIA_BYTES, type UnsentMessage } from '../lib/sendRecovery';
import type { PendingAttachment, PendingImage } from '../lib/attachments';

type State = Parameters<typeof currentParkedFiles>[0];
const a = session(), b = session({ id: SESSION_ID_2 });
const note = 'Look @猫.png';
function image(): PendingImage {
  return { id: 'item1', media_type: 'image/png', name: '猫 📷.png', size: 8, data: 'iVBORw0KGgo=',
    previewUrl: 'data:image/png;base64,iVBORw0KGgo=', mentions: [{ label: '猫.png', start: 5 }] };
}
const context: PendingAttachment = {
  id: 'item2', media_type: 'text/plain', name: 'résumé.txt', size: 4, data: 'text',
};
function display(row = a, change: Partial<State> = {}): State {
  return {
    board: { workspacePath: 'C:/Demo', activeSession: row, activeSessionId: row.id, sessions: [a, b] },
    pendingDelete: null, sessionUi: { archived: [], hidden: [] }, pendingSessionId: null,
    phase: 'ready', draft: row === a ? note : '', pendingAttachments: [], attachmentRead: null,
    historyCursor: null, historyDraft: '', sendingTurnId: null, shellMode: false,
    setupReconfigure: false, rejected: [], parkedAttachments: [], ...change,
  };
}
const source = (change: Partial<State> = {}) =>
  display(a, { pendingAttachments: [image(), context], pendingSessionId: b.id, ...change });
const saved = (id: string) => id === SESSION_ID ? note : '';
const switchTo = (from = source(), to = display(b)) => reconcileAttachments(from, to, saved, new Map());
const back = (rows: readonly ParkedFiles[]) => display(a, { parkedAttachments: rows });
beforeEach(() => {
  localStorage.clear();
  saveDrafts({ [draftStorageKey(a.id)]: note });
});
afterEach(() => { vi.restoreAllMocks(); localStorage.clear(); });

it('retains only the ordered, immutable files and intact marks for the same Windows root', () => {
  const put = vi.spyOn(Storage.prototype, 'setItem');
  const file = image();
  const rows = switchTo(source({ pendingAttachments: [context, file] }));
  expect(rows).toHaveLength(1);
  const original = rows[0];
  expect(original.files).toEqual([context, file]);
  expect(original.bytes).toBe(12);
  expect(stillSaved(original)).toBe(true);
  expect(currentParkedFiles(display(b, { parkedAttachments: rows }))).toBeUndefined();
  expect(currentParkedFiles(back(rows))).toBe(original);
  file.name = 'replacement.png';
  file.mentions![0].start = 0;
  expect(original.files[1]).toEqual(image());
  expect(put).not.toHaveBeenCalled();
  expect(JSON.stringify(localStorage)).not.toMatch(/iVBOR|猫 📷|résumé/);
});

it('links only existing marks to the actual draft during history navigation, never a recalled prompt', () => {
  const file = image();
  const marks = saveMarks([file]);
  delete file.mentions;
  const rows = reconcileAttachments(
    source({ draft: 'old prompt', historyCursor: 0, historyDraft: note, pendingAttachments: [file] }),
    display(b), saved, marks);
  expect(rows[0].draft).toBe(note);
  expect(rows[0].files[0]).toEqual(image());
  expect(switchTo(source({ pendingAttachments: [file] }))[0].files[0].mentions).toBeUndefined();
  expect(currentParkedFiles({ ...back(rows), historyCursor: 0, historyDraft: note })).toBeUndefined();
});

it('refuses unstaged payloads, stale owners, ambiguous sessions and pending or failed sends', () => {
  const image1 = image();
  for (const file of [{ ...image1, data: 'altered' }, { ...image1, previewUrl: 'https://invalid.test' },
    { ...image1, size: 1 }, { ...image1, name: 'a/b.png' }, { ...image1, name: 'x\u202e.png' },
    { ...context, size: 42 }, { ...context, name: 'a/b.txt' }]) {
    expect(switchTo(source({ pendingAttachments: [file] }))).toEqual([]);
  }
  expect(switchTo(source({ pendingAttachments: [image1, image()] }))).toEqual([]);
  for (const change of [
    { setupReconfigure: true }, { attachmentRead: Symbol() }, { sendingTurnId: 'turn' },
    { shellMode: true }, { pendingSessionId: null }, { retainedSubmission: {} }, { phase: 'loading' },
    { rejected: [{ activeSessionId: a.id }] }, { sessionUi: { hidden: [a.id], archived: [] } },
    { board: { ...source().board, sessions: [a, b, a] } },
    { board: { ...source().board, activeSession: session({ parent_id: b.id }) } },
    { board: { ...source().board, activeSession: null } },
    { draft: '/secret name' }, { draft: 'unsaved text' },
  ]) expect(switchTo(source(change))).toEqual([]);
});

it('parks a primary while inspecting a visible descendant and never offers its tray to a worker', () => {
  const direct = { ...b, parent_id: a.id };
  const nested = session({ id: '33333333-3333-4333-8333-333333333333', parent_id: b.id });
  const sessions = [a, direct, nested];
  const visit = (row: typeof b) => display(row, { board: { ...display(row).board, sessions } });
  for (const worker of [direct, nested]) {
    const from = source({ board: visit(a).board, pendingSessionId: worker.id });
    const rows = switchTo(from, visit(worker));
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ session: a.id, created: a.created_at, draft: note, files: [image(), context] });
    expect(currentParkedFiles({ ...visit(worker), parkedAttachments: rows })).toBeUndefined();
    expect(currentParkedFiles({ ...visit(a), parkedAttachments: rows })).toBe(rows[0]);
    expect(switchTo({ ...from, board: visit(worker).board, pendingSessionId: a.id }, visit(a))).toEqual([]);
  }
});

it('requires the exact visible worker chain before and after the navigation', () => {
  const mid = { ...b, parent_id: a.id };
  const leaf = session({ id: '33333333-3333-4333-8333-333333333333', parent_id: mid.id });
  const foreign = session({ id: '44444444-4444-4444-8444-444444444444' });
  const sessions = [a, mid, leaf, foreign];
  const from = source({ pendingSessionId: leaf.id, board: { ...source().board, sessions } });
  const to = display(leaf, { board: { ...display(leaf).board, sessions } });
  for (const rows of [
    [a, leaf], [a, mid], [...sessions, leaf], [...sessions, { ...mid, id: ' ' + mid.id }],
    [a, { ...mid, parent_id: leaf.id }, leaf], [a, { ...mid, parent_id: foreign.id }, leaf, foreign],
    [a, { ...mid, created_at: 0 }, leaf], [a, { ...mid, created_at: mid.created_at + 1 }, leaf],
    [a, mid, { ...leaf, parent_id: a.id }], [a, mid, { ...leaf, created_at: leaf.created_at + 1 }],
  ]) {
    expect(switchTo({ ...from, board: { ...from.board, sessions: rows } }, to)).toEqual([]);
    expect(switchTo(from, { ...to, board: { ...to.board, sessions: rows } })).toEqual([]);
  }
  for (const change of [
    { sessionUi: { archived: [mid.id], hidden: [] } }, { sessionUi: { archived: [], hidden: [leaf.id] } },
    { pendingDelete: { hiddenIds: [mid.id] } }, { rejected: [{ activeSessionId: leaf.id }] },
  ]) {
    expect(switchTo({ ...from, ...change }, to)).toEqual([]);
    expect(switchTo(from, { ...to, ...change })).toEqual([]);
  }
  for (const change of [
    { pendingSessionId: mid.id }, { board: { ...to.board, activeSession: mid } },
    { board: { ...to.board, activeSession: { ...leaf, created_at: leaf.created_at + 1 } } },
    { board: { ...to.board, activeSession: { ...leaf, parent_id: a.id } } },
    { board: { ...to.board, workspacePath: 'C:/different' } },
  ]) expect(switchTo(from, { ...to, ...change })).toEqual([]);
});

it('retires recovery after edit, new file, workspace change, replacement, hide, archive and deletion', () => {
  const rows = switchTo();
  const here = back(rows);
  for (const change of [
    { draft: 'changed' }, { pendingAttachments: [image()] }, { pendingDelete: { hiddenIds: [a.id] } },
    { sessionUi: { archived: [a.id], hidden: [] } }, { sessionUi: { archived: [], hidden: [a.id] } },
    { board: { ...here.board, sessions: [b] } }, { board: { ...here.board, workspacePath: '/work/demo' } },
    { board: { ...here.board, activeSession: session({ created_at: a.created_at + 1 }) } },
    { board: { ...here.board, sessions: [session({ parent_id: b.id }), b] } },
    { rejected: [{ activeSessionId: a.id }] },
  ]) {
    const next = { ...here, ...change };
    expect(currentParkedFiles(next)).toBeUndefined();
    expect(switchTo(here, next)).toEqual([]);
  }
  expect(reconcileAttachments(here, here, () => '', new Map())).toEqual([]);
});

it('rechecks storage only on return when another window edited the draft before its event arrived', () => {
  const rows = switchTo();
  const away = display(b, { parkedAttachments: rows });
  saveDrafts({ [draftStorageKey(a.id)]: 'Edited elsewhere' });
  const reads = vi.spyOn(Storage.prototype, 'getItem');
  const writes = vi.spyOn(Storage.prototype, 'setItem');
  expect(switchTo(away, away)).toBe(rows);
  expect(reads).not.toHaveBeenCalled();
  expect(switchTo(away, back(rows))).toEqual([]);
  expect(reads).toHaveBeenCalledWith(DRAFTS_STORAGE_KEY);
  expect(writes).not.toHaveBeenCalled();
});

it('observes intervening external edits even if a later write brought the original draft back', () => {
  const rows = switchTo();
  const change = (key: string, value: unknown) => new StorageEvent('storage', { key, newValue: JSON.stringify(value) });
  expect(afterExternalEdit(rows, change('other', {}))).toBe(rows);
  expect(afterExternalEdit(rows, change(DRAFTS_STORAGE_KEY, {
    version: 1, drafts: { [draftStorageKey(a.id)]: note },
  }))).toBe(rows);
  expect(afterExternalEdit(rows, change(DRAFTS_STORAGE_KEY, {
    version: 1, drafts: { [draftStorageKey(a.id)]: 'changed' },
  }))).toEqual([]);
  expect(afterExternalEdit(rows, change(SESSION_STATE_STORAGE_KEY, { hidden: [a.id] }))).toEqual([]);
  expect(afterExternalEdit(rows, new StorageEvent('storage'))).toEqual([]);
  localStorage.setItem(DRAFTS_STORAGE_KEY, 'invalid');
  expect(stillSaved(rows[0])).toBe(false);
});

it('checks bound chat ownership even when the original draft bytes return', () => {
  const rows = switchTo();
  const { session, workspace, created } = rows[0];
  const key = draftStorageKey(session);
  const wire = (path: string, createdAt: number) => JSON.stringify({
    version: 1, drafts: { [key]: note }, owners: { [key]: { workspace: path, createdAt } },
  });
  const event = (newValue: string) => new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY, newValue });
  localStorage.setItem(DRAFTS_STORAGE_KEY, wire(workspace, created));
  expect(stillSaved(rows[0])).toBe(true);
  expect(afterExternalEdit(rows, event(wire(workspace, created)))).toBe(rows);
  for (const changed of [wire(workspace, created + 1), wire('/other', created)]) {
    localStorage.setItem(DRAFTS_STORAGE_KEY, changed);
    expect(stillSaved(rows[0])).toBe(false);
    expect(afterExternalEdit(rows, event(changed))).toEqual([]);
  }
});

it('bounds the list by both chat count and aggregate bytes without splitting or swapping files', () => {
  const chats = Array.from({ length: 9 }, (_, i) =>
    session({ id: String(i) + '4444444-4444-4444-8444-444444444444' }));
  const state = (index: number) => display(chats[index], {
    board: { ...display().board, sessions: chats, activeSessionId: chats[index].id, activeSession: chats[index] },
  });
  let rows: readonly ParkedFiles[] = [];
  for (let i = 0; i < 8; i++) {
    const prev = { ...state(i), pendingSessionId: chats[i + 1].id, pendingAttachments: [image(), context] };
    rows = switchTo(prev, { ...state(i + 1), parkedAttachments: rows });
  }
  expect(rows.map(row => row.session)).toEqual(chats.slice(2, 8).reverse().map(chat => chat.id));
  const large = rows.map(row => ({ ...row, bytes: 12 * 1024 * 1024 }));
  const full = { ...state(8), parkedAttachments: large };
  expect(switchTo(full, full)).toEqual([large[0]]);
});

const held: UnsentMessage = {
  draft: note, pendingAttachments: [image()], quotes: [], activeSessionId: a.id, workspacePath: 'C:/Demo',
  sessionCreatedAt: a.created_at, composerOwner: 4, sequence: 8, heldForReview: true,
};

it('holds a detached, exact staged tray without changing storage, adding permissions or reviving broken marks', () => {
  const write = vi.spyOn(Storage.prototype, 'setItem');
  const staged = image();
  const state = display(a, { pendingAttachments: [context, staged] });
  const files = heldFiles(state)!;
  expect(files).toEqual([context, image()]);
  staged.mentions![0].start = 0;
  expect(files[1]).toEqual(image());
  expect(heldFiles(state)).toBeUndefined();
  expect(heldFiles(display(a, { pendingAttachments: [context], draft: '' }))).toEqual([context]);
  expect(write).not.toHaveBeenCalled();
});

it('refuses incomplete owners, pending work, private commands, history and partially invalid trays', () => {
  const state = display(a, { pendingAttachments: [image()] });
  for (const change of [
    { shellMode: true }, { pendingSessionId: b.id }, { historyCursor: 0 }, { pendingAttachments: [] },
    { sessionUi: { hidden: [], archived: [a.id] } }, { pendingDelete: { hiddenIds: [a.id] } },
    { attachmentRead: Symbol() }, { setupReconfigure: true }, { sendingTurnId: 'pending' },
    { draft: ' /demo:review files' }, { draft: '\u200b/secret EXAMPLE' }, { draft: '/con' }, { draft: '/goal x' },
    { board: { ...state.board, sessions: [a, a] } }, { board: { ...state.board, activeSession: null } },
    { board: { ...state.board, activeSessionId: null } }, { board: { ...state.board, sessions: [b] } },
    { board: { ...state.board, activeSession: { ...a, parent_id: b.id } } },
  ]) expect(canHoldFiles({ ...state, ...change })).toBe(false);
  expect(heldFiles({ ...state, pendingAttachments: [image(), image()] })).toBeUndefined();
  expect(heldFiles({ ...state, pendingAttachments: [image(), { ...context, size: 2 }] })).toBeUndefined();
});

it('keeps the shared recovery cap and exact owner without disturbing a separate parked tray', () => {
  expect(ownsHeldFollowUp(display(b), held)).toBe(true);
  for (const row of [
    { ...held, sessionCreatedAt: undefined }, { ...held, sessionCreatedAt: 4 },
    { ...held, workspacePath: 'D:/Demo' }, { ...held, activeSessionId: null },
  ]) expect(ownsHeldFollowUp(display(a), row)).toBe(false);
  const pendingAttachments = [{ ...image(), size: MAX_UNSENT_MEDIA_BYTES / 2 }];
  expect(recoveryFull([{ ...held, pendingAttachments }], { pendingAttachments })).toBe(false);
  expect(recoveryFull([{ ...held, pendingAttachments }, held], { pendingAttachments })).toBe(true);
  expect(switchTo(source({ rejected: [held] }), display(b, { rejected: [held] }))).toHaveLength(1);
  const failed = { ...held, heldForReview: undefined };
  const entries = [held, failed];
  const edit = new StorageEvent('storage', { key: DRAFTS_STORAGE_KEY, newValue: '{}' });
  expect(heldAfterExternalEdit(entries, edit)).toBe(entries);
  const hide = new StorageEvent('storage', { key: SESSION_STATE_STORAGE_KEY,
    newValue: JSON.stringify({ version: 1, hidden: [a.id] }) });
  expect(heldAfterExternalEdit(entries, hide)).toEqual([failed]);
});

it('appends only the exact held tray and checks its marks before moving any file', () => {
  const put = vi.spyOn(Storage.prototype, 'setItem');
  const staged = image();
  const files = heldFiles(display(a, { pendingAttachments: [context, staged] }))!;
  const row = { ...held, pendingAttachments: files };
  const prefix = '🐾 @猫.png\n\n';
  const merged = prefix + note;
  expect(Object.isFrozen(files)).toBe(true);
  staged.mentions![0].start = 1;
  const appended = appendedFiles(row, merged)!;
  expect(appended).toEqual([context, { ...image(), mentions: [{ start: prefix.length + 5, label: '猫.png' }] }]);
  expect(files).toEqual([context, image()]);
  for (const pendingAttachments of [[...files], [...files].reverse(), [context], [context, staged]]) {
    expect(appendedFiles({ ...row, pendingAttachments }, merged)).toBeUndefined();
  }
  expect(appendedFiles({ ...row, draft: 'Other' }, prefix + 'Other')).toBeUndefined();
  expect(appendedFiles({ ...row, heldForReview: undefined }, merged)).toBeUndefined();
  expect(put).not.toHaveBeenCalled();
});

const caret = { start: 0, end: 0, direction: 'none', top: 0 } as const;

it('moves only existing linked spans through successive held edits, preserving order, bytes and append eligibility', () => {
  const put = vi.spyOn(Storage.prototype, 'setItem');
  const files = heldFiles(display(a, { pendingAttachments: [context, image()] }))!;
  const row = Object.freeze({ ...held, pendingAttachments: files });
  const edits = new HeldEdits();
  expect(edits.open(row)).toBe(true);
  expect(edits.open(row)).toBe(false);
  const edit = edits.current(row)!;
  expect(edits.current({ ...row })).toBeUndefined();
  const first = '🐱 Query ' + note;
  expect(edits.remember(row, edit, first, caret)).toBe(true);
  const revised = first + ' in 🗼';
  const selection = { start: 1, end: 6, direction: 'backward' as const, top: 5 };
  expect(edits.remember(row, edit, revised, selection)).toBe(true);
  expect(edit).toMatchObject({ revision: 2, ...selection });
  expect(edits.replacement(row, edit, 1)).toBeUndefined();
  expect(edits.close(row, edit, 1)).toBe(false);
  const next = edits.replacement(row, edit, 2)!;
  expect(next.draft).toBe(revised);
  expect(next.quotes).toBe(row.quotes);
  expect(next.pendingAttachments).toEqual([
    context, { ...image(), mentions: [{ label: '猫.png', start: revised.indexOf('@猫.png') }] },
  ]);
  expect(Object.isFrozen(next.pendingAttachments)).toBe(true);
  expect(Object.isFrozen(next.pendingAttachments[1].mentions)).toBe(true);
  expect(appendedFiles(next, 'also\n\n' + revised)?.[1].mentions?.[0].start).toBe(6 + revised.indexOf('@猫.png'));
  expect(row.draft).toBe(note);
  expect(row.pendingAttachments[1]).toEqual(image());
  expect(edits.close(row, edit, 2)).toBe(true);
  expect(edits.remember(row, edit, 'Late', caret)).toBe(false);
  expect(edits.replacement(row, edit, 2)).toBeUndefined();
  expect(put).not.toHaveBeenCalled();
});

it('declines ambiguous or damaged links, preserving an invalid edit until corrected or cancelled', () => {
  const original = heldFiles(display(a, { pendingAttachments: [image()] }))!;
  const row = Object.freeze({ ...held, pendingAttachments: original });
  const edits = new HeldEdits();
  expect(edits.open(row)).toBe(true);
  const edit = edits.current(row)!;
  for (const text of ['Look @猫.png @猫.png', 'Look @猫.png-2', 'Look', 'Look @another.png', '']) {
    expect(edits.remember(row, edit, text, caret)).toBe(true);
    expect(edits.current(row)?.value).toBe(text);
    expect(edits.replacement(row, edit, edit.revision)).toBeUndefined();
  }
  expect(edits.remember(row, edit, note, caret)).toBe(true);
  expect(edits.replacement(row, edit, edit.revision)?.pendingAttachments).toEqual(original);
  expect(moveHeldMarks([image(), { ...image(), id: 'other' }], note, note)).toBeUndefined();
  expect(edits.open({ ...row, pendingAttachments: [...original] })).toBe(false);
  expect(edits.open({ ...row, heldForReview: undefined })).toBe(false);
});

it('keeps a files-only edit local, bounded and separate from commands and protected text', () => {
  const files = heldFiles(display(a, { draft: '', pendingAttachments: [context] }))!;
  const row = Object.freeze({ ...held, draft: '', pendingAttachments: files });
  const edits = new HeldEdits();
  expect(edits.open(row)).toBe(true);
  const edit = edits.current(row)!;
  for (const text of ['/new', ' !shell', '\u200d/command', 'secret=sample', '[attachment 1]']) {
    expect(edits.remember(row, edit, text, caret)).toBe(true);
    expect(edits.replacement(row, edit, edit.revision)).toBeUndefined();
  }
  const ordinary = 'Read the literal @résumé.txt';
  expect(edits.remember(row, edit, ordinary, caret)).toBe(true);
  expect(edits.remember(row, edit, 'x'.repeat(50_001), caret)).toBe(false);
  expect(edit.value).toBe(ordinary);
  const next = edits.replacement(row, edit, edit.revision)!;
  expect(next.pendingAttachments).toBe(files);
  expect(next.pendingAttachments[0].mentions).toBeUndefined();
  expect(edits.remember(row, edit, '', caret)).toBe(true);
  expect(edits.replacement(row, edit, edit.revision)?.draft).toBe('');
});

it('undoes a single discarded hold once at the same index with exact in-memory attachments and marks', () => {
  const put = vi.spyOn(Storage.prototype, 'setItem');
  const files = heldFiles(display(a, { pendingAttachments: [context, image()] }))!;
  const row = Object.freeze({ ...held, pendingAttachments: files });
  const rows = [{ ...row, sequence: 9 }, row, { ...row, sequence: 7 }];
  const removal = removeHeldForUndo(rows, row, 100)!;
  expect(removal.next).toEqual([rows[0], rows[2]]);
  expect(Object.isFrozen(removal.next)).toBe(true);
  const restored = removal.restore(removal.next, 8_099)!;
  expect(restored).not.toBe(rows);
  for (const [i, item] of rows.entries()) expect(restored[i]).toBe(item);
  expect(restored[1].pendingAttachments).toBe(files);
  expect(removal.restore(removal.next, 8_099)).toBeUndefined();
  expect(put).not.toHaveBeenCalled();
});

it('refuses expired, replaced, duplicated, oversized or reconstructed held undo records', () => {
  const files = heldFiles(display(a, { pendingAttachments: [image()] }))!;
  const row = Object.freeze({ ...held, pendingAttachments: files });
  for (const time of [99, 8_100, NaN]) {
    const removal = removeHeldForUndo([row], row, 100)!;
    expect(removal.restore(removal.next, time)).toBeUndefined();
    expect(removal.restore(removal.next, 101)).toBeUndefined();
  }
  const stale = removeHeldForUndo([row], row, 100)!;
  expect(stale.restore([...stale.next], 101)).toBeUndefined();
  expect(stale.restore(stale.next, 101)).toBeUndefined();
  expect(removeHeldForUndo([row], held)).toBeUndefined();
  expect(removeHeldForUndo([row, { ...row }], row)).toBeUndefined();
  for (const invalid of [
    { ...row, heldForReview: undefined }, { ...row, pendingAttachments: [...files] },
  ]) {
    Object.freeze(invalid);
    expect(removeHeldForUndo([invalid], invalid)).toBeUndefined();
  }
  const pendingAttachments = [{ ...image(), size: MAX_UNSENT_MEDIA_BYTES }];
  expect(removeHeldForUndo([row, { ...row, sequence: 9, pendingAttachments }], row)).toBeUndefined();
});

it('retains inaccessible messages in the same budget until an exact saved owner returns', () => {
  const away = display(b, { board: { ...display(b).board, workspacePath: '/work/other', sessions: [b] } });
  for (const row of [held, { ...held, heldForReview: undefined }]) {
    expect(retainSavedSubmission(away, row)).toBe(true);
    expect(ownsHeldFollowUp(away, row)).toBe(false);
    expect(retainSavedSubmission(display(a), row)).toBe(true);
    expect(ownsHeldFollowUp(display(a), row)).toBe(true);
    for (const patch of [
      { board: { ...away.board, workspacePath: '../unknown' } },
      { board: { ...away.board, sessions: [a, b] } },
      { board: { ...display().board, sessions: [a, a] } },
      { board: { ...display().board, sessions: [] } },
      { board: { ...display().board, sessions: [session({ created_at: a.created_at + 1 })] } },
      { board: { ...display().board, sessions: [session({ parent_id: b.id })] } },
      { pendingDelete: { hiddenIds: [a.id] } },
      { sessionUi: { archived: [a.id], hidden: [] } },
      { sessionUi: { archived: [], hidden: [a.id] } },
      { phase: 'loading' },
    ]) expect(retainSavedSubmission({ ...away, ...patch }, row)).toBe(false);
    expect(retainSavedSubmission(away, { ...row, sessionCreatedAt: undefined })).toBe(false);
    expect(retainSavedSubmission(away, { ...row, workspacePath: '../unknown' })).toBe(false);
  }
});
