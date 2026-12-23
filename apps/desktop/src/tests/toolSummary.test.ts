// Pure collapsed tool-summary helper: friendly names, counts, running state,
// errors, hidden todowrite rows and the newest diff target.
import { describe, expect, it } from 'vitest';
import { summarizeToolCall } from '../lib/format';
import type { ToolStepView } from '../lib/ledger';
import { friendlyToolName, newestDiffCallId, summarizeTools } from '../lib/toolSummary';

let seq = 0;
function tool(overrides: Partial<ToolStepView> = {}): ToolStepView {
  seq += 1;
  return {
    callId: `call_${seq}`,
    messageId: 'm1',
    name: 'read',
    arguments: { path: 'README.md' },
    argumentsText: '{}',
    status: 'completed',
    progress: '',
    output: 'ok',
    isError: false,
    truncated: false,
    images: [],
    diff: null,
    durationMs: 12,
    startedAt: 0,
    finishedAt: 12,
    seq,
    ...overrides,
  };
}

describe('friendlyToolName', () => {
  it('maps known tool ids to quiet display names', () => {
    expect(friendlyToolName('read')).toBe('Read');
    expect(friendlyToolName('edit')).toBe('Edit');
    expect(friendlyToolName('bash')).toBe('Bash');
    expect(friendlyToolName('shell')).toBe('Bash');
    expect(friendlyToolName('apply_patch')).toBe('Patch');
    expect(friendlyToolName('webfetch')).toBe('Webfetch');
    expect(friendlyToolName('subagent')).toBe('Subagent');
  });

  it('labels the T110 websearch tool as Web search in the strip', () => {
    expect(friendlyToolName('websearch')).toBe('Web search');
    expect(friendlyToolName('  WebSearch ')).toBe('Web search');
  });

  it('normalizes case and whitespace and falls back to a capitalized token', () => {
    expect(friendlyToolName('  ReAd ')).toBe('Read');
    expect(friendlyToolName('mystery_tool')).toBe('Mystery_tool');
    expect(friendlyToolName('')).toBe('Tool');
  });
});

describe('summarizeTools', () => {
  it('collapses a run into Used N tools with first-use order and counts', () => {
    const summary = summarizeTools([
      tool({ name: 'read' }),
      tool({ name: 'edit' }),
      tool({ name: 'bash' }),
      tool({ name: 'read' }),
    ]);
    expect(summary.total).toBe(4);
    expect(summary.parts).toEqual([
      { label: 'Read', count: 2 },
      { label: 'Edit', count: 1 },
      { label: 'Bash', count: 1 },
    ]);
    expect(summary.label).toBe('Used 4 tools · Read ×2, Edit, Bash');
    expect(summary.running).toBe(false);
    expect(summary.errorCount).toBe(0);
  });

  it('uses the singular for a single tool', () => {
    expect(summarizeTools([tool({ name: 'read' })]).label).toBe('Used 1 tool · Read');
  });

  it('shows Using <latest running tool>… while a call is in flight', () => {
    const summary = summarizeTools([
      tool({ name: 'read', status: 'completed' }),
      tool({ name: 'bash', status: 'running' }),
      tool({ name: 'edit', status: 'running' }),
    ]);
    expect(summary.running).toBe(true);
    expect(summary.runningTool).toBe('Edit');
    expect(summary.label).toBe('Using Edit…');
  });

  it('falls back to normal wording when only completed tools remain', () => {
    const summary = summarizeTools([tool({ name: 'bash', status: 'completed' })]);
    expect(summary.running).toBe(false);
    expect(summary.runningTool).toBeNull();
  });

  it('counts errors separately without hiding them in the summary', () => {
    const summary = summarizeTools([
      tool({ name: 'edit', status: 'error', isError: true }),
      tool({ name: 'read', status: 'completed' }),
    ]);
    expect(summary.errorCount).toBe(1);
    expect(summary.label).toBe('Used 2 tools · Edit, Read');
  });

  it('excludes todowrite rows from the count, breakdown and diffs', () => {
    const summary = summarizeTools([
      tool({ name: 'todowrite', diff: 'ignored' }),
      tool({ name: 'read' }),
      tool({ name: 'todowrite' }),
    ]);
    expect(summary.total).toBe(1);
    expect(summary.label).toBe('Used 1 tool · Read');
    expect(summary.diffCallId).toBeNull();
  });

  it('returns an empty summary when only hidden rows exist', () => {
    const summary = summarizeTools([tool({ name: 'todowrite' }), tool({ name: 'todowrite' })]);
    expect(summary.total).toBe(0);
    expect(summary.parts).toEqual([]);
    expect(summary.label).toBe('');
    expect(summary.diffCallId).toBeNull();
  });

  it('points View diff at the newest call with a non-empty diff', () => {
    const older = tool({ name: 'edit', diff: '@@ -1 +1 @@\n-a\n+b' });
    const newest = tool({ name: 'edit', diff: '@@ -2 +2 @@\n-c\n+d' });
    const summary = summarizeTools([
      older,
      tool({ name: 'bash' }),
      newest,
      tool({ name: 'read', diff: '   ' }),
    ]);
    expect(summary.diffCallId).toBe(newest.callId);
    expect(summary.diffCallId).not.toBe(older.callId);
    expect(newestDiffCallId([])).toBeNull();
  });

  it('tracks a diff from a completed call even while another tool is running', () => {
    const summary = summarizeTools([
      tool({ name: 'edit', diff: '@@ -1 +1 @@\n-a\n+b' }),
      tool({ name: 'bash', status: 'running' }),
    ]);
    expect(summary.label).toBe('Using Bash…');
    expect(summary.diffCallId).not.toBeNull();
  });
});

