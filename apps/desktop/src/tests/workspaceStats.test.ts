import { describe, expect, it } from 'vitest';
import type { WorkspaceStats } from '../contract';
import { checkedStats, replyBuckets, validStatsId } from '../lib/workspaceStats';

const id = 'b2e7eed5-533c-4ea1-85bf-faa9a4bc071b';
const usage = { steps: 1, input_tokens: 10, output_tokens: 12, cache_read_tokens: 20, cache_write_tokens: 1, cost_usd: 0.05 };
const sample: WorkspaceStats = {
  id, revision: 4, period: 'seven_days', first_day: 20, last_day: 26, history_limited: false,
  active_days: 1, longest_streak: 1, sessions: 1, subagents: 0, user_messages: 1, assistant_messages: 3,
  tool_calls: 8, tokens: 43, unknown_cache: false, usage,
  models: [{ name: 'Other models', tokens: 43, usage }], tools: [{ name: 'Other tools', calls: 8 }], activity: [[23, 3]],
};
const checked = (changes: Partial<WorkspaceStats>) => checkedStats({ ...sample, ...changes }, id, 4, 'seven_days');

describe('Workspace usage reports', () => {
  it('checks optional goal counts and safe request totals on summary and model rows', () => {
    expect(checked({}).usage.goal_checks).toBe(0);
    const extra = { ...usage, asides: 1, goal_checks: 2 };
    const item = { ...sample.models[0], usage: extra };
    const report = checked({ usage: extra, models: [item] });
    expect(report.usage).toMatchObject({ steps: 1, asides: 1, goal_checks: 2 });
    expect(report.models[0].usage).toMatchObject({ steps: 1, asides: 1, goal_checks: 2 });
    for (const goal_checks of [-1, 0.5, NaN, Number.MAX_SAFE_INTEGER, Number.MAX_SAFE_INTEGER + 1]) {
      const usage = { ...extra, goal_checks };
      expect(() => checked({ usage })).toThrow();
      expect(() => checked({ models: [{ ...item, usage }] })).toThrow();
    }
  });

  it('checks optional side question counts for the totals and individual model rows', () => {
    expect(checked({}).usage.asides).toBe(0);
    const extra = { ...usage, asides: 2 };
    const item = { ...sample.models[0], usage: extra };
    const report = checked({ usage: extra, models: [item] });
    expect(report.usage.asides).toBe(2);
    expect(report.models[0].usage.asides).toBe(2);
    for (const asides of [-1, 0.5, NaN, Number.MAX_SAFE_INTEGER + 1]) {
      const usage = { ...extra, asides };
      expect(() => checked({ usage })).toThrow();
      expect(() => checked({ models: [{ ...item, usage }] })).toThrow();
    }
  });

  it('checks opaque host handles and projects legacy counts without forwarding unknown fields', () => {
    expect(validStatsId(id)).toBe(true);
    expect(validStatsId(id + '/extra')).toBe(false);
    expect(validStatsId('00000000-0000-0000-0000-000000000000')).toBe(false);
    const extra = { ...sample, path: '/private', models: [{ ...sample.models[0], note: '/private' }],
      tools: [{ ...sample.tools[0], data: '/private' }], usage: { ...usage, request: '/private' } };
    const result = checked(extra);
    expect(result.usage).toMatchObject({ titles: 0, compactions: 0, steps: 1 });
    expect(JSON.stringify(result)).not.toContain('/private');
  });

  it('rejects foreign, invalid, oversized or unsafe summaries', () => {
    const invalid: Partial<WorkspaceStats>[] = [
      { id: 'other' }, { revision: 5 }, { period: 'all' }, { tokens: -1 }, { tokens: 44 },
      { assistant_messages: 4 }, { first_day: 27 }, { last_day: 386 }, { first_day: 20.5 },
      { active_days: 2 }, { longest_streak: 2 }, { tool_calls: 9 },
      { activity: [[25, 1], [24, 2]] }, { activity: [[19, 3]] }, { activity: [[27, 3]] },
      { tools: [{ name: 'mcp_hidden', calls: 8 }] }, { tools: [{ name: 'name'.repeat(25), calls: 8 }] },
      { tools: [{ name: 'read', calls: 4 }, { name: 'read', calls: 4 }] },
      { models: [{ name: 'secret/path', usage, tokens: 43 }] },
      { tools: Array.from({ length: 14 }, (_, i) => ({ name: 'tool-' + i, calls: 1 })), tool_calls: 14 },
      { usage: { ...usage, cost_usd: Infinity } }, { usage: { ...usage, steps: Number.MAX_SAFE_INTEGER + 1 } },
    ];
    for (const bad of invalid) expect(() => checked(bad)).toThrow();
  });

  it('zero-fills sparse days, preserves leap years and bounds the partial last week', () => {
    expect(replyBuckets(sample).map((row) => row.replies)).toEqual([0, 0, 0, 3, 0, 0, 0]);
    const year = replyBuckets({ first_day: 20, last_day: 385, activity: [[25, 2], [26, 7], [27, 3], [385, 2]] });
    expect(year).toHaveLength(53);
    expect(year[0]).toEqual({ start: 20, end: 26, replies: 9 });
    expect(year[1].replies).toBe(3);
    expect(year.at(-1)).toEqual({ start: 384, end: 385, replies: 2 });
    expect(year.reduce((sum, row) => sum + row.replies, 0)).toBe(14);
  });
});
