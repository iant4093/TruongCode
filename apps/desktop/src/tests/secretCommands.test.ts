import { describe, expect, it } from 'vitest';
import { buildDesktopCommands } from '../lib/composer';
import { loadDrafts, loadPromptHistory, recordPrompt, saveDrafts, savePromptHistory } from '../lib/drafts';
import { enqueuePrompt, loadQueueStore, saveQueueStore, updateQueuedPrompt } from '../lib/followups';
import { isPrivatePrefix, isSetupCommand, setupCommand } from '../lib/secretCommands';
import { loadWorkspaceDrafts, saveWorkspaceDrafts } from '../lib/workspaceDrafts';

describe('local credential commands', () => {
  it('exposes at most one validated name and keeps neighboring commands distinct', () => {
    expect(setupCommand('/secret')).toMatchObject({ action: 'secret', name: '', bare: true });
    expect(setupCommand('  /Secret deploy_token')).toMatchObject({ name: 'DEPLOY_TOKEN', bare: false });
    expect(setupCommand('/secret PATH')?.name).toBe('');
    for (const raw of [
      '/secret DEPLOY_TOKEN extra-private', '/secret DEPLOY_TOKEN=extra-private',
      '/secret DEPLOY_TOKEN\nextra-private', '/sEcReT\textra-private', '/secret=extra-private',
      '/CONNECT extra-private', '\n/connect\nextra-private',
    ]) {
      const command = setupCommand(raw);
      expect(command).toMatchObject({ bare: false });
      expect(JSON.stringify(command)).not.toContain('extra-private');
      expect(setupCommand(command!.input)).toMatchObject({ action: command!.action, bare: false });
    }
    for (const text of ['/secrets', '/secret-helper', '/connect:server', 'Explain /secret NAME']) {
      expect(isSetupCommand(text)).toBe(false);
    }
  });

  it('allows shadowing templates to stay discoverable without requesting inline values', () => {
    const commands = buildDesktopCommands({
      files: [], skills: [], mcp_prompts: [],
      commands: [{ name: 'secret', template: 'Existing template', builtin: false, description: 'Local', hint: '$1' }],
    });
    expect(commands.filter((entry) => entry.name === 'secret')).toEqual([
      expect.objectContaining({ template: 'Existing template', builtin: false, hint: expect.stringContaining('no inline') }),
    ]);
  });

  it('keeps invisible separators and partial private commands local', () => {
    for (const separator of ['\x00', '\x1f', '\u00ad', '\u200b', '\u2065', '\u2066', '\u{1d173}', '\u{e007f}']) {
      for (const name of ['/sec', '/CONN', '/bt', '/goa']) {
        expect(isPrivatePrefix(separator + name)).toBe(true);
      }
      for (const name of ['/secret', '/connect']) {
        const raw = separator + name + separator + 'extra-private';
        const command = setupCommand(raw);
        expect(command).toMatchObject({ action: name.slice(1), bare: false, input: name + ' ' });
        expect(isSetupCommand(raw)).toBe(true);
        expect(isSetupCommand(separator + name + 'ed note')).toBe(false);
      }
    }
  });

  it.each([
    '/secret API_TOKEN private-value', ' /connect private-value',
    '\u2066/SECRET\u200bprivate-value', '\u00ad/connect=private-value',
    '\x01/secret DEPLOY_TOKEN\u{e007f}private-value', '\u2065/CONNECT\tprivate-value',
  ])(
    'filters %s in drafts, queue edits, persisted queues, pending drafts and history',
    (raw) => {
      const data = new Map<string, string>();
      const storage = {
        getItem: (key: string) => data.get(key) ?? null,
        setItem: (key: string, value: string) => { data.set(key, value); },
        removeItem: (key: string) => { data.delete(key); },
      };
      const good = { id: 'q1', createdAt: 3, text: 'ordinary prompt' };
      const queue = [good, { ...good, id: 'q2', text: raw }];
      const safe = { new: [good] };
      expect(enqueuePrompt({}, null, raw)).toMatchObject({ ok: false, reason: 'local-command' });
      expect(updateQueuedPrompt(safe, null, 'q1', raw)).toMatchObject({ ok: false, store: safe });
      expect(recordPrompt(['ordinary prompt'], raw)).toEqual(['ordinary prompt']);
      expect(saveDrafts({ new: raw, 'session:1': raw, 'session:2': 'safe' }, storage)).toBe(true);
      expect(savePromptHistory(['ordinary prompt', raw], storage)).toBe(true);
      expect(saveQueueStore({ new: queue }, storage)).toBe(true);
      expect(saveWorkspaceDrafts({
        entries: [{ workspace: '/a', text: raw, queue }], unassigned: { text: raw, queue },
      }, storage)).toBe(true);
      expect([...data.values()].join('')).not.toContain('private-value');
      expect(loadDrafts(storage)).toEqual({ 'session:2': 'safe' });
      expect(loadPromptHistory(storage)).toEqual(['ordinary prompt']);
      expect(loadQueueStore(storage)).toEqual(safe);
      expect(loadWorkspaceDrafts(storage)).toEqual({
        entries: [{ workspace: '/a', queue: [good] }], unassigned: { queue: [good] },
      });
    },
  );
});
