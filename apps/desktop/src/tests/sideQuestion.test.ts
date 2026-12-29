import { describe, expect, it } from 'vitest';
import type { AsidePreview } from '../contract';
import { AttachmentHistory } from '../lib/attachmentHistory';
import { chatPromptError } from '../lib/chatWindow';
import { buildDesktopCommands, desktopAction, filterCommandPopup } from '../lib/composer';
import { parseDrafts, parsePromptHistory, recordPrompt, setDraftEntry } from '../lib/drafts';
import { enqueuePrompt, parseQueueStore } from '../lib/followups';
import { isPrivateCommand, isPrivatePrefix, setupCommand, sideCommand } from '../lib/secretCommands';
import {
  asideFailure, asideTarget, questionError, reviewRates, safeAsideAnswer, sameAsideTarget, validAsidePreview,
} from '../lib/sideQuestion';
import { stateFromSnapshot } from '../lib/workbench';
import { patchDraft } from '../lib/workspaceDrafts';
import { model, session, SESSION_ID_2, snapshot } from './fixtures';

const board = stateFromSnapshot(snapshot());
const target = asideTarget(board)!;
const question = 'first\nnext "part"';
const head = 'Side question: ' + JSON.stringify(question);
const plain: AsidePreview = {
  review_id: '00000000-1111-4444-a000-111111111111',
  session_id: session().id, model: model().id, provider: model().provider,
  input_cost_per_mtok: 3, output_cost_per_mtok: 15, output_limit: 1024,
  body: head, excerpts: 0,
};
const prefix = head + '\n\nVisible chat excerpts, oldest first:\n';
const context = { ...plain, excerpts: 2, body: prefix + 'user: "a\\nb"\nassistant: "ok"' };

