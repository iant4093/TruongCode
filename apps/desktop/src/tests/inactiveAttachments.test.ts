// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { session, SESSION_ID_2 } from './fixtures';
import { draftStorageKey, saveDrafts } from '../lib/drafts';
import { reconcileProjectTrays } from '../lib/inactiveAttachments';
import { currentParkedFiles, PARKED_BUDGET, PARKED_LIMIT, type ParkedFiles } from '../lib/parkedAttachments';

type View = Parameters<typeof reconcileProjectTrays>[0];
const a = session(), b = session({ id: SESSION_ID_2 });
const text = 'Keep the exact draft';
const saved = (id: string): string => id === a.id ? text : '';
function display(row = a, workspace = 'C:/Demo'): View {
  return {
    board: { workspacePath: workspace, activeSession: row, activeSessionId: row.id,
      sessions: workspace === 'C:/Demo' ? [a, b] : [row] },
    pendingDelete: null, sessionUi: { archived: [], hidden: [] }, pendingSessionId: null,
    phase: 'ready', draft: saved(row.id), pendingAttachments: [], attachmentRead: null,
    historyCursor: null, historyDraft: '', sendingTurnId: null, shellMode: false,
    setupReconfigure: false, rejected: [], parkedAttachments: [], inactiveAttachments: [],
  };
}
function change(from: View, to: View, draft = saved): View {
  const next = { ...to, parkedAttachments: from.parkedAttachments, inactiveAttachments: from.inactiveAttachments };
  return { ...next, ...reconcileProjectTrays(from, next, draft, new Map()) };
}
function parked() {
  const here = display();
  here.pendingSessionId = b.id;
  here.pendingAttachments = [{ id: 'file', name: 'Private.txt', size: 4, data: 'body', media_type: 'text/plain' }];
  return change(here, display(b));
}
const away = () => display(b, 'D:/Other');
const empty = (view: View) => {
  expect(view.parkedAttachments).toEqual([]);
  expect(view.inactiveAttachments).toEqual([]);
};
beforeEach(() => {
  localStorage.clear();
  saveDrafts({ [draftStorageKey(a.id)]: text });
});
afterEach(() => { vi.restoreAllMocks(); localStorage.clear(); });

it('keeps inactive trays outside the active table until the exact owner and saved draft return', () => {
  const put = vi.spyOn(Storage.prototype, 'setItem');
  const prior = parked();
  const [row] = prior.parkedAttachments;
  expect(row.files[0].name).toBe('Private.txt');
  const other = change(prior, away());
  expect(other.parkedAttachments).toEqual([]);
  expect(other.inactiveAttachments).toHaveLength(1);
  expect(other.inactiveAttachments[0]).toBe(row);
  expect(currentParkedFiles(other)).toBeUndefined();
  const later = change(other, { ...away(), draft: 'Unrelated draft' });
  expect(later.inactiveAttachments).toBe(other.inactiveAttachments);
  const original = change(later, display(b));
  expect(original.inactiveAttachments).toEqual([]);
  expect(currentParkedFiles(original)).toBeUndefined();
  expect(currentParkedFiles(change(original, display()))).toBe(row);
  expect(put).not.toHaveBeenCalled();
  expect(JSON.stringify(localStorage)).not.toMatch(/Private\.txt|body/);
});

it('retires inactive trays on any intervening owner conflict, move, replacement or draft change', () => {
  const prior = parked(), here = display();
  const other = change(prior, away());
  const shifted = session({ created_at: a.created_at + 1 });
  for (const state of [
    display(a, 'D:/Other'), { ...away(), phase: 'setup' },
    { ...away(), board: { ...away().board, sessions: [a, b] } },
    { ...away(), sessionUi: { archived: [a.id], hidden: [] } },
    { ...away(), pendingDelete: { hiddenIds: [a.id] } },
  ]) empty(change(prior, state));
  for (const state of [
    { ...here, draft: 'Edited' }, { ...here, sessionUi: { archived: [], hidden: [a.id] } },
    { ...here, rejected: [{ activeSessionId: a.id }] },
    { ...here, pendingAttachments: [...prior.parkedAttachments[0].files] },
    ...[[a, a, b], [b], [shifted, b], [session({ parent_id: b.id }), b]].map(sessions =>
      ({ ...here, board: { ...here.board, sessions } })),
  ]) empty(change(other, state));
  empty(change(prior, away(), () => 'Changed in memory'));
  empty(change(other, here, () => 'Changed while away'));
  saveDrafts({ [draftStorageKey(a.id)]: 'Changed on disk' });
  empty(change(prior, away()));
  empty(change(other, display(b)));
});

it('shares the six-row and twenty-MiB allowances with inactive trays, retaining recent rows first', () => {
  const prior = parked(), [row] = prior.parkedAttachments;
  function foreign(index: number, bytes = 4): ParkedFiles {
    return { ...row, workspace: 'D:/Project' + index, session: '11111111-1111-4111-8111-' +
      String(index).padStart(12, '0'), bytes };
  }
  expect(PARKED_LIMIT).toBe(6);
  expect(PARKED_BUDGET).toBe(20 * 1024 * 1024);
  const six = Array.from({ length: 6 }, (_, i) => foreign(i));
  const full = change({ ...prior, inactiveAttachments: six }, display(b));
  expect(full.parkedAttachments).toEqual([row]);
  expect(full.inactiveAttachments).toEqual(six.slice(0, 5));
  expect(change(full, away()).inactiveAttachments).toEqual([row, ...six.slice(0, 5)]);
  const boundary = foreign(9, PARKED_BUDGET - row.bytes);
  const capped = change({ ...prior, inactiveAttachments: [boundary, ...six] }, display(b));
  expect(capped.inactiveAttachments).toEqual([boundary]);
  const older = change({ ...prior, inactiveAttachments:
    [foreign(9, boundary.bytes + 1), six[0], six[0], six[1]] }, display(b));
  expect(older.inactiveAttachments).toEqual(six.slice(0, 2));
});
