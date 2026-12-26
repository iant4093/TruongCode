import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { MessageDto, MessagePart } from '../contract';
import { recordingClip, type ChatRecordingScope } from '../lib/chatRecording';
import { buildTurnsFromMessages } from '../lib/ledger';
import { attachmentDigest } from '../lib/recordings';
import { replyMediaSlot } from '../lib/replyMedia';
import { recordingProof } from '../lib/requestDraft';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session, textPart, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const wav = { name: '雪 sample.wav', media_type: 'audio/wav', data: btoa('RIFF0000WAVE'), size: 12 } as const;
const image = { type: 'image', name: 'first.png', media_type: 'image/png', data: 'iVBORw0KGgo=' } as const;
const getItem = vi.fn();
const message = (...parts: MessagePart[]): MessageDto => ({ ...userMessage(MESSAGE_ID, ''), parts });
async function recording() {
  return { type: 'recording', name: wav.name, media_type: wav.media_type, size: wav.size,
    sha256: (await attachmentDigest(wav.data))! } as const;
}
function scopeFor(row: MessageDto): ChatRecordingScope {
  const turns = buildTurnsFromMessages([row]);
  return { session: session(), workspace: 'C:/work/chat', turns, slot: replyMediaSlot(), current: () => turns };
}
const anchor = {} as HTMLElement;

beforeEach(() => {
  invoke.mockReset().mockResolvedValue(wav);
  getItem.mockReset().mockReturnValue(null);
  vi.stubGlobal('window', { localStorage: { getItem } });
});
afterEach(() => {
  vi.unstubAllGlobals();
  expect(invoke.mock.calls.every(([method]) => method === 'read_chat_recording')).toBe(true);
});

it('loads only the selected raw part across text, images and same-name recordings, retaining no bytes in history', async () => {
  const file = await recording();
  const scope = scopeFor(message(textPart('Listen'), image, { ...file, sha256: '0'.repeat(64) }, file));
  const turn = scope.turns[0]!;
  expect(recordingClip(scope, turn, 0)).toBeUndefined();
  expect(recordingProof(turn.request!, 1)?.ordinal).toBe(2);
  const clip = recordingClip(scope, turn, 2)!;
  expect(clip.name).toEqual(wav.name);
  expect(clip.current(anchor)).toBe(true);
  expect(invoke).not.toHaveBeenCalled();
  const blob = await clip.read(() => clip.current(anchor));
  expect(invoke.mock.calls).toEqual([['read_chat_recording', {
    target: { workspace: scope.workspace, session_id: SESSION_ID, session_created_at: scope.session.created_at,
      message_id: MESSAGE_ID, message_created_at: NOW },
    ordinal: 3, name: wav.name, mediaType: wav.media_type, sha256: file.sha256,
  }]]);
  expect(blob?.type).toBe(wav.media_type);
  expect(blob?.size).toBe(wav.size);
  expect(await blob?.text()).toBe(atob(wav.data));
  expect(JSON.stringify(turn)).not.toContain(wav.data);
  expect(JSON.stringify(turn)).not.toContain(file.sha256);
  turn.request!.attachments!.reverse();
  expect(clip.current(anchor)).toBe(false);
  expect(recordingProof(turn.request!, 2)).toBeUndefined();
});

it('keeps ordinal zero for a recording-only message and rejects optimistic or replaced requests', async () => {
  const scope = scopeFor(message(await recording()));
  const turn = scope.turns[0]!;
  expect(recordingProof(turn.request!, 0)?.ordinal).toBe(0);
  expect(recordingProof({ ...turn.request! }, 0)).toBeUndefined();
  for (const index of [-1, 0.5, 1, 100, NaN]) expect(recordingClip(scope, turn, index)).toBeUndefined();
  expect(recordingClip({ ...scope, workspace: '../escape' }, turn, 0)).toBeUndefined();
  for (const bad of [{ ...turn, status: 'streaming' as const }, { ...turn, steerPending: true },
    { ...turn, request: { ...turn.request! } }]) {
    expect(recordingClip({ ...scope, turns: [bad] }, bad, 0)).toBeUndefined();
  }
  for (const bad of [session({ id: SESSION_ID_2 }), session({ parent_id: SESSION_ID_2 }), session({ created_at: 0 })]) {
    expect(recordingClip({ ...scope, session: bad }, turn, 0)).toBeUndefined();
  }
  expect(recordingClip({ ...scope, turns: [turn, { ...turn, id: 'other' }] }, turn, 0)).toBeUndefined();
  const clip = recordingClip(scope, turn, 0)!;
  scope.current = () => [{ ...turn }];
  expect(clip.current(anchor)).toBe(false);
  expect(await clip.read(() => clip.current(anchor))).toBeUndefined();
  expect(invoke).not.toHaveBeenCalled();
});

it('rejects missing metadata, raw history payloads, unsafe names and non-user origins', async () => {
  const file = await recording();
  const typed = (input: MessageDto) => {
    const scope = scopeFor(input);
    expect(scope.turns.every(turn => !recordingClip(scope, turn, 0))).toBe(true);
  };
  for (const change of [
    { sha256: 'wrong' }, { sha256: undefined }, { data: wav.data }, { size: 0 }, { size: 2 ** 26 },
    { name: undefined }, { name: '../track.wav' }, { name: 'https://example.invalid/m.wav' },
  ]) typed(message({ ...file, ...change }));
  typed({ ...message(file), role: 'assistant' });
  typed({ ...message(file), session_id: SESSION_ID_2 });
  typed({ ...message(file), id: 'not-an-id' });
  expect(invoke).not.toHaveBeenCalled();
});

it('checks exact content on the native reply, including an equal-size byte change', async () => {
  const scope = scopeFor(message(await recording()));
  const clip = recordingClip(scope, scope.turns[0]!, 0)!;
  for (const response of [null, {}, { ...wav, data: btoa('RIFF0001WAVE') },
    { ...wav, size: 5 }, { ...wav, data: '!!!!' }, { ...wav, name: 'other.wav' },
    { ...wav, media_type: 'audio/mpeg' }]) {
    invoke.mockResolvedValueOnce(response);
    expect(await clip.read(() => clip.current(anchor))).toBeUndefined();
  }
});

it.each(['workspace', 'session', 'message', 'hidden', 'archive', 'permission', 'detached'])(
  'discards a late native response after %s changes', async change => {
    const scope = scopeFor(message(await recording()));
    const turn = scope.turns[0]!;
    const clip = recordingClip(scope, turn, 0)!;
    let finish!: () => void;
    invoke.mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(wav); }));
    const pending = clip.read(() => clip.current(anchor));
    if (change === 'workspace') scope.workspace = '/elsewhere';
    if (change === 'session') scope.session.created_at++;
    if (change === 'message') turn.request!.id = MESSAGE_ID_2;
    if (change === 'hidden') getItem.mockReturnValue(JSON.stringify({ hidden: [SESSION_ID] }));
    if (change === 'archive') getItem.mockReturnValue(JSON.stringify({ archived: [SESSION_ID] }));
    if (change === 'permission') scope.current = () => null;
    if (change === 'detached') scope.current = () => [];
    finish();
    expect(await pending).toBeUndefined();
    expect(await clip.read(() => clip.current(anchor))).toBeUndefined();
    expect(invoke).toHaveBeenCalledTimes(1);
  },
);