describe('side question ownership and exact review', () => {
  it('requires a unique model route and a current, top-level chat even during an active turn', () => {
    expect(target).toMatchObject({
      chat: { session_id: session().id, agent: 'build', workspace: '/work/demo', model: model().id },
      created_at: session().created_at, base_model: session().model_id,
      provider: model().provider, mode: 'build',
    });
    expect(asideTarget({ ...board, busy: true })).toEqual(target);
    expect(asideTarget({ ...board, activeSession: null })).toBeNull();
    expect(asideTarget({ ...board, activeSessionId: SESSION_ID_2 })).toBeNull();
    expect(asideTarget({ ...board, activeSession: session({ parent_id: SESSION_ID_2 }) })).toBeNull();
    expect(asideTarget({ ...board, models: [model(), model({ provider: 'other' })] })).toBeNull();
    expect(sameAsideTarget(target, target)).toBe(true);
    expect(sameAsideTarget(target, null)).toBe(false);
    for (const changed of [
      { provider: 'other' }, { created_at: 1 }, { base_model: 'different' }, { mode: 'plan' as const },
      ...['session_id', 'workspace', 'agent', 'model'].map((name) => ({ chat: { ...target.chat, [name]: 'different' } })),
    ]) {
      expect(sameAsideTarget(target, { ...target, ...changed })).toBe(false);
    }
  });

  it('requires the reviewed question and exact, opted-in user and assistant excerpts', () => {
    expect(validAsidePreview(plain, target, question, false)).toBe(true);
    expect(validAsidePreview(plain, target, question, true)).toBe(true);
    expect(validAsidePreview(context, target, question, true)).toBe(true);
    expect(validAsidePreview(context, target, question, false)).toBe(false);
    expect(validAsidePreview(plain, target, question + ' ', false)).toBe(false);
    for (const changed of [
      { excerpts: 0 }, { excerpts: 1 }, { excerpts: 7 }, { session_id: SESSION_ID_2 },
      { review_id: 'oops' }, { provider: 'other' }, { model: 'other' }, { output_limit: 1025 },
      { input_cost_per_mtok: NaN }, { output_cost_per_mtok: -1 },
      { body: context.body.replace('assistant:', 'tool:') },
      { body: context.body.replace('user:', 'system:') },
      { body: context.body.replace('ok', '\\u202e') },
      { body: context.body.replace('ok', '\\x') },
      { body: context.body.replace('ok', '界'.repeat(3000)) },
      { body: context.body + '\n' }, { body: context.body + ' hidden' },
    ]) {
      expect(validAsidePreview({ ...context, ...changed }, target, question, true)).toBe(false);
    }
  });

  it('distinguishes verified free and mixed rates from unknown, plan and legacy zeros', () => {
    const zero = { ...plain, input_cost_per_mtok: 0, output_cost_per_mtok: 0 };
    for (const charges of [
      zero, { ...zero, provider: 'openrouter' }, { ...zero, pricing_unknown: true },
      { ...zero, provider: 'opencode', pricing_unknown: false },
      { ...zero, provider: 'openrouter', pricing_unknown: true }, { ...plain, pricing_unknown: true },
    ]) {
      expect(reviewRates(charges)).toContain('plan limits may apply');
      expect(reviewRates(charges)).not.toMatch(/\$|free/i);
    }
    expect(reviewRates({ ...zero, provider: 'openrouter', pricing_unknown: false })).toContain('$0 input · $0 output');
    expect(reviewRates({ ...plain, input_cost_per_mtok: 0, pricing_unknown: false })).toContain('$0 input · $15 output');
    expect(reviewRates(plain)).toContain('$3 input · $15 output');
    for (const pricing_unknown of [null, 'false', 0]) {
      const malformed = { ...plain, pricing_unknown } as unknown as AsidePreview;
      expect(validAsidePreview(malformed, target, question, false)).toBe(false);
      expect(reviewRates(malformed)).not.toContain('$');
    }
  });

  it('bounds UTF-8, rejects invisible controls and hides unknown errors', () => {
    expect(questionError('🎛'.repeat(512))).toBeNull();
    expect(questionError('🎛'.repeat(513))).toContain('2 KiB');
    expect(safeAsideAnswer('🧪'.repeat(8192))).toBe(true);
    expect(safeAsideAnswer('🧪'.repeat(8193))).toBe(false);
    expect(safeAsideAnswer(' \n')).toBe(false);
    for (const c of ['\0', '\r', '\u200b', '\u202e', '\u2067', '\ufeff']) {
      expect(questionError('a' + c)).toBeTruthy();
      expect(safeAsideAnswer('a' + c)).toBe(false);
    }
    expect(asideFailure('unsafe payload', false)).not.toContain('unsafe');
    expect(asideFailure(new Error('unsafe payload'), true)).toContain('provider charge');
    expect(asideFailure('Side questions are blocked by the current permissions.', false)).toContain('blocked');
  });
});

