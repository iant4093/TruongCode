// T75 — pure tests for tool-result image payloads: additive DTO shape,
// ledger/workbench projection, allowlisted data URLs/alt text and the safe
// fallback for unexpected media types.
import { describe, expect, it } from 'vitest';
import type { AgentEvent, MessageDto, ToolResultImage } from '../contract';
import { buildTurnsFromMessages, collectToolExtras } from '../lib/ledger';
import { applyAgentEvent, rollbackOptimisticTurn, beginOptimisticTurn, stateFromSnapshot } from '../lib/workbench';
import {
  TOOL_RESULT_IMAGE_TYPES,
  toolResultImageAlt,
  toolResultImageUrl,
} from '../lib/attachments';
import {
  NOW,
  SESSION_ID,
  assistantMessage,
  session,
  snapshot,
  toolCallPart,
  toolMessage,
  userMessage,
} from './fixtures';

const PNG =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';
const SHOT: ToolResultImage = {
  media_type: 'image/png',
  data: PNG,
  name: 'browser-screenshot.png',
};
const SHOT_OUTPUT =
  'Screenshot of Fixture (http://127.0.0.1:4180/fixture.html) — 800×600 px, attached as tool-result image.';

function resultPart(images?: ToolResultImage[]): MessageDto['parts'][number] {
  return {
    type: 'tool_result',
    call_id: 'call-shot',
    name: 'browser_screenshot',
    output: SHOT_OUTPUT,
    is_error: false,
    truncated: false,
    ...(images === undefined ? {} : { images }),
  };
}

function baseState() {
  return stateFromSnapshot(snapshot({ messages: [], sessions: [session()], session: session() }), undefined, {
    fresh: true,
  });
}

describe('tool-result images in the persisted transcript projection', () => {
  it('maps tool_result.images onto the rebuilt ToolStepView', () => {
    const messages: MessageDto[] = [
      userMessage('u1', 'take a screenshot'),
      assistantMessage('a1', [toolCallPart('call-shot', 'browser_screenshot', {})]),
      toolMessage('t1', [resultPart([SHOT])]),
    ];
    const [turn] = buildTurnsFromMessages(messages);
    expect(turn.tools).toHaveLength(1);
    expect(turn.tools[0].name).toBe('browser_screenshot');
    expect(turn.tools[0].images).toEqual([SHOT]);
    expect(turn.tools[0].output).toBe(SHOT_OUTPUT);
  });

  it('treats old text-only tool results as an empty image list', () => {
    const messages: MessageDto[] = [
      userMessage('u1', 'read a file'),
      assistantMessage('a1', [toolCallPart('call-shot', 'read', { path: 'a.txt' })]),
      toolMessage('t1', [resultPart()]),
    ];
    const [turn] = buildTurnsFromMessages(messages);
    expect(turn.tools[0].images).toEqual([]);
    // No images key leaks into a rebuilt text-only tool.
    expect(JSON.stringify(turn.tools[0])).not.toContain('"media_type"');
  });

  it('ignores malformed non-array images from an older/unknown payload', () => {
    const raw = resultPart();
    (raw as { images?: unknown }).images = 'not-an-array';
    const messages: MessageDto[] = [
      userMessage('u1', 'look'),
      assistantMessage('a1', [toolCallPart('call-shot', 'read', {})]),
      toolMessage('t1', [raw]),
    ];
    const [turn] = buildTurnsFromMessages(messages);
    expect(turn.tools[0].images).toEqual([]);
  });

  it('carries images through the live tool_call_completed event', () => {
    let state = beginOptimisticTurn(baseState(), 'what color is the square?', NOW);
    state = applyAgentEvent(
      state,
      {
        type: 'tool_call_started',
        session_id: SESSION_ID,
        message_id: 'a1',
        call_id: 'call-shot',
        name: 'browser_screenshot',
        arguments: {},
      } satisfies AgentEvent,
      NOW + 10,
    );
    expect(state.turns[0].tools[0].images).toEqual([]);
    state = applyAgentEvent(
      state,
      {
        type: 'tool_call_completed',
        session_id: SESSION_ID,
        message_id: 'a1',
        call_id: 'call-shot',
        name: 'browser_screenshot',
        output: SHOT_OUTPUT,
        is_error: false,
        truncated: false,
        images: [SHOT],
      } satisfies AgentEvent,
      NOW + 20,
    );
    expect(state.turns[0].tools[0].images).toEqual([SHOT]);
    expect(state.turns[0].tools[0].status).toBe('completed');
    expect(collectToolExtras(state.turns).get('call-shot')?.images).toEqual([SHOT]);
    // Text-only completions still normalize images to an empty array.
    state = applyAgentEvent(
      state,
      {
        type: 'tool_call_completed',
        session_id: SESSION_ID,
        message_id: 'a1',
        call_id: 'call-plain',
        name: 'read',
        output: 'file body',
        is_error: false,
        truncated: false,
      } satisfies AgentEvent,
      NOW + 30,
    );
    expect(state.turns[0].tools.find((tool) => tool.callId === 'call-plain')?.images).toEqual([]);
    // Rolling back an optimistic turn never throws on image payloads.
    expect(rollbackOptimisticTurn(state, state.turns[0].id).turns).toEqual([]);
  });
});

describe('tool-result image URL and alt helpers', () => {
  it('allowlists only the four host-validated image MIME types', () => {
    expect([...TOOL_RESULT_IMAGE_TYPES]).toEqual([
      'image/png',
      'image/jpeg',
      'image/webp',
      'image/gif',
    ]);
    expect(toolResultImageUrl('image/png', PNG)).toBe(`data:image/png;base64,${PNG}`);
    expect(toolResultImageUrl(' IMAGE/JPEG ', 'abc')).toBe('data:image/jpeg;base64,abc');
    for (const bad of ['image/svg+xml', 'text/html', 'javascript:alert(1)', 'data:image/png;base64,']) {
      expect(toolResultImageUrl(bad, PNG)).toBeNull();
    }
    expect(toolResultImageUrl('image/png', '')).toBeNull();
  });

  it('builds non-empty, path-free alt text for tool-result images', () => {
    expect(toolResultImageAlt('browser-screenshot.png')).toBe(
      'Tool result image: browser-screenshot.png',
    );
    expect(toolResultImageAlt('../../etc/secret.png')).toBe('Tool result image: secret.png');
    expect(toolResultImageAlt(undefined)).toBe('Tool result image');
    expect(toolResultImageAlt('  ')).toBe('Tool result image');
  });
});
