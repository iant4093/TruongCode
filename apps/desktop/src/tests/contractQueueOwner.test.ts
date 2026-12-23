import { expect, it, vi } from 'vitest';
import { sendPrompt, sendPromptToSession } from '../contract';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

it('adds exact destinations only to queued sends and keeps ordinary routes unchanged', async () => {
  const draft = { kind: 'draft' as const, workspace: '/work/first' };
  const chat = { kind: 'chat' as const, workspace: 'C:\\work\\name', sessionId: 'a', createdAt: 41 };
  const overrides = { subtask: true, agent: 'build', model: null };
  await sendPrompt('direct');
  await sendPromptToSession('b', 'explicit');
  await sendPrompt('first', undefined, null, null, draft);
  await sendPrompt('shown', undefined, overrides, null, chat);
  await sendPromptToSession('a', 'hidden', overrides, chat);
  expect(invoke.mock.calls).toEqual([
    ['send_prompt', { prompt: 'direct' }],
    ['send_prompt_to_session', { sessionId: 'b', prompt: 'explicit' }],
    ['send_prompt', { prompt: 'first', queueTarget: draft }],
    ['send_prompt', { prompt: 'shown', overrides, queueTarget: chat }],
    ['send_prompt_to_session', { sessionId: 'a', prompt: 'hidden', overrides, queueTarget: chat }],
  ]);
});