it('groups worker actions and shell logs without exposing tool inputs', () => {
  const agent = (args: object) => tool({ name: 'subagent', arguments: { prompt: 'private', ...args } });
  const result = summarizeTools([
    agent({ thread: 'files', background: true }), agent({ action: 'steer' }),
    agent({ action: 'list' }), agent({ action: 'wait' }), agent({ action: 'cancel' }),
    agent({ resume: true }), tool({ name: 'bash_output', arguments: { shell_id: 'list' } }),
    tool({ name: 'bash_output', arguments: { offset: 1 } }),
  ]);
  expect(result.label).toBe('Used 8 tools · Background Explore, Agent steering, Agent list, Agent wait, Stop agent, Agent follow-up, Shell jobs, Shell log');
  expect(friendlyToolName('constructor')).toBe('Constructor');
});

it('shows a safe thread label when waiting for a worker', () => {
  const waiting = (thread?: string) => summarizeTools([
    tool({ name: 'subagent', status: 'running', arguments: { action: 'wait', thread } }),
  ]).label;
  expect(waiting('parser')).toBe('Waiting for parser…');
  expect(waiting()).toBe('Waiting for an agent…');
  expect(waiting('secret / path')).toBe('Waiting for an agent…');
});

it('describes active shell and agent actions without printing the command or prompt', () => {
  const active = (name: string, args: object) => summarizeTools([
    tool({ name, status: 'running', arguments: args }),
  ]).label;
  expect(active('bash_kill', { command: 'secret' })).toBe('Stopping shell…');
  expect(active('bash_output', { shell_id: 'list' })).toBe('Listing shells…');
  expect(active('subagent', { action: 'steer', thread: 'audit', prompt: 'secret' })).toBe('Steering audit…');
  expect(active('subagent', { resume: true, thread: 'audit' })).toBe('Resuming audit…');
  expect(active('subagent', { background: true, thread: 'audit' })).toBe('Starting audit…');
});

it('distinguishes background roles, mixed waiting, catalog discovery and session navigation', () => {
  const summarize = (name: string, args: object, running = false) => summarizeTools([
    tool({ name, status: running ? 'running' : 'completed', arguments: args }),
  ]).label;
  expect(summarize('subagent', { background: true, agent: 'general' })).toContain('Background General');
  expect(summarize('subagent', { background: true, agent: 'writer' })).toContain('Background agent');
  expect(summarize('subagent', { action: 'wait', include_shells: true }, true)).toBe('Waiting for a job…');
  expect(summarize('subagent', { action: 'models' }, true)).toBe('Listing agent models…');
  expect(summarize('bash', { yield_ms: 500, command: 'private' }, true)).toBe('Running command…');
  expect(summarize('cd', { path: 'example' }, true)).toBe('Changing directory…');
  expect(summarizeToolCall('cd', { path: null })).toBe('Workspace root');
  expect(summarizeToolCall('subagent', { description: 'Short label', prompt: 'private' })).toBe('Short label');
  expect(summarizeToolCall('subagent', { action: 'cancel', thread: 'parser' })).toBe('cancel · parser');
});

it('keeps the background count scoped to exact rows without changing ongoing tool or failure details', () => {
  const one = tool({ name: 'subagent', arguments: { background: true, thread: 'private' } });
  const two = tool({ name: 'subagent', arguments: { background: true, prompt: 'private' } });
  const live = new Set([one, two]);
  expect(summarizeTools([one], live)).toMatchObject({ running: true, workers: 1, label: '1 agent running' });
  expect(summarizeTools([one, two, tool({ name: 'bash', status: 'running' }),
    tool({ name: 'edit', isError: true, status: 'error' })], live)).toMatchObject({
    running: true, runningTool: 'Bash', workers: 2, errorCount: 1, label: '2 agents running · Using Bash…',
  });
  expect(summarizeTools([{ ...one }], live).running).toBe(false);
  expect(summarizeTools([two]).label).toBe('Used 1 tool · Background Explore');
  expect(one.status).toBe('completed');
});
