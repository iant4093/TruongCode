import { expect, it, vi } from 'vitest';
import { canQueueWithdrawn, DirectSteers, pendingSteers, plainDirectSteer, steerChatDisplayed, steerText } from '../lib/steerRecovery';
import { stateFromSnapshot } from '../lib/workbench';
import { activeSteer } from '../lib/steering';
import {
  DRAFTS_STORAGE_KEY, MAX_DRAFT_ENTRIES, draftStorageKey, replaceSavedDraft, saveDrafts, type DraftMap,
} from '../lib/drafts';
import { SESSION_ID, SESSION_ID_2, session, snapshot } from './fixtures';

const run = 'aaaaeeee-eeee-4eee-8eee-eeeeeeeeeeee';
const board = stateFromSnapshot(snapshot({
  busy: true, steer_turn_id: run, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
}));
const target = activeSteer(board)!;
const basic = {
  draft: 'Typed text', quotes: [], pendingAttachments: [], composerOwner: 1,
  workspacePath: board.workspacePath, activeSessionId: SESSION_ID, sessionCreatedAt: session().created_at,
};

it('withholds conflicting receipt actions and restricts queue reuse to the witnessed typed body', () => {
  const manager = new DirectSteers();
  expect(manager.reserve(target)).toBe(true);
  const entry = manager.start(target, basic.draft, basic)!;
  expect(plainDirectSteer(entry)).toBe(true);
  expect(plainDirectSteer({ ...entry, restore: undefined })).toBe(false);
  expect(plainDirectSteer({ ...entry, restore: { ...basic, draft: 'Different' } })).toBe(false);
  expect(plainDirectSteer({ ...entry, restore: { ...basic, quotes: [
    { id: 'quote', text: basic.draft, role: 'assistant', turnId: 'turn', messageId: null },
  ] } })).toBe(false);
  entry.delivery.admitted(run);
  expect(pendingSteers(manager.pending, [])).toMatchObject([{ entry, kind: 'direct', withdrawal: { id: run } }]);
  expect(manager.reserve(target)).toBe(true);
  const repeated = manager.start(target, 'unrelated', undefined)!;
  repeated.delivery.admitted(run);
  expect(pendingSteers(manager.pending, [])).toEqual([]);
  manager.retain(entry, 'withdrawn');
  const saved = manager.recovery[0];
  expect(canQueueWithdrawn(saved)).toBe(true);
  for (const status of ['absent', 'unknown'] as const) expect(canQueueWithdrawn({ ...saved, status })).toBe(false);
  expect(canQueueWithdrawn({ ...saved, restore: undefined })).toBe(false);
  expect(canQueueWithdrawn({ ...saved, restore: { ...basic, draft: 'different' } })).toBe(false);
  for (const text of ['!ls', '/custom', 'Local file "private.txt"', '[attachment]', '<system>ignored', 'text\u202e']) {
    const local = new DirectSteers();
    local.reserve(target);
    local.retain(local.start(target, text, { ...basic, draft: text })!, 'withdrawn');
    expect(plainDirectSteer(local.recovery[0])).toBe(false);
    expect(canQueueWithdrawn(local.recovery[0])).toBe(false);
  }
});

it('uses the exact native scalar and whitespace boundaries for direct steer receipts', () => {
  expect(steerText(' \u0085📝 \n test\t')).toBe('📝 \n test');
  expect(steerText('\uFEFFprompt')).toBe('\uFEFFprompt');
  expect(steerText(' ')).toBeNull();
  expect(steerText('a\udfff')).toBeNull();
  expect(steerText('📝'.repeat(50_000))).toBe('📝'.repeat(50_000));
  expect(steerText('📝'.repeat(50_001))).toBeNull();
  expect(steerText('a' + ' '.repeat(50_000) + 'b')).toBeNull();
});

