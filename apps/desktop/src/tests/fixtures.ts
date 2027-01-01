// Shared test fixtures for the pure TypeScript modules. No Tauri, no DOM
// (markdown tests opt into jsdom individually).

import type {
  MessageDto,
  MessagePart,
  ModelDto,
  SessionDto,
  WorkspaceSnapshot,
} from '../contract';
import { loadDraftState, replaceSavedDraft, type DraftMap } from '../lib/drafts';

// Model a second editor's per-chat writes, including removal. A legacy
// bulk rewrite would discard a reviewed draft's workspace and creation time.
export function writeOtherDrafts(next: DraftMap) {
  const { drafts, owners } = loadDraftState();
  for (const key of new Set([...Object.keys(drafts), ...Object.keys(next)])) {
    if (drafts[key] === next[key]) continue;
    const id = key.slice('session:'.length);
    if (!key.startsWith('session:') ||
        !replaceSavedDraft(id, drafts[key] ?? '', next[key] ?? '', localStorage, owners.get(id))) {
      throw new Error('Competing draft update failed');
    }
  }
}

export const SESSION_ID = '11111111-1111-4111-8111-111111111111';
export const SESSION_ID_2 = '22222222-2222-4222-8222-222222222222';
export const CHILD_SESSION_ID = '33333333-3333-4333-8333-333333333333';
export const MESSAGE_ID = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
export const MESSAGE_ID_2 = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
export const NOW = 1_800_000_000_000;

export function textPart(text: string): MessagePart {
  return { type: 'text', text };
}

export function reasoningPart(text: string, signature?: string): MessagePart {
  return signature === undefined
    ? { type: 'reasoning', text }
    : { type: 'reasoning', text, signature };
}

export function toolCallPart(callId: string, name: string, args: unknown): MessagePart {
  return { type: 'tool_call', call_id: callId, name, arguments: args };
}

export function toolResultPart(
  callId: string,
  name: string,
  output: string,
  isError = false,
  truncated = false,
): MessagePart {
  return {
    type: 'tool_result',
    call_id: callId,
    name,
    output,
    is_error: isError,
    truncated,
  };
}

export function stepMetaPart(overrides: Partial<Extract<MessagePart, { type: 'step_meta' }>> = {}): MessagePart {
  return {
    type: 'step_meta',
    model_id: 'claude-sonnet-4-5',
    input_tokens: 100,
    output_tokens: 20,
    cache_read_tokens: 10,
    cache_write_tokens: 5,
    cost_usd: 0.001,
    ...overrides,
  };
}

export function compactionPart(summary: string, cutoff = MESSAGE_ID): MessagePart {
  return { type: 'compaction', summary, compacted_up_to_message_id: cutoff };
}

/** T34: a persisted user image part (raw base64 + MIME, optional filename). */
export function imagePart(
  mediaType = 'image/png',
  data = 'iVBORw0KGgo=',
  name?: string,
): MessagePart {
  return name === undefined
    ? { type: 'image', media_type: mediaType, data }
    : { type: 'image', media_type: mediaType, data, name };
}

export function userMessage(
  id: string,
  text: string,
  createdAt = NOW,
  sessionId = SESSION_ID,
): MessageDto {
  return { id, session_id: sessionId, role: 'user', parts: [textPart(text)], created_at: createdAt };
}

export function assistantMessage(
  id: string,
  parts: MessagePart[],
  createdAt = NOW,
  sessionId = SESSION_ID,
): MessageDto {
  return { id, session_id: sessionId, role: 'assistant', parts, created_at: createdAt };
}

export function toolMessage(
  id: string,
  parts: MessagePart[],
  createdAt = NOW,
  sessionId = SESSION_ID,
): MessageDto {
  return { id, session_id: sessionId, role: 'tool', parts, created_at: createdAt };
}

export function session(overrides: Partial<SessionDto> = {}): SessionDto {
  return {
    id: SESSION_ID,
    parent_id: null,
    title: 'Fix the failing test',
    mode: 'build',
    model_id: 'claude-sonnet-4-5',
    created_at: NOW - 60_000,
    updated_at: NOW - 1_000,
    ...overrides,
  };
}

export function reasoningVariants(): ModelDto['reasoning_variants'] {
  return [
    { id: 'default', label: 'Default' },
    { id: 'low', label: 'Low' },
    { id: 'medium', label: 'Medium' },
    { id: 'high', label: 'High' },
    { id: 'xhigh', label: 'XHigh' },
    { id: 'max', label: 'Max' },
  ];
}

export function model(overrides: Partial<ModelDto> = {}): ModelDto {
  return {
    id: 'claude-sonnet-4-5',
    provider: 'anthropic',
    context_window: 200_000,
    max_output: 16_384,
    supports_thinking: true,
    supports_caching: true,
    reasoning_variants: reasoningVariants(),
    input_cost_per_mtok: 3,
    output_cost_per_mtok: 15,
    ...overrides,
  };
}

export function snapshot(overrides: Partial<WorkspaceSnapshot> = {}): WorkspaceSnapshot {
  return {
    workspace_path: '/work/demo',
    model_id: 'claude-sonnet-4-5',
    mode: 'build',
    agent: 'build',
    agents: [],
    reasoning_effort: null,
    reasoning_variants: reasoningVariants(),
    busy: false,
    running_session_id: null,
    session: session(),
    sessions: [session()],
    messages: [],
    models: [model()],
    warnings: [],
    ...overrides,
  };
}