describe('private side commands', () => {
  it('resolves /side as a private alias without matching longer commands or legacy templates', () => {
    expect(sideCommand(' \t/SiDe\nAsk this\nnext')).toBe('Ask this\nnext');
    expect(sideCommand('/side')).toBe('');
    expect(sideCommand('/sidecar')).toBeNull();
    expect(sideCommand('/side-test help')).toBeNull();
    expect(sideCommand('explain /side')).toBeNull();
    expect(desktopAction('/side question')).toBeNull();
    for (const prefix of ['/si', '/SiD', '/SIDE']) expect(isPrivatePrefix(prefix)).toBe(true);
    const commands = buildDesktopCommands({
      commands: ['sIdE', 'sidecar'].map(name => ({
        name, template: '$ARGUMENTS', description: 'shadow', builtin: false, hint: null,
      })),
      files: [], skills: [], mcp_prompts: [],
    });
    expect(commands.some(row => row.name.toLowerCase() === 'side')).toBe(false);
    expect(filterCommandPopup(commands, 'side')[0]).toMatchObject({ name: 'btw', builtin: true });
    expect(filterCommandPopup(commands, 'sidecar')[0]).toMatchObject({ name: 'sidecar', builtin: false });
  });

  it('keeps setup, slash templates and side questions distinct', () => {
    expect(sideCommand(' \t/Btw\nWhat\nnext?')).toBe('What\nnext?');
    expect(sideCommand('/btw')).toBe('');
    expect(sideCommand('/btw-help test')).toBeNull();
    expect(sideCommand('/connect')).toBeNull();
    expect(sideCommand('explain /btw')).toBeNull();
    expect(isPrivatePrefix('/BT')).toBe(true);
    expect(isPrivateCommand('/secret NAME')).toBe(true);
    expect(isPrivateCommand('/connect')).toBe(true);
    expect(desktopAction('/btw question')).toBeNull();
    const commands = buildDesktopCommands({
      commands: [{ name: 'bTw', template: '$ARGUMENTS', description: 'shadow', builtin: false, hint: null }],
      files: [], skills: [], mcp_prompts: [],
    });
    expect(commands.filter((item) => item.name.toLowerCase() === 'btw')).toEqual([
      expect.objectContaining({ name: 'btw', builtin: true, template: null }),
    ]);
  });

  it.each(['/side hidden', '/SiDe=hidden', '\u200b/side\thidden', '/side\u202ehidden', '/btw hidden', '/BtW=hidden', '\u200b/btw\thidden', '/btw\u202ehidden'])(
    'keeps %j out of secondary windows, restored drafts, queues, media and prompt history', (text) => {
      expect(setupCommand(text)).toBeNull();
      expect(isPrivateCommand(text)).toBe(true);
      expect(chatPromptError(text)).toContain('side questions');
      expect(enqueuePrompt({}, null, text)).toMatchObject({ ok: false, reason: 'local-command' });
      const item = { id: 'a', createdAt: 1, text };
      expect(parseQueueStore({ version: 1, queues: { new: [item] } })).toEqual({});
      expect(patchDraft({ entries: [] }, '/work', { text, queue: [item] })).toEqual({ entries: [] });
      expect(parseDrafts({ version: 1, drafts: { new: text } })).toEqual({});
      expect(setDraftEntry({ new: 'keep' }, 'new', text)).toEqual({ new: 'keep' });
      expect(parsePromptHistory({ version: 1, prompts: [text, 'keep'] })).toEqual(['keep']);
      expect(recordPrompt(['keep'], text)).toEqual(['keep']);
      const media = new AttachmentHistory();
      const files: [] = [];
      media.record({ text, files }, { text: 'normal', files }, 'native');
      expect(media.lastNative('normal', files)).toBeUndefined();
    },
  );
});

it('allows only the latest contiguous whole side exchanges before optional chat excerpts', () => {
  const history = [
    { question: 'old "query"', answer: 'prior reply' },
    { question: 'new\nquery', answer: 'last\nreply' },
  ];
  const rows = history.map((pair) => '\nuser: ' + JSON.stringify(pair.question) + '\nassistant: ' + JSON.stringify(pair.answer));
  const start = head + '\n\nPrevious side exchanges, oldest first:';
  const all = { ...plain, exchanges: 2, body: start + rows.join('') };
  const some = { ...plain, exchanges: 1, body: start + rows[1] };
  expect(validAsidePreview(all, target, question, false, history)).toBe(true);
  expect(validAsidePreview(some, target, question, false, history)).toBe(true);
  const both = { ...some, excerpts: 2, body: some.body + context.body.slice(head.length) };
  expect(validAsidePreview(both, target, question, true, history)).toBe(true);
  expect(validAsidePreview(both, target, question, false, history)).toBe(false);
  expect(validAsidePreview(all, target, question, true)).toBe(false);
  expect(validAsidePreview(plain, target, question, false, history)).toBe(false);
  for (const changed of [
    { exchanges: 0 }, { exchanges: 1 }, { exchanges: 3 }, { exchanges: 2.5 }, { exchanges: NaN },
    { body: start + rows[1] + rows[0] }, { body: start + rows[1] + rows[1] },
    { body: all.body + '\n' }, { body: all.body.replace('assistant:', 'tool:') },
    { body: all.body.replace('prior reply', 'foreign') }, { exchanges: 1, body: start + rows[0] },
  ]) {
    expect(validAsidePreview({ ...all, ...changed }, target, question, true, history)).toBe(false);
  }
});