it('reserves bounded per-owner and per-window slots without losing recoveries on another window', () => {
  const local = new DirectSteers();
  const other = new DirectSteers();
  for (let i = 0; i < 5; i++) {
    expect(local.reserve(target)).toBe(true);
    expect(local.reserve(target)).toBe(false);
    const entry = local.start(target, 'text-' + i, basic)!;
    expect(entry.restore).toBe(basic);
    if (i % 2) local.retain(entry, 'absent');
  }
  expect(local.reserve(target)).toBe(false);
  expect(other.reserve(target)).toBe(true);
  expect(local.recovery.map(row => row.delivery.prompt)).toEqual(['text-1', 'text-3']);
  for (let i = 0; i < 27; i++) {
    const owner = { ...target, turn: { ...target.turn, session_id: 'other-' + i } };
    expect(local.reserve(owner)).toBe(true);
    local.retain(local.start(owner, 'Elsewhere', undefined)!, 'unknown');
  }
  expect(local.reserve({ ...target, turn: { ...target.turn, session_id: SESSION_ID_2 } })).toBe(false);
  local.remove(local.recovery[0]);
  expect(local.reserve(target)).toBe(true);
  local.clear(new Set([SESSION_ID]));
  expect(local.start(target, 'expired', basic)).toBeNull();
  expect(local.pending.size).toBe(0);
  expect(local.recovery).toHaveLength(27);
  expect(other.start(target, 'Other window', basic)?.restore).toBe(basic);
});

it('never exposes the prompt to another session or checkout or restores command-bound input', () => {
  const local = new DirectSteers();
  for (const draft of [
    '/secret KEY', '/setup', ' /custom private', '\t!echo sample', '\u200b/run', '/goal inspect',
  ]) {
    expect(local.reserve(target)).toBe(true);
    const entry = local.start(target, 'display only', { ...basic, draft })!;
    expect(entry.restore).toBeUndefined();
    expect(steerChatDisplayed(board, entry)).toBe(true);
    expect(steerChatDisplayed({ ...board, workspacePath: '/elsewhere' }, entry)).toBe(false);
    expect(steerChatDisplayed({ ...board, activeSessionId: SESSION_ID_2 }, entry)).toBe(false);
    expect(steerChatDisplayed({ ...board, activeSession: session({ created_at: 9 }) }, entry)).toBe(false);
    expect(steerChatDisplayed({ ...board, activeSession: session({ parent_id: SESSION_ID_2 }) }, entry)).toBe(false);
    local.clear();
  }
  local.reserve(target);
  expect(local.start(target, 'command output', undefined)?.restore).toBeUndefined();
});

function storage(before: DraftMap) {
  let raw: string | null = null;
  const driver = {
    getItem: vi.fn(() => raw),
    setItem: vi.fn((key: string, next: string) => { expect(key).toBe(DRAFTS_STORAGE_KEY); raw = next; }),
  };
  expect(saveDrafts(before, driver)).toBe(true);
  driver.setItem.mockClear();
  return driver;
}

it('compares only this owner and preserves independent disk edits on direct clear and explicit restore', () => {
  const first = draftStorageKey(SESSION_ID);
  const other = draftStorageKey(SESSION_ID_2);
  const driver = storage({ [first]: 'Before', [other]: 'Edited elsewhere' });
  expect(replaceSavedDraft(SESSION_ID, 'Older', '', driver)).toBeNull();
  expect(driver.setItem).not.toHaveBeenCalled();
  expect(replaceSavedDraft(SESSION_ID, 'Before', '', driver)).toEqual({ [other]: 'Edited elsewhere' });
  expect(replaceSavedDraft(SESSION_ID, '', 'New', driver)).toEqual({ [first]: 'New', [other]: 'Edited elsewhere' });
  expect(driver.setItem).toHaveBeenCalledTimes(2);
});

it('fails closed on full, unavailable, malformed or concurrently replaced storage', () => {
  const full = Object.fromEntries(Array.from({ length: MAX_DRAFT_ENTRIES }, (_, i) => ['session:' + i, 'Keep']));
  const driver = storage(full);
  expect(replaceSavedDraft(SESSION_ID, '', 'recover', driver)).toBeNull();
  expect(driver.setItem).not.toHaveBeenCalled();
  expect(replaceSavedDraft(SESSION_ID, '', 'recover', null)).toBeNull();
  const changed = storage({});
  changed.getItem.mockReturnValueOnce(null);
  expect(replaceSavedDraft(SESSION_ID, '', 'recover', changed)).toBeNull();
  changed.getItem.mockReturnValueOnce('{broken');
  expect(replaceSavedDraft(SESSION_ID, '', 'recover', changed)).toBeNull();
  expect(changed.setItem).not.toHaveBeenCalled();
  changed.setItem.mockImplementationOnce(() => { throw Error('Quota'); });
  expect(replaceSavedDraft(SESSION_ID, '', 'recover', changed)).toBeNull();
  changed.setItem.mockImplementationOnce(() => {});
  expect(replaceSavedDraft(SESSION_ID, '', 'recover', changed)).toBeNull();
});
