import { describe, expect, it } from 'vitest';
import type { PendingQuestion } from '../contract';
import { mcpFormFailure, mcpFormOwner, unconfirmed } from '../lib/mcpForm';
import { QuestionDrafts } from '../lib/questionDrafts';
import { checkedQuestionQueue, isPendingQuestionPayload, sameQuestionRequest } from '../lib/questions';
import { stateFromSnapshot } from '../lib/workbench';
import { CHILD_SESSION_ID, NOW, SESSION_ID, SESSION_ID_2, session, snapshot } from './fixtures';

function form(server = 'Test  server'): PendingQuestion {
  return {
    id: 'request', created_at: NOW, session_id: SESSION_ID, call_id: 'exact-tool-call',
    mcp: { server, tool: 'inventory.lookup', transport: 'stdio' },
    questions: [{
      header: 'Send?', question: 'Do you agree?', custom: false, multiple: false,
      options: [{ label: 'Decline' }, { label: 'Send to ' + server }],
    }],
  };
}

describe('MCP form envelope', () => {
  it('captures only the immutable broker identity, never a question or option claiming to be a server', () => {
    const payload = form();
    const origin = { ...payload.mcp!, endpoint: 'private', model: 'private' };
    const pending = checkedQuestionQueue([{ ...payload, mcp: origin }], [])![0];
    origin.server = 'other';
    expect(pending.mcp).toEqual(payload.mcp);
    expect(Object.isFrozen(pending.mcp)).toBe(true);
    expect(checkedQuestionQueue([payload], [pending])![0]).toBe(pending);
    const { mcp, ...ordinary } = payload;
    const forged = { ...ordinary, questions: ordinary.questions.map(prompt => ({ ...prompt, mcp })) };
    expect(checkedQuestionQueue([forged], [])![0]).not.toHaveProperty('mcp');
    for (const changed of [ordinary, form('Test server'), { ...payload, mcp: { ...mcp!, tool: 'new' } },
      { ...payload, mcp: { ...mcp!, transport: 'streamable_http' as const } }]) {
      expect(isPendingQuestionPayload(changed)).toBe(true);
      expect(sameQuestionRequest(pending, changed)).toBe(false);
      expect(checkedQuestionQueue([changed], [pending])).toBeUndefined();
    }
  });

  it('requires the exact origin grammar and ordered sharing prompt, including agreements', () => {
    const valid = form('s'.repeat(64));
    expect(isPendingQuestionPayload(valid)).toBe(true);
    for (const name of ['', '   ', ' x', 'x ', 'a/b', 'x:y', '<img>', 'num\nber', '人', 'a'.repeat(65)]) {
      expect(isPendingQuestionPayload(form(name))).toBe(false);
      expect(isPendingQuestionPayload({ ...valid, mcp: { ...valid.mcp, tool: name } })).toBe(false);
    }
    for (const mcp of [null, undefined, [], false, {}, { ...valid.mcp, transport: 'http' }]) {
      expect(isPendingQuestionPayload({ ...valid, mcp })).toBe(false);
    }
    const prompt = valid.questions[0];
    for (const changes of [
      { custom: true }, { multiple: true }, { multiple: undefined }, { custom: undefined },
      { question: 'a'.repeat(501) }, { header: 'a'.repeat(31) },
      { options: Array(2) }, { options: prompt.options.slice().reverse() }, { options: prompt.options.slice(0, 1) },
      { options: [prompt.options[0], { label: 'Send to other' }] },
      { options: [{ label: 'Decline', description: 'Use this!' }, prompt.options[1]] },
    ]) expect(isPendingQuestionPayload({ ...valid, questions: [{ ...prompt, ...changes }] })).toBe(false);
  });

  it('retains entered fields but never restores an affirmative choice or the review page', () => {
    const page = { index: 2, drafts: [
      { selected: [], other: true, custom: 'entered' },
      { selected: [1], other: false, custom: '' },
    ] };
    expect(unconfirmed(page)).toEqual({
      drafts: [page.drafts[0], { selected: [], other: false, custom: '' }], index: 1,
    });
    expect(page.drafts[1].selected).toEqual([1]);
  });

  it('accepts only known validation copy without disclosing arbitrary provider errors', () => {
    const message = 'Check the length of your text against the requested range.';
    expect(mcpFormFailure(message)).toEqual(message);
    expect(mcpFormFailure('invalid answer: ' + message)).toEqual(message);
    for (const reason of [null, new Error('private'), 'invalid answer: ' + message + ' private']) {
      expect(mcpFormFailure(reason)).toBe('Check your answers and review the sharing choice again.');
    }
  });
});

describe('MCP reply ownership', () => {
  const child = session({ id: CHILD_SESSION_ID, parent_id: SESSION_ID });
  const board = stateFromSnapshot(snapshot({
    sessions: [session(), child], busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID],
    steer_turn_id: '00000000-0000-4000-8000-000000000001',
  }));
  const scope = { root: SESSION_ID, workspace: board.workspacePath };

  it('rejects an unproven primary, different workspace, missing ancestors and idle displays', () => {
    const request = form();
    expect(mcpFormOwner(board, request, scope)).toBeTruthy();
    for (const owner of [null, { ...scope, workspace: 'other' }, { ...scope, root: SESSION_ID_2 }]) {
      expect(mcpFormOwner(board, request, owner)).toBeNull();
    }
    for (const changes of [{ busy: false }, { cancelling: true }, { runningSessionIds: [] },
      { activeSessionId: SESSION_ID_2 }, { sessions: [session({ created_at: NOW })] }]) {
      expect(mcpFormOwner({ ...board, ...changes }, request, scope)).toBeNull();
    }
  });

  it('binds a child to the same live launch, child record and parent', () => {
    const request = { ...form(), session_id: CHILD_SESSION_ID };
    const key = mcpFormOwner(board, request, scope);
    expect(key).toBeTruthy();
    for (const changes of [
      { steering: null }, { sessions: [session()] }, { sessions: [session(), child, child] },
      { sessions: [session(), { ...child, parent_id: null }] },
    ]) expect(mcpFormOwner({ ...board, ...changes }, request, scope)).toBeNull();
    const another = { ...board, sessions: [session(), { ...child, created_at: NOW + 1 }] };
    expect(mcpFormOwner(another, request, scope)).not.toBe(key);
  });

  it('fences obsolete UI callbacks through a covered, superseded or contradictory review', () => {
    const drafts = new QuestionDrafts();
    const request = form();
    drafts.sync([request], () => scope, board, true);
    drafts.bindMcp(request, 'launch', true);
    const original = drafts.get(request)!;
    original.page = { drafts: [], index: 0 };
    expect(original.mcpVisible).toBe(true);
    drafts.bindMcp(request, 'launch', false);
    drafts.bindMcp(request, 'launch', true);
    expect(drafts.get(request)).not.toBe(original);
    expect(drafts.get(request)?.page).toEqual(original.page);
    const firstTab = drafts.get(request)!;
    drafts.bindMcp(request, 'launch', true, true);
    expect(drafts.get(request)).not.toBe(firstTab);
    expect(drafts.get(request)?.mcpVisible).toBe(true);
    expect(drafts.get(request)?.page).toEqual(original.page);
    drafts.bindMcp(request, 'another', true);
    expect(drafts.get(request)?.mcpVisible).toBe(false);
    drafts.conflict(request);
    expect(drafts.currentLaunch(request, 'launch')).toBe(false);
    expect(drafts.get(request)).toBeUndefined();
  });
});
