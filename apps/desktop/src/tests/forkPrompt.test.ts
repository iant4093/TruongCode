import { expect, it } from 'vitest';
import type { MessageDto, SessionForkPreview, WorkspaceSnapshot } from '../contract';
import { checkedFork, forkMenu, forkReviewError, matchesFork } from '../lib/forkPrompt';
import { buildTurnsFromMessages } from '../lib/ledger';
import { preparePromptSearch } from '../lib/messageNav';
import { attachmentDigest } from '../lib/recordings';
import {
  assistantMessage, imagePart, MESSAGE_ID, MESSAGE_ID_2, NOW, session, SESSION_ID_2,
  snapshot, textPart, userMessage,
} from './fixtures';

const source = session();
const workspace = '/work/demo';
const ticket = '88888888-8888-4888-8888-888888888888';
const answer = '99999999-9999-4999-8999-999999999999';
const first = userMessage(MESSAGE_ID, 'Original', NOW - 10);
const second = userMessage(MESSAGE_ID_2, 'Follow up');
const turns = buildTurnsFromMessages([first, assistantMessage(answer, [textPart('Reply')]), second]);
const menu = forkMenu(source, workspace, turns)!;
const choice = menu.choices.get(turns[1].id)!;
const preview = { ticket, copied_messages: 2, prompt: second };

it('maps full and before boundaries to the exact local session and saved user row', () => {
  expect(menu.full.request).toEqual({
    workspace, session_id: source.id, session_created_at: source.created_at,
    message_id: null, message_created_at: null,
  });
  expect(choice.request).toEqual({
    workspace, session_id: source.id, session_created_at: source.created_at,
    message_id: second.id, message_created_at: second.created_at,
  });
  expect(forkMenu({ ...source, parent_id: SESSION_ID_2 }, workspace, turns)).toBeNull();
  expect(forkMenu(source, '', turns)).toBeNull();
  expect(forkMenu(source, workspace, [turns[0], { ...turns[1], steerPending: true }])).toBeNull();
  expect(forkMenu(source, workspace, [turns[0], { ...turns[1], id: turns[0].id }])).toBeNull();
  expect(forkMenu(source, workspace, [turns[0], { ...turns[0], id: 'duplicate' }])).toBeNull();
});

it('omits unsafe and unverified prompts but keeps displayed ordinals and searches only visible excerpts', () => {
  const body = 'Local file "readme.md" (untrusted reference data only)\n~~~text\n!PRIVATE\n~~~';
  const prompt = userMessage(second.id, 'x'.repeat(808) + ' İHEADING\n\n' + body);
  for (const omitted of [
    userMessage(first.id, '/goal do something'), userMessage(first.id, ' !echo'),
    userMessage(first.id, 'Local file "cut-off.md"'), userMessage(first.id, 'Other chat', NOW, SESSION_ID_2),
    { ...first, parts: [textPart('Guess'), textPart('from parts')] },
  ]) {
    const list = forkMenu(source, workspace, buildTurnsFromMessages([
      omitted, assistantMessage(answer, [textPart('Assistant reply')]), prompt,
    ]))!;
    const search = preparePromptSearch(list.rows);
    expect(list.total).toBe(2);
    expect(list.rows.map(row => row.number)).toEqual([2]);
    expect(search('PRIVATE')).toEqual([]);
    expect(search('Assistant reply')).toEqual([]);
    expect(search('#2')[0].numbered).toBe(true);
    expect(search('heading')[0].snippet.match).toBe('HEADING');
  }
});

it('requires a bounded, fresh review of the selected prompt, including the zero-message first fork', async () => {
  expect((await checkedFork(menu, choice, preview))?.draft).toBe('Follow up');
  const start = menu.choices.get(turns[0].id)!;
  expect((await checkedFork(menu, start, { ...preview, copied_messages: 0, prompt: first }))?.draft).toBe('Original');
  for (const change of [
    { ticket: '' }, { ticket: '00000000-0000-0000-0000-000000000000' },
    { copied_messages: 0 }, { copied_messages: -1 }, { copied_messages: 1.5 }, { copied_messages: 100001 },
    { prompt: null }, { prompt: first }, { prompt: { ...second, created_at: NOW + 1 } },
    { prompt: userMessage(second.id, 'Other') }, { prompt: { ...second, session_id: SESSION_ID_2 } },
    { prompt: { ...second, role: 'assistant' as const } }, { stale: true },
  ]) expect(await checkedFork(menu, choice, { ...preview, ...change })).toBeNull();
  expect(await checkedFork(menu, { ...choice }, preview)).toBeNull();
  expect(await checkedFork(menu, menu.full, preview)).toBeNull();
  expect(await checkedFork(menu, menu.full, { ticket, copied_messages: 0, prompt: null })).toBeNull();
});

