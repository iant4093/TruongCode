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
  it('checks coverage against replies, original requests, auxiliary usage and complete model rows', () => {
    const coverage = { missing_steps: 2, unconfirmed_costs: 0, missing_tokens: 0 };
    const extra = { ...coverage, text: '/private' };
    expect(checked({ coverage: extra }).coverage).toEqual(coverage);
    expect(checked({}).coverage).toBeUndefined();
    for (const bad of [
      null, undefined, [], 'private', {}, Object.create(coverage), { ...coverage, missing_steps: 1 },
      { ...coverage, missing_steps: 4 }, { ...coverage, unconfirmed_costs: 1 }, { ...coverage, missing_tokens: 1 },
      { ...coverage, unconfirmed_costs: -1 }, { ...coverage, unconfirmed_costs: 1.5 },
      { ...coverage, missing_tokens: Number.MAX_VALUE }, { ...coverage, missing_tokens: '0' },
    ]) expect(() => checked({ coverage: bad })).toThrow();
    const combined = { ...usage, compactions: 1, asides: 1, titles: 1, goal_checks: 1 };
    const partial = { ...coverage, unconfirmed_costs: 2, missing_tokens: 4 };
    const options = { usage: combined, models: [{ ...sample.models[0], usage: combined }] };
    expect(checked({ ...options, coverage: partial }).coverage).toEqual(partial);
    expect(() => checked({ usage: combined, coverage: partial })).toThrow();
    expect(() => checked({ ...options, coverage: { ...partial, missing_tokens: 5 } })).toThrow();
    const zero = { ...usage, cost_usd: 0 };
    expect(() => checked({ usage: zero, coverage })).toThrow();
    expect(() => checked({ models: [{ ...sample.models[0], usage: zero }], coverage })).toThrow();
  });

  it('bounds UTC days before formatting the chart with Intl', () => {
    const range = (end: number): Partial<WorkspaceStats> => ({
      first_day: end - 6, last_day: end, activity: [[end, 3]],
    });
    const result = checked(range(100_000_000));
    expect(Number.isFinite(new Date(result.last_day * 86_400_000).getTime())).toBe(true);
    expect(() => checked(range(100_000_001))).toThrow();
    expect(() => checked(range(5))).toThrow();
  });

  it('keeps explicit cancellations out of failures and checks their row and period totals', () => {
    const totals = { succeeded: 3, failed: 1, cancelled: 3, unfinished: 1 };
    const rows = [
      { name: 'read', calls: 4, outcomes: { succeeded: 3, failed: 1, unfinished: 0 } },
      { name: 'Other tools', calls: 4, outcomes: { succeeded: 0, failed: 0, cancelled: 3, unfinished: 1 } },
    ];
    const raw = { tool_outcomes: totals, tools: rows };
    expect(checked(raw).tool_outcomes).toEqual(totals);
    expect(checked(raw).tools).toEqual(rows);
    expect(() => checked({ ...raw, tool_outcomes: { ...totals, cancelled: 2, failed: 2 } })).toThrow();
    for (const cancelled of [1.5, -1, Number.NaN, Number.MAX_SAFE_INTEGER + 1, '3', true, null, undefined]) {
      expect(() => checked({ ...raw, tool_outcomes: { ...totals, cancelled } as typeof totals })).toThrow();
    }
  });

  it('only projects complete tool outcomes matching the row and period totals', () => {
    const totals = { succeeded: 4, failed: 1, unfinished: 3 };
    const outcomes = { succeeded: 3, failed: 1, unfinished: 0 };
    const other = { succeeded: 1, failed: 0, unfinished: 3 };
    const raw = {
      tool_outcomes: { ...totals, by_tool: { mcp_secret: outcomes } },
      tools: [
        { name: 'read', calls: 4, outcomes: { ...outcomes, request: 'private' } },
        { name: 'Other tools', calls: 4, outcomes: { ...other, source: 'private' } },
      ],
    };
    const result = checked(raw);
    expect(result.tool_outcomes).toEqual(totals);
    expect(result.tools).toEqual([{ name: 'read', calls: 4, outcomes },
      { name: 'Other tools', calls: 4, outcomes: other }]);
    expect(JSON.stringify(result)).not.toMatch(/private|mcp_secret|by_tool/);
    expect(checked({})).not.toHaveProperty('tool_outcomes');
    expect(checked({}).tools[0]).not.toHaveProperty('outcomes');
    const none = { succeeded: 0, failed: 0, unfinished: 0 };
    expect(checked({ tool_calls: 0, tools: [], tool_outcomes: none }).tool_outcomes).toEqual(none);
    const rows = raw.tools;
    const bad = [
      { tool_outcomes: totals }, { tools: rows }, { ...raw, tool_outcomes: undefined },
      { ...raw, tool_outcomes: null }, { ...raw, tool_outcomes: { succeeded: 4, failed: 4 } },
      { ...raw, tool_outcomes: { ...totals, failed: 0, unfinished: 4 } },
      { ...raw, tools: [rows[1], rows[0]] },
      { ...raw, tools: [{ name: 'read', calls: 4 }, rows[1]] },
      { ...raw, tools: [{ ...rows[0], name: 'mcp_secret' }, rows[1]] },
      { ...raw, tools: [{ ...rows[0], calls: 3 }, { ...rows[1], calls: 5 }] },
      { ...raw, tools: [{ ...rows[0], outcomes: undefined }, rows[1]] },
      { ...raw, tools: [{ ...rows[0], outcomes: null }, rows[1]] },
      { tool_calls: 0, tools: [{ name: 'read', calls: 0, outcomes: none }], tool_outcomes: none },
      { tool_calls: 13, tools: Array.from({ length: 13 }, (_, i) => ({ name: 'tool-' + i, calls: 1 })) },
    ];
    for (const invalid of bad) expect(() => checked(invalid as Partial<WorkspaceStats>)).toThrow();
    for (const failed of [NaN, -1, 0.5, Number.MAX_SAFE_INTEGER + 1, '1', null]) {
      const invalid = { ...outcomes, failed } as typeof outcomes;
      expect(() => checked({ ...raw, tools: [{ ...rows[0], outcomes: invalid }, rows[1]] })).toThrow();
      expect(() => checked({ ...raw, tool_outcomes: { ...totals, failed } as typeof totals })).toThrow();
    }
  });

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
