// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import { ChatRecordingContext, type ChatRecordingScope } from '../lib/chatRecording';
import { buildTurnsFromMessages } from '../lib/ledger';
import { clipSession, replyMediaSlot, type SavedClip } from '../lib/replyMedia';
import { MESSAGE_ID, session, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const [turn] = buildTurnsFromMessages([{
  ...userMessage(MESSAGE_ID, ''),
  parts: [{ type: 'recording', media_type: 'audio/wav', name: 'Interview.wav',
    size: 12, sha256: 'f'.repeat(64) }],
}]);

let host: HTMLDivElement;
let root: Root;
const noop = () => {};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  invoke.mockReset();
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  expect(invoke).not.toHaveBeenCalled();
});

function render(scope: ChatRecordingScope | null) {
  act(() => root.render(createElement(ChatRecordingContext, { value: scope },
    createElement(TurnCard, {
      turn, selectedCallId: null, onSelectTool: noop, onForkHere: noop,
      onRewindHere: noop, onQuote: noop, sessionLinks: new Map(), onOpenSessionLink: noop,
    }))));
}

it('requires the main chat scope and a trusted activation without turning a filename into a path', () => {
  const scope: ChatRecordingScope = {
    session: session(), workspace: '/project', slot: replyMediaSlot(), turns: [turn], current: () => [turn],
  };
  const load = () => host.querySelector<HTMLButtonElement>('[data-chat-recording] [data-clip-load]');
  render(null);
  expect(load()).toBeNull();
  expect(host.querySelector('[data-testid=turn-recording]')?.textContent).toContain('Interview.wav');
  render(scope);
  const button = load()!;
  expect(button.getAttribute('aria-label')).toBe('Load audio · Interview.wav');
  expect(button.closest('[data-quote-ignore]')).not.toBeNull();
  expect(host.querySelector('[data-reply-clip], .reply-clip-path, [download]')).toBeNull();
  expect(host.innerHTML).not.toContain('f'.repeat(64));
  act(() => button.click());
  expect(host.querySelector('video, audio')).toBeNull();
  render(null);
  expect(button.isConnected).toBe(false);
  expect(load()).toBeNull();
  render({ ...scope, turns: [turn, turn] });
  expect(load()).toBeNull();
});

it('retires a pending recording and ignores its late blob once the visible request has changed', async () => {
  const slot = replyMediaSlot();
  const button = host.appendChild(document.createElement('button'));
  let visible = true;
  let finish!: (blob: Blob) => void;
  const item: SavedClip = {
    name: 'Clip.wav', mime: 'audio/wav', current: () => visible,
    read: () => new Promise(resolve => { finish = resolve; }),
  };
  const session = clipSession(slot, item, noop);
  const loading = session.load(button, host);
  expect(session.state).toBe('loading');
  visible = false;
  slot.verify();
  expect(session.state).toBe('idle');
  finish(new Blob(['sample']));
  await loading;
  expect(session.blob).toBeUndefined();
  expect(session.url).toBeUndefined();
});

it('shares one decoder, pausing and revoking the previous recording before binding a replacement', async () => {
  const slot = replyMediaSlot();
  const button = host.appendChild(document.createElement('button'));
  const media = host.appendChild(document.createElement('audio'));
  const pause = vi.spyOn(media, 'pause').mockImplementation(noop);
  vi.spyOn(media, 'load').mockImplementation(noop);
  Object.defineProperty(media, 'paused', { value: false });
  Object.defineProperty(media, 'srcObject', { get: () => null, set: () => { throw new Error('Use a local blob URL'); } });
  const revoke = vi.fn();
  vi.stubGlobal('URL', class extends URL {
    static createObjectURL = () => 'blob:local-recording';
    static revokeObjectURL = revoke;
  });
  const item: SavedClip = {
    name: 'Clip.wav', mime: 'audio/wav', current: () => true,
    read: async () => new Blob(['sample']),
  };
  const first = clipSession(slot, item, noop);
  const next = clipSession(slot, item, noop);
  await first.load(button, host);
  first.bind(media);
  expect(first.bound(media)).toBe(true);
  await next.load(button, host);
  expect(next.state).toBe('ready');
  expect(first.state).toBe('idle');
  expect(first.blob).toBeUndefined();
  expect(media.hasAttribute('src')).toBe(false);
  expect(pause).toHaveBeenCalledOnce();
  expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:local-recording');
  next.dispose();
});
