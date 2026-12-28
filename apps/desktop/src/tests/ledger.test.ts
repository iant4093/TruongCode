import { describe, expect, it } from 'vitest';
import type { TodoItem } from '../contract';
import {
  buildTurnsFromMessages,
  collectToolExtras,
  countDiagnostics,
  currentPermission,
  emptyTotals,
  addUsage,
  isTimelineHiddenTool,
  todoProgress,
  toolKey,
  totalSteps,
  totalUsage,
  turnCopyText,
  turnFeed,
  turnHasTool,
  turnSelectedCallId,
  turnStopNotice,
  visibleToolRows,
} from '../lib/ledger';
import type { ToolStepView } from '../lib/ledger';
import {
  CHILD_SESSION_ID,
  MESSAGE_ID,
  MESSAGE_ID_2,
  NOW,
  SESSION_ID,
  assistantMessage,
  compactionPart,
  imagePart,
  reasoningPart,
  stepMetaPart,
  textPart,
  toolCallPart,
  toolMessage,
  toolResultPart,
  userMessage,
} from './fixtures';

describe('buildTurnsFromMessages', () => {
  it('shows each saved request failure once and keeps a later successful turn independent', () => {
    const attempts = (['access_denied', 'rate_limited', 'rejected', 'connection', 'failed'] as const)
      .map((prompt_failure, index) => ({ ...userMessage('u' + index, 'Retry'), prompt_failure }));
    const turns = buildTurnsFromMessages([
      ...attempts, userMessage('new', 'Retry'), assistantMessage('answer', [textPart('Recovered')]),
    ], undefined, undefined, SESSION_ID);
    expect(turns.map(turn => turn.status)).toEqual([...attempts.map(() => 'error'), 'completed']);
    expect(turns.slice(0, -1).map(turn => turn.notices)).toEqual([
      'The provider denied access to this request.',
      'The provider rate-limited this request.',
      'The provider rejected this request.',
      'Could not connect to the provider.',
      'The provider could not complete this request.',
    ].map(text => [{ kind: 'error', id: 'prompt-failure', text }]));
    expect(turns.map(turnCopyText)).toEqual(['', '', '', '', '', 'Recovered']);
    expect(turns.at(-1)?.notices).toEqual([]);
    expect(totalSteps(turns)).toBe(0);
  });

  it('ignores orphaned, answered, mixed-owner, repeated and unknown failure hints', () => {
    const attempt = { ...userMessage('request', 'Test'), prompt_failure: 'rejected' as const };
    for (const messages of [
      [attempt, assistantMessage('answer', [textPart('Current answer')])],
      [attempt, assistantMessage('answer', [])],
      [attempt, userMessage('next', 'Other question', NOW, CHILD_SESSION_ID)],
      [attempt, attempt],
      [{ ...attempt, session_id: CHILD_SESSION_ID }],
      [{ ...attempt, prompt_failure: 'PRIVATE_DETAIL' as 'failed' }],
      [{ ...attempt, prompt_failure: '__proto__' as 'rejected' }],
      [{ ...attempt, role: 'assistant' as const }],
      [userMessage('ordinary', 'Ordinary prompt')],
    ]) {
      const turns = buildTurnsFromMessages(messages, undefined, undefined, SESSION_ID);
      expect(turns.every(turn => turn.status === 'completed' && !turn.notices.length)).toBe(true);
      expect(JSON.stringify(turns)).not.toContain('PRIVATE_DETAIL');
    }
    expect(buildTurnsFromMessages([attempt])[0].notices).toEqual([]);
  });

  it('groups a multi-step turn, attaches tool results and sums step usage', () => {
    const messages = [
      userMessage('u1', 'Fix the failing test'),
      assistantMessage(MESSAGE_ID, [
        reasoningPart('Let me inspect the test first.'),
        textPart('I will read the failing test.'),
        toolCallPart('call_read', 'read', { path: 'tests/lib.rs' }),
        toolCallPart('call_edit', 'edit', { path: 'src/lib.rs', old_string: 'a', new_string: 'b' }),
        stepMetaPart(),
      ]),
      toolMessage('t1', [
        toolResultPart('call_read', 'read', 'fn test() {}'),
        toolResultPart('call_edit', 'edit', 'Edited src/lib.rs'),
      ]),
      assistantMessage(MESSAGE_ID_2, [
        textPart('Updated the assertion.'),
        stepMetaPart({
          input_tokens: 150,
          output_tokens: 30,
          cache_read_tokens: 20,
          cache_write_tokens: 5,
          cost_usd: 0.002,
        }),
      ]),
    ];

    const turns = buildTurnsFromMessages(messages);
    expect(turns).toHaveLength(1);
    const turn = turns[0];
    expect(turn.request).toEqual({ id: 'u1', text: 'Fix the failing test', createdAt: NOW });
    expect(turn.status).toBe('completed');
    expect(turn.blocks.map((block) => block.kind)).toEqual(['reasoning', 'text', 'text']);
    expect(turn.blocks[0]).toMatchObject({
      kind: 'reasoning',
      messageId: MESSAGE_ID,
      text: 'Let me inspect the test first.',
    });
    expect(turn.blocks[1]).toMatchObject({
      kind: 'text',
      messageId: MESSAGE_ID,
      text: 'I will read the failing test.',
    });
    expect(turn.blocks[2]).toMatchObject({
      kind: 'text',
      messageId: MESSAGE_ID_2,
      text: 'Updated the assertion.',
    });

    expect(turn.tools.map((tool) => [tool.callId, tool.name, tool.status])).toEqual([
      ['call_read', 'read', 'completed'],
      ['call_edit', 'edit', 'completed'],
    ]);
    expect(turn.tools[0].arguments).toEqual({ path: 'tests/lib.rs' });
    expect(turn.tools[0].argumentsText).toContain('"path": "tests/lib.rs"');
    expect(turn.tools[0].output).toBe('fn test() {}');
    expect(turn.tools[1].output).toBe('Edited src/lib.rs');
    expect(turn.tools.every((tool) => tool.diff === null)).toBe(true);

    expect(turn.steps).toBe(2);
    expect(turn.usage).toEqual({
      inputTokens: 250,
      outputTokens: 50,
      cacheReadTokens: 30,
      cacheWriteTokens: 10,
      costUsd: 0.003,
    });

    // text → tool strip → text (the second assistant step follows its tool results)
    const feed = turnFeed(turn);
    expect(feed.map((item) => (item.kind === 'block' ? item.block.kind : item.tools.map((t) => t.name)))).toEqual([
      'reasoning',
      'text',
      ['read', 'edit'],
      'text',
    ]);

    expect(totalSteps(turns)).toBe(2);
    expect(totalUsage(turns)).toEqual(turn.usage);
    expect(turnHasTool(turns, 'call_edit')).toBe(true);
    expect(turnHasTool(turns, 'missing')).toBe(false);
    expect(turnHasTool(turns, null)).toBe(false);
  });

  it('marks tool errors, truncated output and unresolved running calls', () => {
    const messages = [
      userMessage('u1', 'Try it'),
      assistantMessage(MESSAGE_ID, [
        textPart('Running checks.'),
        toolCallPart('call_err', 'bash', { command: 'false' }),
        toolCallPart('call_trunc', 'read', { path: 'big.log' }),
        toolCallPart('call_pending', 'grep', { pattern: 'x' }),
      ]),
      toolMessage('t1', [
        toolResultPart('call_err', 'bash', 'exit status 1', true),
        toolResultPart('call_trunc', 'read', 'x'.repeat(200), false, true),
      ]),
    ];
    const [turn] = buildTurnsFromMessages(messages);
    const byId = Object.fromEntries(turn.tools.map((tool) => [tool.callId, tool]));
    expect(byId.call_err).toMatchObject({ status: 'error', isError: true, output: 'exit status 1' });
    expect(byId.call_trunc).toMatchObject({ status: 'completed', truncated: true });
    expect(byId.call_pending).toMatchObject({ status: 'running', output: '', isError: false });
  });

  it('creates a card for an orphaned tool result', () => {
    const messages = [
      userMessage('u1', 'Orphan'),
      toolMessage('t1', [toolResultPart('ghost', 'read', 'some output', true)]),
    ];
    const [turn] = buildTurnsFromMessages(messages);
    expect(turn.tools).toHaveLength(1);
    expect(turn.tools[0]).toMatchObject({
      callId: 'ghost',
      name: 'read',
      status: 'error',
      output: 'some output',
      isError: true,
      arguments: null,
    });
  });

  it('attaches compaction summaries to the current turn instead of starting a new one', () => {
    const messages = [
      userMessage('u1', 'Long task'),
      assistantMessage(MESSAGE_ID, [textPart('First part.'), stepMetaPart()]),
      {
        id: 'compact-u',
        session_id: SESSION_ID,
        role: 'user' as const,
        parts: [compactionPart('Earlier work summarized.')],
        created_at: NOW + 5,
      },
      assistantMessage(MESSAGE_ID_2, [textPart('Second part.'), stepMetaPart()]),
    ];
    const turns = buildTurnsFromMessages(messages);
    expect(turns).toHaveLength(1);
    expect(turns[0].blocks.map((block) => block.kind)).toEqual(['text', 'compaction', 'text']);
    expect(turns[0].blocks[1]).toMatchObject({
      kind: 'compaction',
      summary: 'Earlier work summarized.',
    });
    expect(turns[0].steps).toBe(2);
  });

  it('starts a new turn for each user prompt and skips system messages', () => {
    const messages = [
      {
        id: 'sys',
        session_id: SESSION_ID,
        role: 'system' as const,
        parts: [textPart('system prompt')],
        created_at: NOW,
      },
      userMessage('u1', 'First question'),
      assistantMessage(MESSAGE_ID, [textPart('First answer')]),
      userMessage('u2', 'Second question', NOW + 10),
      assistantMessage(MESSAGE_ID_2, [textPart('Second answer')], NOW + 11),
    ];
    const turns = buildTurnsFromMessages(messages);
    expect(turns.map((turn) => turn.request?.text)).toEqual(['First question', 'Second question']);
    expect(turns.map((turn) => turn.id)).toEqual(['turn-u1', 'turn-u2']);
    expect(turns[1].blocks).toHaveLength(1);
  });

  it('handles history that begins mid-turn without a user message', () => {
    const [turn] = buildTurnsFromMessages([
      assistantMessage(MESSAGE_ID, [textPart('Partial history'), stepMetaPart()]),
      toolMessage('t1', [toolResultPart('call_x', 'read', 'out')]),
    ]);
    expect(turn.request).toBeNull();
    expect(turn.id).toBe(`turn-${MESSAGE_ID}`);
    expect(turn.tools).toHaveLength(1);
    expect(turn.steps).toBe(1);
  });

  it('maps persisted user image parts into the turn request and keeps images out of copy text', () => {
    const messages = [
      {
        ...userMessage('u1', 'What colour is this?'),
        parts: [
          textPart('What colour is this?'),
          imagePart('image/png', 'iVBORw0KGgo=', 'red.png'),
          imagePart('image/jpeg', '/9j/4AAQ'),
        ],
      },
      assistantMessage(MESSAGE_ID, [
        textPart('It is red.'),
        // A stray assistant image part is ignored rather than rendered.
        imagePart('image/png', 'iVBORw0KGgo=', 'ignored.png'),
      ]),
    ];
    const [turn] = buildTurnsFromMessages(messages);
    expect(turn.id).toBe('turn-u1');
    expect(turn.request).toEqual({
      id: 'u1',
      text: 'What colour is this?',
      createdAt: NOW,
      images: [
        { media_type: 'image/png', data: 'iVBORw0KGgo=', name: 'red.png' },
        { media_type: 'image/jpeg', data: '/9j/4AAQ' },
      ],
    });
    expect(turn.blocks.map((block) => block.kind)).toEqual(['text']);
    // Copy message / Copy response only ever copies text, never base64.
    expect(turnCopyText(turn)).toBe('It is red.');
  });

  it('starts a turn for an image-only user message with empty text and the image parts', () => {
    const messages = [
      {
        ...userMessage('u1', ''),
        parts: [imagePart('image/png', 'iVBORw0KGgo=', 'red.png')],
      },
      assistantMessage(MESSAGE_ID, [textPart('A red square.')]),
    ];
    const [turn] = buildTurnsFromMessages(messages);
    expect(turn.id).toBe('turn-u1');
    expect(turn.request).toEqual({
      id: 'u1',
      text: '',
      createdAt: NOW,
      images: [{ media_type: 'image/png', data: 'iVBORw0KGgo=', name: 'red.png' }],
    });
    expect(turn.blocks.map((block) => block.kind)).toEqual(['text']);
    expect(turnCopyText(turn)).toBe('A red square.');
  });

  it('keeps the text-only request shape free of an images field', () => {
    const [turn] = buildTurnsFromMessages([userMessage('u1', 'Plain text')]);
    expect(turn.request).toEqual({ id: 'u1', text: 'Plain text', createdAt: NOW });
    expect(turn.request !== null && 'images' in turn.request).toBe(false);
  });

  it('ignores malformed image parts (missing data or media type)', () => {
    const messages = [
      {
        ...userMessage('u1', 'Still text'),
        parts: [
          textPart('Still text'),
          { type: 'image', media_type: '', data: 'iVBORw0KGgo=' } as never,
          { type: 'image', media_type: 'image/png', data: '' } as never,
        ],
      },
    ];
    const [turn] = buildTurnsFromMessages(messages);
    expect(turn.request).toEqual({ id: 'u1', text: 'Still text', createdAt: NOW });
  });

  it('merges live-only diff text and measured duration across a resync', () => {
    const messages = [
      userMessage('u1', 'Edit it'),
      assistantMessage(MESSAGE_ID, [
        textPart('Editing.'),
        toolCallPart('call_edit', 'edit', { path: 'src/lib.rs' }),
      ]),
      toolMessage('t1', [toolResultPart('call_edit', 'edit', 'Edited src/lib.rs')]),
    ];
    const previous: ToolStepView[] = [
      {
        callId: 'call_edit',
        messageId: MESSAGE_ID,
        name: 'edit',
        arguments: { path: 'src/lib.rs' },
        argumentsText: '{\n  "path": "src/lib.rs"\n}',
        status: 'completed',
        progress: '',
        output: 'stale live output',
        isError: false,
        truncated: false,
        images: [],
        diff: '--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-a\n+b\n',
        durationMs: 48,
        startedAt: 1_000,
        finishedAt: 1_048,
        seq: 1,
      },
    ];
    const extras = collectToolExtras([
      {
        id: 'turn-u1',
        request: { id: 'u1', text: 'Edit it', createdAt: NOW },
        blocks: [],
        tools: previous,
        notices: [],
        usage: emptyTotals(),
        steps: 0,
        status: 'completed',
        startedAt: NOW,
        finishedAt: null,
        sequence: 2,
      },
    ]);
    expect(extras.get(toolKey(MESSAGE_ID, 'call_edit'))?.diff).toContain('--- a/src/lib.rs');
    expect(extras.get('call_edit')?.diff).toContain('+++ b/src/lib.rs');

    const [turn] = buildTurnsFromMessages(messages, extras);
    const tool = turn.tools[0];
    expect(tool.diff).toBe(previous[0].diff);
    expect(tool.durationMs).toBe(48);
    expect(tool.startedAt).toBe(1_000);
    expect(tool.finishedAt).toBe(1_048);
    // Persisted output/isError remain authoritative after the resync.
    expect(tool.output).toBe('Edited src/lib.rs');
    expect(tool.status).toBe('completed');
    expect(turn.blocks.map((block) => block.kind)).toEqual(['text']);
  });

  it('falls back to the call id when a live tool was rekeyed to another message id', () => {
    const messages = [
      userMessage('u1', 'Edit it'),
      assistantMessage(MESSAGE_ID, [toolCallPart('call_1', 'edit', { path: 'a' })]),
      toolMessage('t1', [toolResultPart('call_1', 'edit', 'ok')]),
    ];
    const previous: ToolStepView[] = [
      {
        callId: 'call_1',
        messageId: 'some-other-message',
        name: 'edit',
        arguments: null,
        argumentsText: 'null',
        status: 'completed',
        progress: '',
        output: '',
        isError: false,
        truncated: false,
        images: [],
        diff: '--- a/other\n+++ b/other\n@@ -1 +1 @@\n-x\n+y\n',
        durationMs: 10,
        startedAt: 0,
        finishedAt: 10,
        seq: 0,
      },
    ];
    // Live events key by message id, but collectToolExtras also records the
    // bare call id so a rekeyed tool still keeps its live diff on resync.
    const extras = collectToolExtras([
      {
        id: 'turn-u1',
        request: null,
        blocks: [],
        tools: previous,
        notices: [],
        usage: emptyTotals(),
        steps: 0,
        status: 'completed',
        startedAt: null,
        finishedAt: null,
        sequence: 1,
      },
    ]);
    const [turn] = buildTurnsFromMessages(messages, extras);
    // The fallback key is keyed by call id only when the message id is absent;
    // collectToolExtras adds both forms, so a same-session resync still finds it.
    expect(turn.tools[0].diff).toBe(previous[0].diff);
    expect(turn.tools[0].messageId).toBe(MESSAGE_ID);
  });

  it('T55: rebuilds a steered user message as its own Steered turn after a tool step', () => {
    const messages = [
      userMessage('u1', 'Run the check'),
      assistantMessage(MESSAGE_ID, [
        toolCallPart('call_1', 'bash', { command: 'sleep 3' }),
        stepMetaPart(),
      ]),
      toolMessage('t1', [toolResultPart('call_1', 'bash', 'done')]),
      userMessage('u2', 'After the tool finishes, reply with exactly STEER_OK', 2_000),
      assistantMessage(MESSAGE_ID_2, [textPart('STEER_OK'), stepMetaPart()]),
    ];
    const turns = buildTurnsFromMessages(messages);
    expect(turns).toHaveLength(2);
    expect(turns[0].request).toMatchObject({ id: 'u1', text: 'Run the check' });
    expect(turns[0].request?.steered).toBeUndefined();
    expect(turns[1].request).toMatchObject({
      id: 'u2',
      text: 'After the tool finishes, reply with exactly STEER_OK',
      steered: true,
    });
    expect(turns[1].blocks.map((block) => block.kind)).toEqual(['text']);
    expect(turnCopyText(turns[1])).toBe('STEER_OK');
    // The steer is its own request card, not merged into the tool step.
    expect(turns[0].blocks).toEqual([]);
    expect(turns[0].tools).toHaveLength(1);
  });

  it('T55: keeps a normal next-turn user message after a final answer unsteeered', () => {
    const messages = [
      userMessage('u1', 'first'),
      assistantMessage(MESSAGE_ID, [textPart('first answer'), stepMetaPart()]),
      userMessage('u2', 'second'),
      assistantMessage(MESSAGE_ID_2, [textPart('second answer'), stepMetaPart()]),
    ];
    const turns = buildTurnsFromMessages(messages);
    expect(turns).toHaveLength(2);
    expect(turns[0].request?.steered).toBeUndefined();
    expect(turns[1].request?.steered).toBeUndefined();
  });

  it('T55: a compaction row between tool results and the steer does not break steer detection', () => {
    const messages = [
      userMessage('u1', 'Run the check'),
      assistantMessage(MESSAGE_ID, [
        toolCallPart('call_1', 'bash', { command: 'sleep 3' }),
        stepMetaPart(),
      ]),
      toolMessage('t1', [toolResultPart('call_1', 'bash', 'done')]),
      {
        id: 'c1',
        session_id: SESSION_ID,
        role: 'user' as const,
        parts: [compactionPart('summary', MESSAGE_ID)],
        created_at: 1_500,
      },
      userMessage('u2', 'steer after compaction', 2_000),
      assistantMessage(MESSAGE_ID_2, [textPart('after tools')]),
    ];
    const turns = buildTurnsFromMessages(messages);
    expect(turns).toHaveLength(2);
    expect(turns[0].blocks.map((block) => block.kind)).toEqual(['compaction']);
    expect(turns[1].request).toMatchObject({ id: 'u2', steered: true });
  });
});

