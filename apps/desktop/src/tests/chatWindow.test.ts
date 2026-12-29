import { expect, it } from 'vitest';
import type { ChatWindowMessage, ChatWindowSnapshot } from '../contract';
import {
  chatMatches, chatWindowTarget, FIND_LIMIT, newWindowRow, sameChatWindowTarget, validChatSnapshot,
} from '../lib/chatWindow';
import { paletteCommands, type PaletteCommandInput } from '../lib/palette';
import { sessionMenuSections } from '../lib/sessionActions';
import { shortcutHints } from '../lib/view';
import { MESSAGE_ID, NOW, SESSION_ID, SESSION_ID_2, session } from './fixtures';

const primary = session();
const board = { activeSession: primary, activeSessionId: primary.id, sessions: [primary], workspacePath: '/work/demo' };
const source = { board, overview: null, sessionUi: { hidden: [], archived: [] }, pendingDelete: null };
const message: ChatWindowMessage = { id: MESSAGE_ID, role: 'user', text: 'plain text', clipped: false };
const snapshot: ChatWindowSnapshot = {
  session_id: SESSION_ID, created_at: NOW, title: '', model_id: 'model', mode: 'build',
  busy: false, truncated: false, messages: [message],
};

it('accepts only a blank fresh window receipt and drops fields outside the session row', () => {
  const fresh = session({ title: '', created_at: NOW, updated_at: NOW });
  expect(newWindowRow({ ...fresh, messages: ['not for workbench'] })).toEqual(fresh);
  for (const change of [
    { title: 'existing' }, { id: 'bad' }, { created_at: 0, updated_at: 0 }, { updated_at: NOW + 1 },
    { parent_id: SESSION_ID_2 }, { mode: 'other' }, { model_id: '' }, { fork_origin: {} },
  ]) expect(newWindowRow({ ...fresh, ...change })).toBeUndefined();
});

it('opens only a current visible primary with the exact workspace and creation time', () => {
  const target = chatWindowTarget(source)!;
  expect(target).toEqual({ sessionId: SESSION_ID, workspacePath: '/work/demo', createdAt: primary.created_at });
  expect(sameChatWindowTarget(target, chatWindowTarget(source, primary, board.workspacePath))).toBe(true);
  expect(sameChatWindowTarget(target, { ...target, createdAt: NOW })).toBe(false);
  expect(chatWindowTarget(source, primary, '/other')).toBeNull();
  expect(chatWindowTarget(source, { ...primary, created_at: NOW })).toBeNull();
  for (const invalid of [
    { ...source, board: { ...board, workspacePath: 'relative' } },
    { ...source, board: { ...board, activeSessionId: SESSION_ID_2 } },
    { ...source, board: { ...board, activeSession: null } },
    { ...source, board: { ...board, activeSession: { ...primary, parent_id: SESSION_ID_2 } } },
    { ...source, board: { ...board, sessions: [] } },
    { ...source, board: { ...board, sessions: [primary, { ...primary, created_at: NOW }] } },
    { ...source, overview: { sessions: [{ ...primary, workspace_path: '/other' }] } },
    { ...source, pendingDelete: { hiddenIds: [primary.id] } },
    { ...source, sessionUi: { hidden: [primary.id], archived: [] } },
    { ...source, sessionUi: { hidden: [], archived: [primary.id] } },
  ]) expect(chatWindowTarget(invalid)).toBeNull();
});

it('exposes native chat actions for the active root while a turn runs and explains blocked states', () => {
  const input: PaletteCommandInput = {
    hints: shortcutHints(true), hasSession: true, busy: true, inspectorOpen: false,
    canPrevious: false, canNext: false, canUnseen: false, canCycleVariant: false,
  };
  const find = (args: Partial<PaletteCommandInput>) =>
    paletteCommands({ ...input, ...args }).find((row) => row.id === 'chat-window');
  expect(find({})).toBeUndefined();
  const create = (args: Partial<PaletteCommandInput>) =>
    paletteCommands({ ...input, ...args }).find(row => row.id === 'new-chat-window');
  expect(create({})).toBeUndefined();
  expect(create({ hasSession: false, chatWindow: { newShortcut: 'Ctrl+Shift+N' } }))
    .toMatchObject({ disabled: false, shortcut: 'Ctrl+Shift+N' });
  expect(create({ chatWindow: {}, worker: true })?.disabled).toBe(true);
  expect(create({ chatWindow: { newBlocked: 'Pending' } })?.disabledReason).toBe('Pending');
  expect(find({ chatWindow: {} })?.disabled).toBe(false);
  expect(find({ chatWindow: {}, worker: true })?.disabled).toBe(true);
  expect(find({ chatWindow: {}, hasSession: false })?.disabled).toBe(true);
  expect(find({ chatWindow: { blocked: 'Opening' } })?.disabledReason).toBe('Opening');
  const menu = { pinned: false, archived: false, unread: false, muted: false, hidden: false, isChild: false };
  const action = (extra: Partial<Parameters<typeof sessionMenuSections>[0]>) =>
    sessionMenuSections({ ...menu, ...extra }).flatMap((group) => group.items).find((item) => item.id === 'chat-window');
  expect(action({})).toBeUndefined();
  expect(action({ chatWindow: {}, running: true })?.disabled).toBe(false);
  for (const option of ['hidden', 'archived', 'crossProject', 'isChild']) {
    expect(action({ chatWindow: {}, [option]: true })).toBeUndefined();
  }
});

