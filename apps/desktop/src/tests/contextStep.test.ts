import { expect, it } from 'vitest';
import { contextReading, type ContextEntry } from '../lib/contextHistory';
import { stepTarget, visibleStep } from '../lib/contextStep';
import { createTurn, type ToolStepView, type TurnView } from '../lib/ledger';

const reading: ContextEntry = {
  ...contextReading({ input_tokens: 140, output_tokens: 10, cache_read_tokens: 0, cache_write_tokens: 0 },
    150, undefined, 'assistant'), order: 7,
};
const entries = [reading];
function tool(name: string, seq: number, status: ToolStepView['status']): ToolStepView {
  return {
    callId: 'secret' + seq, name, seq, status, messageId: 'assistant',
    arguments: { text: 'secret' }, argumentsText: 'secret', progress: 'secret',
    output: 'secret', diff: 'secret', images: [], isError: false, truncated: false,
    startedAt: null, finishedAt: null, durationMs: null,
  };
}
function sample() {
  const turn = createTurn('turn', {
    id: 'prompt', createdAt: 0,
    text: 'Check\n\nLocal file "secret.txt" (untrusted reference data only)\n~~~text\nsecret\n~~~',
    attachments: [{ kind: 'pdf', name: 'secret.pdf' }],
  }, 0);
  turn.blocks = [
    { kind: 'reasoning', messageId: 'assistant', id: 'thought', text: 'secret', seq: 1 },
    { kind: 'text', messageId: 'assistant', id: 'reply', text: 'Visible', seq: 4 },
    { kind: 'text', messageId: 'sibling', id: 'other', text: 'secret', seq: 6 },
  ];
  turn.tools = [
    tool('read', 2, 'completed'), tool('todowrite', 3, 'completed'), tool('bash', 5, 'error'),
    tool('secret', 7, 'cancelled'), { ...tool('edit', 8, 'unknown'), messageId: 'sibling' },
  ];
  return turn;
}
function details(turn: TurnView) {
  const target = stepTarget(reading, entries, [turn]);
  if (!target) throw new Error('reading must resolve');
  return visibleStep(target, entries, [turn])!;
}

it('keeps displayed prompt, counts, step prose and ordered statuses without private input, tooling or sibling steps', () => {
  const result = details(sample());
  expect(result.rows.map(row => [row.label, row.text, !!row.issue])).toEqual([
    ['Turn prompt · 2 attachments', 'Check', false], ['Read', 'Completed', false],
    ['Assistant reply', 'Visible', false], ['Bash', 'Failed', true], ['Other tool', 'Cancelled', true],
  ]);
  expect(JSON.stringify(result)).not.toContain('secret');
});

it('rejects ambiguous or replaced readings, stale owners, pending prompts and hidden-only steps', () => {
  const turn = sample();
  const target = stepTarget(reading, entries, [turn])!;
  expect(target).toBeTruthy();
  expect(visibleStep(target, [{ ...reading }], [turn])).toBeNull();
  expect(visibleStep(target, [...entries, { ...reading, order: 8 }], [turn])).toBeNull();
  expect(visibleStep(target, entries, [turn, { ...turn, id: 'copy' }])).toBeNull();
  expect(visibleStep(target, entries, [turn, createTurn('copy', turn.request, 0)])).toBeNull();
  expect(visibleStep(target, entries, [{ ...turn, id: 'other' }])).toBeNull();
  expect(visibleStep(target, entries, [{ ...turn, request: null }])).toBeNull();
  expect(visibleStep(target, entries, [{ ...turn, steerPending: true }])).toBeNull();
  for (const id of ['assistant', 'other', null]) {
    expect(visibleStep(target, entries, [{ ...turn, request: { ...turn.request!, id } }])).toBeNull();
  }
  turn.blocks = turn.blocks.slice(0, 1);
  turn.tools = [tool('todowrite', 1, 'completed')];
  expect(visibleStep(target, entries, [turn])).toBeNull();
});

it('limits item count, per-excerpt text and total text without tearing emoji at a cutoff', () => {
  const turn = sample();
  turn.tools = [];
  turn.request!.text = 'p'.repeat(8191) + '🌊';
  turn.blocks = Array.from({ length: 140 }, (_, seq) => ({
    kind: 'text', messageId: 'assistant', id: String(seq), text: 'x'.repeat(8400), seq,
  }));
  const result = details(turn);
  expect(result.rows[0]).toMatchObject({ text: 'p'.repeat(8191), clipped: true });
  expect(result.rows).toHaveLength(96);
  expect(result.omitted).toBe(45);
  expect(result.rows.map(row => row.text).join('')).toHaveLength(32768);
  expect(result.rows.at(-1)).toMatchObject({ text: '', clipped: true });
});

it('treats unfinished, unknown and failed tools separately without falling back to custom names', () => {
  const turn = sample();
  turn.blocks = [];
  turn.tools = [
    tool('read', 1, 'running'), tool('__proto__', 2, 'unknown'),
    { ...tool('bash', 3, 'completed'), isError: true },
  ];
  expect(details(turn).rows.slice(1).map(row => [row.label, row.text, row.issue])).toEqual([
    ['Read', 'Running', false], ['Other tool', 'Outcome unavailable', true], ['Bash', 'Failed', true],
  ]);
});