describe('telemetry and notice helpers', () => {
  it('adds usage immutably', () => {
    const base = emptyTotals();
    const next = addUsage(
      base,
      { input_tokens: 10, output_tokens: 5, cache_read_tokens: 2, cache_write_tokens: 1 },
      0.25,
    );
    expect(base).toEqual({
      inputTokens: 0,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      costUsd: 0,
    });
    expect(next).toEqual({
      inputTokens: 10,
      outputTokens: 5,
      cacheReadTokens: 2,
      cacheWriteTokens: 1,
      costUsd: 0.25,
    });
    expect(addUsage(next, {
      input_tokens: 0,
      output_tokens: 0,
      cache_read_tokens: 0,
      cache_write_tokens: 0,
    }, Number.NaN).costUsd).toBe(0.25);
  });

  it('only produces a notice for abnormal stop reasons (completed stays quiet)', () => {
    expect(turnStopNotice('completed', 1)).toBeNull();
    expect(turnStopNotice('completed', 3)).toBeNull();
    expect(turnStopNotice('max_steps', 8)).toEqual({
      kind: 'warning',
      text: 'Stopped at the step limit after 8 steps.',
    });
    expect(turnStopNotice('cancelled', 2)).toEqual({
      kind: 'warning',
      text: 'Stopped — partial transcript kept.',
    });
    expect(turnStopNotice('error', 1)).toEqual({
      kind: 'error',
      text: 'Turn ended with an error — see the transcript above.',
    });
  });

  it('counts diagnostics and todo progress', () => {
    const counts = countDiagnostics({
      'src/a.rs': [
        {
          path: 'src/a.rs',
          line: 1,
          column: 1,
          severity: 'error',
          message: 'bad',
        },
        {
          path: 'src/a.rs',
          line: 2,
          column: 1,
          severity: 'warning',
          message: 'meh',
        },
      ],
      'src/b.rs': [
        {
          path: 'src/b.rs',
          line: 3,
          column: 1,
          severity: 'hint',
          message: 'note',
        },
      ],
      'src/c.rs': [],
    });
    expect(counts).toEqual({ total: 3, errors: 1, warnings: 1 });

    const todos: TodoItem[] = [
      { id: '1', content: 'Read', status: 'completed' },
      { id: '2', content: 'Edit', status: 'in_progress' },
      { id: '3', content: 'Test', status: 'pending' },
      { id: '4', content: 'Drop', status: 'cancelled' },
    ];
    expect(todoProgress(todos)).toEqual({ done: 1, total: 4 });
    expect(todoProgress([])).toEqual({ done: 0, total: 0 });
  });

  it('returns the head of the permission queue', () => {
    const request = {
      id: 'req-1',
      session_id: SESSION_ID,
      action: 'shell' as const,
      target: 'cargo test',
    };
    expect(currentPermission([])).toBeNull();
    expect(currentPermission([request])).toEqual(request);
  });

  it('keeps child session relationships available in fixtures', () => {
    expect(CHILD_SESSION_ID).not.toBe(SESSION_ID);
  });
});

