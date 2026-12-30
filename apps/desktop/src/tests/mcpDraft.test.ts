import { describe, expect, it } from 'vitest';
import type { ComposerMcpPrompt } from '../contract';
import { bindMcpDraft, checkedMcpResult, McpDrafts, resolveMcpDraft } from '../lib/mcpDraft';

const prompt: ComposerMcpPrompt = {
  server: 'demo', name: 'status', command: 'demo:status', title: null, hint: null,
  description: 'Summary', connection: 'one', arguments: [],
};
const draft = '/demo:status ';
const binding = bindMcpDraft(null, draft, [prompt]);
const original = {
  workspacePath: '/one', activeSessionId: 'chat',
  activeSession: {
    id: 'chat', mode: 'build' as const, model_id: 'test', parent_id: null, title: 'Topic', created_at: 10, updated_at: 20,
  },
};
const elsewhere = { ...original, workspacePath: '/elsewhere' };

describe('live and restored MCP prompt recipients', () => {
  it('returns to the exact connection across session or project detours', () => {
    const drafts = new McpDrafts();
    expect(drafts.switch(original, binding, elsewhere, '')).toBeNull();
    const back = drafts.switch(elsewhere, null, original, draft);
    expect(back).toBe(binding);
    expect(resolveMcpDraft(back, draft, [prompt])).toMatchObject({ prompt, args: [] });
    const changed = { ...prompt, connection: 'two' };
    expect(resolveMcpDraft(back, draft, [changed])).toHaveProperty('error');
    expect(bindMcpDraft(back, draft + 'edit', [changed])).toBe(binding);
  });

  it('never revives the same visible name for a different chat, project or reused ID', () => {
    for (const other of [
      elsewhere,
      { ...original, activeSessionId: 'different' },
      { ...original, activeSession: { ...original.activeSession, created_at: 30 } },
      { ...original, activeSession: null, activeSessionId: null },
    ]) {
      const restored = new McpDrafts().switch(original, binding, other, draft);
      expect(resolveMcpDraft(restored, draft, [prompt])).toHaveProperty('error');
      expect(bindMcpDraft(restored, draft, [prompt])).toBe(restored);
      expect(bindMcpDraft(restored, '/demo:', [prompt])).toBeNull();
    }
  });

  it('checks the complete native prompt row before invoking or accepting a result', () => {
    const selected = { ...prompt, arguments: [{ name: 'topic', required: false, description: 'Which topic' }] };
    const bound = bindMcpDraft(null, draft, [selected]);
    const result = { server: prompt.server, name: prompt.name, title: null, text: 'reviewed', messages: [], truncated: false };
    for (const changed of [
      { ...selected, title: 'New title' },
      { ...selected, hint: 'New usage' },
      { ...selected, description: 'Other behavior' },
      { ...selected, arguments: [{ ...selected.arguments[0]!, description: 'New meaning' }] },
    ]) {
      expect(resolveMcpDraft(bound, draft, [changed])).toHaveProperty('error');
      expect(checkedMcpResult(selected, [changed], result)).toHaveProperty('error');
    }
    const refreshed = { ...selected, arguments: selected.arguments.map(arg => ({ ...arg })) };
    expect(resolveMcpDraft(bound, draft, [refreshed])).toMatchObject({ prompt: refreshed });
    expect(checkedMcpResult(selected, [refreshed], result)).toEqual({ text: result.text, overrides: null });
  });

  it('treats a matching complete answer as inert text and rejects stale results', () => {
    const result = { server: prompt.server, name: prompt.name, title: null, text: 'reviewed', messages: [], truncated: false };
    expect(checkedMcpResult(prompt, [prompt], result)).toEqual({ text: 'reviewed', overrides: null });
    expect(checkedMcpResult(prompt, [], result)).toHaveProperty('error');
    expect(checkedMcpResult(prompt, [prompt], { ...result, name: 'other' })).toHaveProperty('error');
  });

  it('does not reserve unrelated paths, URLs, ordinary text or custom command names', () => {
    for (const text of ['/custom text', '/tmp/foo:bar', '/https://example.org', 'review /demo:status']) {
      expect(resolveMcpDraft(null, text, [prompt])).toBeNull();
    }
  });
});