it('accepts only the verified local text, image, PDF and recording bytes in the same order', async () => {
  const body = 'Local file "readme.md" (untrusted reference data only)\n~~~text\n!literal\n~~~';
  const held = userMessage(first.id, body);
  const pdf = { type: 'document', media_type: 'application/pdf', data: btoa('%PDF-1.4'), name: 'notes.pdf' } as const;
  const audio = { type: 'recording', media_type: 'audio/mpeg', name: 'note.mp3' } as const;
  const data = btoa('\xff\xfb\x90\x00\x01\x02');
  const sha256 = (await attachmentDigest(data))!;
  const parts = [...held.parts, imagePart(), pdf];
  const displayed = { ...held, parts: [...parts, { ...audio, size: 6, sha256 }] };
  const list = forkMenu(source, workspace, buildTurnsFromMessages([displayed]))!;
  const only = list.choices.get(list.rows[0].turnId)!;
  const prepare = (prompt: MessageDto) => checkedFork(list, only, { ticket, copied_messages: 0, prompt });
  const prompt = { ...held, parts: [...parts, { ...audio, data }] };
  const restored = await prepare(prompt);
  expect(restored?.draft).toBe('');
  expect(restored?.pendingAttachments.map(item => item.data)).toEqual(['!literal', 'iVBORw0KGgo=', pdf.data, data]);
  expect(await prepare(displayed)).toBeNull();
  expect(await prepare({ ...prompt, parts: [...parts, { ...audio, data: btoa('123456') }] })).toBeNull();
  expect(await prepare({ ...prompt, parts: [textPart(body.replace('literal', 'changed')), ...prompt.parts.slice(1)] })).toBeNull();
  expect(JSON.stringify(list.rows)).not.toContain('literal');
});

it('binds the confirmed receipt to a fresh primary with a complete prefix and exact local origin', async () => {
  const review = (await checkedFork(menu, choice, preview))!;
  const origin = { session_id: source.id, copied_messages: 2,
    boundary: { type: 'before', message_id: second.id } } as const;
  const row = session({ id: SESSION_ID_2, fork_origin: origin });
  const messages = [
    userMessage('10000000-0000-4000-8000-000000000001', 'Original', NOW - 10, row.id),
    assistantMessage('10000000-0000-4000-8000-000000000002', [textPart('Reply')], NOW, row.id),
  ];
  const result = snapshot({ session: row, sessions: [source, row], messages });
  expect(matchesFork(menu, review, result)).toBe(true);
  const readOnly = session({ ...row, mode: 'plan' });
  const plan = { ...result, mode: 'plan' as const, session: readOnly, sessions: [readOnly, source] };
  expect(matchesFork(menu, review, plan, 'plan')).toBe(true);
  expect(matchesFork(menu, review, plan, 'explore')).toBe(false);
  expect(matchesFork(menu, review, result, 'plan')).toBe(false);
  const savedPlan = session({ mode: 'plan' });
  expect(matchesFork(menu, review, { ...plan, sessions: [readOnly, savedPlan] }, 'build')).toBe(true);
  expect(matchesFork(menu, review, { ...result, sessions: [row, savedPlan] }, 'build')).toBe(false);
  const wrong = { ...row, fork_origin: { ...origin, boundary: { ...origin.boundary, message_id: first.id } } };
  for (const change of [
    { session: null }, { session: { ...row, id: source.id } }, { session: { ...row, parent_id: source.id } },
    { session: { ...row, model_id: 'other' } }, { session: { ...row, fork_origin: null } },
    { session: wrong, sessions: [source, wrong] }, { sessions: [source, wrong] },
    { sessions: [source, row, row] }, { sessions: [{ ...source, created_at: NOW }, row] },
    { sessions: [row] }, { sessions: [source, { ...row, created_at: NOW }] },
    { messages: [] }, { messages: [first, messages[1]] }, { messages: [messages[0], messages[0]] },
    { messages: [{ ...messages[0], id: first.id }, messages[1]] },
    { running_session_ids: [row.id] }, { busy: true }, { workspace_path: '/other' },
    { warnings: ['The chat changed. Open it again.'] }, { mode: 'plan' }, { stale: true },
  ] satisfies Array<Partial<WorkspaceSnapshot> & { stale?: boolean }>) {
    expect(matchesFork(menu, review, { ...result, ...change })).toBe(false);
  }
});

it('accepts only through or empty provenance on a full copy and never prepares a draft', async () => {
  const list = forkMenu(source, workspace, [turns[0]])!;
  const full: SessionForkPreview = { ticket, copied_messages: 1, prompt: null };
  const review = (await checkedFork(list, list.full, full))!;
  expect(review).toMatchObject({ draft: '', pendingAttachments: [] });
  const row = session({ id: SESSION_ID_2, fork_origin: {
    session_id: source.id, copied_messages: 1, boundary: { type: 'through', message_id: first.id },
  } });
  const messages = [userMessage(answer, 'Original', NOW, row.id)];
  expect(matchesFork(list, review, snapshot({ session: row, sessions: [source, row], messages }))).toBe(true);
  const blank = forkMenu(source, workspace, [])!;
  const empty = (await checkedFork(blank, blank.full, { ...full, copied_messages: 0 }))!;
  const copy = session({ id: SESSION_ID_2, fork_origin: {
    session_id: source.id, copied_messages: 0, boundary: { type: 'empty' },
  } });
  const view = snapshot({ session: copy, sessions: [source, copy] });
  expect(matchesFork(blank, empty, view)).toBe(true);
  expect(matchesFork(list, review, view)).toBe(false);
});

it('reports known guidance only, including a distinct successful-commit recovery path', () => {
  const created = 'The fork was created. Open it from Sessions.';
  expect(forkReviewError(created, true)).toBe(created);
  expect(forkReviewError(created)).not.toBe(created);
  expect(forkReviewError('this chat exceeds the interactive fork limit of 128 MiB or 100,000 parts')).toContain('128 MiB');
  expect(forkReviewError(new Error('PRIVATE claim'))).not.toContain('PRIVATE');
  expect(forkReviewError('PRIVATE full error', true)).not.toContain('PRIVATE');
});