describe('visibleToolRows (todowrite noise)', () => {
  const turn = buildTurnsFromMessages([
    userMessage('u1', 'Plan and read the README'),
    assistantMessage(MESSAGE_ID, [
      toolCallPart('call_todo_1', 'todowrite', {
        todos: [{ id: '1', content: 'Read the README', status: 'in_progress' }],
      }),
      toolCallPart('call_read', 'read', { path: 'README.md' }),
      toolCallPart('call_todo_2', 'todowrite', {
        todos: [{ id: '1', content: 'Read the README', status: 'completed' }],
      }),
    ]),
    toolMessage('t1', [
      toolResultPart('call_todo_1', 'todowrite', 'Working plan updated'),
      toolResultPart('call_read', 'read', '# README'),
      toolResultPart('call_todo_2', 'todowrite', 'Working plan updated'),
    ]),
  ])[0];

  it('hides todowrite rows from the visible timeline and its count', () => {
    expect(turn.tools.map((tool) => tool.name)).toEqual(['todowrite', 'read', 'todowrite']);
    expect(visibleToolRows(turn.tools).map((tool) => tool.callId)).toEqual(['call_read']);
    expect(visibleToolRows(turn.tools)).toHaveLength(1);
    expect(isTimelineHiddenTool('todoWrite')).toBe(true);
    expect(isTimelineHiddenTool(' todowrite ')).toBe(true);
    expect(isTimelineHiddenTool('read')).toBe(false);
  });

  it('keeps todowrite in the underlying turn so plan and inspector state stay intact', () => {
    expect(turn.tools.some((tool) => tool.callId === 'call_todo_1')).toBe(true);
    expect(turnHasTool([turn], 'call_todo_1')).toBe(true);
    expect(turnHasTool([turn], 'call_read')).toBe(true);
    // The grouped feed still carries every tool; only the component filters.
    const toolsItem = turnFeed(turn).find((item) => item.kind === 'tools');
    expect(toolsItem?.kind === 'tools' ? toolsItem.tools : []).toHaveLength(3);
  });

  it('leaves a strip that only updated the working plan with an empty visible timeline', () => {
    const todosOnly = turn.tools.filter((tool) => isTimelineHiddenTool(tool.name));
    expect(visibleToolRows(todosOnly)).toEqual([]);
    expect(visibleToolRows([])).toEqual([]);
    expect(visibleToolRows(turn.tools.filter((tool) => tool.name === 'read'))).toHaveLength(1);
  });
});

