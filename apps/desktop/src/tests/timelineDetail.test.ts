import { expect, it } from 'vitest';
import { createTurn, turnCopyText, turnFeed, type ToolStepView } from '../lib/ledger';
import { parsePreferences } from '../lib/preferences';
import { validDisplayPatch } from '../lib/settingsWindow';
import { activePreset, COMPACT, DETAIL_FIELDS, DETAIL_KEYS, DETAIL_PRESETS, presentTimeline, timelineDetail } from '../lib/timelineDetail';

it('accepts only the same closed set of placements on disk and in the display window', () => {
  expect(activePreset(parsePreferences({}))).toBe('compact');
  expect(timelineDetail({})).toEqual(COMPACT);
  for (const preset of DETAIL_PRESETS) {
    expect(activePreset(parsePreferences(preset.values))).toBe(preset.name);
    expect(validDisplayPatch(preset.values)).toBe(true);
  }
  for (const key of DETAIL_KEYS) {
    for (const value of ['grouped', 'hidden', 'expanded', 'separate', 'constructor', null, true, [], {}]) {
      const valid = DETAIL_FIELDS[key].options.some(x => x === value);
      expect(validDisplayPatch({ [key]: value })).toBe(valid);
      expect(parsePreferences({ [key]: value })[key]).toBe(valid ? value : COMPACT[key]);
    }
  }
  expect(validDisplayPatch({ ...COMPACT, autoAcceptPermissions: true })).toBe(false);
  expect(activePreset({ ...COMPACT, timelineWorkers: 'hidden' })).toBe('custom');
  expect(timelineDetail(Object.create({ timelineTools: 'hidden' }))).toEqual(COMPACT);
});

function call(name: string, seq: number, extra: Partial<ToolStepView> = {}): ToolStepView {
  return {
    callId: String(seq), messageId: 'step', name, arguments: {}, argumentsText: '{}', status: 'completed',
    progress: '', output: '', isError: false, truncated: false, images: [], diff: null,
    durationMs: 1, startedAt: 0, finishedAt: 1, seq, ...extra,
  };
}

it('keeps tool and response order while suppressing only ordinary settled work', () => {
  const turn = createTurn('t', null, 0);
  turn.tools = [
    call('shell', 2), call('apply_patch', 3), call('subagent', 4), call('read', 5),
    call('grep', 6), call('todowrite', 7), call('bash', 8, { isError: true, status: 'error' }),
    call('read', 9, { truncated: true }), call('list', 10, { status: 'running' }),
    call('browser', 11, { images: [{ media_type: 'image/png', data: 'sample' }] }),
    call('mcp', 12),
  ];
  turn.blocks = [
    { kind: 'text', id: 'a', seq: 1, messageId: 'one', text: 'Checking.' },
    { kind: 'text', id: 'b', seq: 13, messageId: 'last', text: 'Done.' },
    { kind: 'text', id: 'c', seq: 14, messageId: 'last', text: 'Details.' },
  ];
  turn.notices.push({ id: 'notice', kind: 'info', text: 'Finished' });
  const feed = turnFeed(turn);
  const quiet = { ...DETAIL_PRESETS[4].values, timelineCommentary: 'hidden' as const };
  const show = (reveal = false, find = false) => presentTimeline(turn, feed, quiet, '6', [
    { id: 'v', session_id: 's', tool: 'mcp', server: 's', remaining_ms: 12, message_id: 'step', call_id: '12' },
  ], reveal, find);
  const sequence = (value: ReturnType<typeof show>) => value.items.flatMap(item =>
    item.kind === 'block' ? [item.block.seq] : item.tools.map(t => t.seq));
  const full = [1, 2, 3, 4, 5, 6, 8, 9, 10, 11, 12, 13, 14];
  expect(sequence(show())).toEqual(full);
  expect(show().hidden).toBe(0);
  turn.status = 'completed';
  const copy = turnCopyText(turn);
  expect(sequence(show())).toEqual([6, 8, 9, 10, 11, 12, 13, 14]);
  expect(sequence(show(false, true))).toEqual([1, 6, 8, 9, 10, 11, 12, 13, 14]);
  expect(show().hidden).toBe(6);
  expect(show().notices).toBe('hidden');
  expect(sequence(show(true))).toEqual(full);
  expect(show(true).notices).toBe('separate');
  turn.notices.push({ id: 'bad', kind: 'warning', text: 'Required notice' });
  expect(show().notices).toBe('separate');
  const detail = presentTimeline(turn, feed, DETAIL_PRESETS[1].values, null, undefined, false, false);
  expect(sequence(detail)).toEqual(full);
  expect(detail.items.filter(i => i.kind === 'tools').map(i => i.placement)).toEqual([
    'expanded', 'expanded', 'separate', 'grouped', 'expanded', 'grouped',
  ]);
  expect(turnCopyText(turn)).toBe(copy);
  expect(turn.tools).toHaveLength(11);
  expect(turn.tools[5].name).toBe('todowrite');
});

it('retains only proven active launches from settled cards when subagent activity is hidden', () => {
  const turn = createTurn('first', null, 1);
  turn.status = 'completed';
  const launch = call('subagent', 0);
  turn.tools = [launch, call('subagent', 1)];
  const feed = turnFeed(turn);
  const quiet = { ...COMPACT, timelineWorkers: 'hidden' as const };
  const show = (live?: Set<ToolStepView>) => presentTimeline(turn, feed, quiet, null, undefined, false, false, live);
  expect(show(new Set([launch]))).toMatchObject({ hidden: 1, items: [{ kind: 'tools', tools: [launch] }] });
  expect(show(new Set([{ ...launch }])).hidden).toBe(2);
  expect(show().items).toEqual([]);
});