it('validates reply identity, supported modes, text-only roles and exact message shape', () => {
  expect(validChatSnapshot(snapshot, null)).toBe(true);
  expect(validChatSnapshot({ ...snapshot, title: 'Retitled', mode: 'plan', model_id: 'changed' }, snapshot)).toBe(true);
  for (const invalid of [
    null, false, [], {}, { ...snapshot, created_at: NOW + 1 }, { ...snapshot, session_id: SESSION_ID_2 },
    { ...snapshot, title: 'x'.repeat(513) }, { ...snapshot, model_id: '🎉'.repeat(129) },
    { ...snapshot, mode: 'root' }, { ...snapshot, busy: 0 }, { ...snapshot, truncated: 'false' },
    { ...snapshot, workspace: '/private' }, { ...snapshot, messages: [message, message] },
    ...[null, { ...message, id: 'private text' }, { ...message, clipped: null },
      { ...message, role: 'tool' }, { ...message, role: 'system' }, { ...message, token: 'secret' },
      { ...message, text: { image: 'raw' } }].map((value) => ({ ...snapshot, messages: [value] })),
  ]) expect(validChatSnapshot(invalid, snapshot)).toBe(false);
});

it('applies native UTF-8 limits to each field, message count and the whole transcript', () => {
  const limit = '🌲'.repeat(16_384);
  const valid = (n: number, text: string) => validChatSnapshot({
    ...snapshot,
    messages: Array.from({ length: n }, (_, i) => ({
      ...message, text, id: String(i + 1).padStart(8, '0') + MESSAGE_ID.slice(8),
    })),
  }, snapshot);
  expect(valid(160, 'small')).toBe(true);
  expect(valid(161, '')).toBe(false);
  expect(valid(1, limit + 'x')).toBe(false);
  expect(valid(16, limit)).toBe(true);
  expect(valid(17, limit)).toBe(false);
});

it('finds literal Unicode text without interpreting metacharacters or building unbounded highlights', () => {
  const text = 'π [a-z]+? 😄 Π [a-z]+?';
  const find = (query: string) => chatMatches([{ ...message, text }], query).matches.map((m) => text.slice(m.start, m.end));
  expect(find('π')).toEqual(['π', 'Π']);
  expect(find('[a-z]+?')).toEqual(['[a-z]+?', '[a-z]+?']);
  expect(find('😄')).toEqual(['😄']);
  expect(find('.*')).toEqual([]);
  expect(find('')).toEqual([]);
  const saturated = chatMatches([{ ...message, text: 'A'.repeat(65_536) }], 'a');
  expect(saturated.limited).toBe(true);
  expect(saturated.grouped.get(MESSAGE_ID)).toHaveLength(FIND_LIMIT);
});

it('counts a full snapshot exactly and wraps across blocks and 64 KiB message ends', () => {
  const messages = Array.from({ length: 16 }, (_, i) => ({
    ...message, text: 'A'.repeat(65_536), id: String(i + 1).padStart(8, '0') + MESSAGE_ID.slice(8),
  }));
  expect(validChatSnapshot({ ...snapshot, messages }, snapshot)).toBe(true);
  const find = chatMatches(messages, 'a');
  expect(find.total).toBe(1_048_576);
  expect(find.matches).toHaveLength(FIND_LIMIT);
  const last = find.step(undefined, -1)!;
  expect(last).toEqual({ index: find.total - 1, id: messages[15].id, start: 65_535, end: 65_536 });
  expect(find.near(last).matches.at(-1)).toEqual(last);
  expect(find.step(last, 1)).toEqual(find.match);
  for (const start of [1023, 65_535]) {
    const before = { id: messages[0].id, index: start, start, end: start + 1 };
    const after = find.step(before, 1)!;
    expect(after).toEqual({
      id: messages[start === 1023 ? 0 : 1].id, index: start + 1,
      start: (start + 1) % 65_536, end: (start + 1) % 65_536 + 1,
    });
    const page = find.near(after);
    expect(page.matches).toHaveLength(FIND_LIMIT);
    expect(page.matches[FIND_LIMIT / 2]).toEqual(after);
    expect(page.match).toEqual(after);
    expect(find.step(after, -1)).toEqual(before);
  }
});

it('uses whole source graphemes, explicit accents, whitespace and literal query limits', () => {
  const text = 'Cafe\u0301 CAFÉ cafe Straße ﬀ 👩‍💻';
  const find = (q: string) => chatMatches([{ ...message, text }], q).matches.map((m) => text.slice(m.start, m.end));
  expect(find('cafe')).toEqual(['Cafe\u0301', 'CAFÉ', 'cafe']);
  expect(find('café')).toEqual(['Cafe\u0301', 'CAFÉ']);
  expect(find('STRASSE')).toEqual(['Straße']);
  expect(find('f')).toEqual(['f', 'F', 'f', 'ﬀ']);
  expect(find('👩')).toEqual(['👩‍💻']);
  expect(find(' ')).toHaveLength(5);
  expect(chatMatches([{ ...message, text: 'x'.repeat(257) }], 'x'.repeat(257)).total).toBe(0);
  expect(chatMatches([], 'a').step(undefined, -1)).toBeUndefined();
});

it('resolves the selected range by message identity, failing closed when it disappears or changes width', () => {
  const another = { ...message, id: SESSION_ID_2, text: 'a'.repeat(1500) };
  const row = { ...message, text: 'é e\u0301' };
  const selected = chatMatches([another, row], 'e').step(undefined, -1)!;
  expect(chatMatches([row], 'e').near(selected)).toMatchObject({ stale: false, index: 1 });
  expect(chatMatches([{ ...row, text: 'é e' }], 'e').near(selected)).toMatchObject({ stale: true, index: 0 });
  expect(chatMatches([{ ...row, id: another.id }], 'e').near(selected)).toMatchObject({ stale: true, index: 0 });
});