describe('turnCopyText (response-level Copy)', () => {
  it('joins text blocks with a blank line and excludes reasoning, compaction and tools', () => {
    const [turn] = buildTurnsFromMessages([
      userMessage('u1', 'Fix the failing test'),
      assistantMessage(MESSAGE_ID, [
        reasoningPart('Private chain of thought.'),
        textPart('First paragraph.'),
        toolCallPart('call_read', 'read', { path: 'README.md' }),
        stepMetaPart(),
      ]),
      toolMessage('t1', [toolResultPart('call_read', 'read', 'TOOL OUTPUT')]),
      {
        id: 'compact-u',
        session_id: SESSION_ID,
        role: 'user' as const,
        parts: [compactionPart('EARLIER WORK SUMMARIZED')],
        created_at: NOW + 5,
      },
      assistantMessage(MESSAGE_ID_2, [textPart('Second paragraph.'), stepMetaPart()]),
    ]);
    expect(turn.blocks.map((block) => block.kind)).toEqual([
      'reasoning',
      'text',
      'compaction',
      'text',
    ]);
    expect(turnCopyText(turn)).toBe('First paragraph.\n\nSecond paragraph.');
    const copied = turnCopyText(turn);
    expect(copied).not.toContain('Private chain of thought');
    expect(copied).not.toContain('EARLIER WORK SUMMARIZED');
    expect(copied).not.toContain('TOOL OUTPUT');
  });

  it('returns a single text block verbatim', () => {
    const [turn] = buildTurnsFromMessages([
      userMessage('u1', 'Hello'),
      assistantMessage(MESSAGE_ID, [textPart('Line one\nLine two')]),
    ]);
    expect(turnCopyText(turn)).toBe('Line one\nLine two');
  });

  it('returns an empty string when the turn has no text blocks', () => {
    const [turn] = buildTurnsFromMessages([
      userMessage('u1', 'Read the README'),
      assistantMessage(MESSAGE_ID, [
        reasoningPart('Thinking.'),
        toolCallPart('call_read', 'read', { path: 'README.md' }),
        stepMetaPart(),
      ]),
      toolMessage('t1', [toolResultPart('call_read', 'read', 'README')]),
    ]);
    expect(turn.blocks.some((block) => block.kind === 'text')).toBe(false);
    expect(turnCopyText(turn)).toBe('');
    expect(turnCopyText({ blocks: [] })).toBe('');
  });
});

describe('turnSelectedCallId (memo-friendly selection prop)', () => {
  const turnWith = (callId: string) =>
    buildTurnsFromMessages([
      userMessage('u1', 'Read the file'),
      assistantMessage(MESSAGE_ID, [toolCallPart(callId, 'read', { path: 'README.md' })]),
    ])[0];

  it('returns the selection only for the turn that owns the tool call', () => {
    const first = turnWith('call_one');
    const second = turnWith('call_two');
    expect(turnSelectedCallId(first, 'call_one')).toBe('call_one');
    expect(turnSelectedCallId(first, 'call_two')).toBeNull();
    expect(turnSelectedCallId(second, 'call_one')).toBeNull();
  });

  it('returns null when nothing is selected or the selection is stale', () => {
    const turn = turnWith('call_one');
    expect(turnSelectedCallId(turn, null)).toBeNull();
    expect(turnSelectedCallId(turn, 'missing-call')).toBeNull();
    expect(turnSelectedCallId({ tools: [] }, 'call_one')).toBeNull();
  });
});
