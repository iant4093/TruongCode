import { expect, it } from 'vitest';
import type { ComposerCommand, ComposerMcpPrompt } from '../contract';
import { reviewedChoiceIndex, type PopupItem } from '../lib/composerChoice';
import { session } from './fixtures';

const command = (overrides: Partial<ComposerCommand> = {}): PopupItem => ({
  kind: 'command',
  command: { name: 'review', description: 'Review', hint: null, builtin: false, template: 'First', ...overrides },
});

it('follows one exact command and rejects ambiguous names and changed execution routes', () => {
  const prior = command();
  expect(reviewedChoiceIndex([command({ name: 'other' }), command()], prior)).toBe(1);
  expect(reviewedChoiceIndex([command(), command()], prior)).toBe(-1);
  expect(reviewedChoiceIndex([command(), command({ name: 'Review' })], prior)).toBe(-1);
  for (const change of [
    { name: 'Review' }, { description: 'Changed' }, { template: 'Second' }, { hint: '<args>' },
    { agent: 'helper' }, { model: 'different' }, { subtask: true }, { builtin: true, template: null },
  ]) expect(reviewedChoiceIndex([command(change)], prior)).toBe(-1);
});

it('binds MCP choices to the exact connection and ordered prompt arguments', () => {
  const mcp: ComposerMcpPrompt = {
    connection: 'first', server: 'm', name: 'review', command: 'm:review', title: 'Review',
    description: 'Prompt', hint: null, arguments: ['a', 'b'].map(name => ({ name, description: null, required: true })),
  };
  const prompt = (overrides: Partial<ComposerMcpPrompt> = {}) =>
    command({ template: null, name: mcp.command, mcp: { ...mcp, ...overrides } });
  expect(reviewedChoiceIndex([prompt({ arguments: mcp.arguments.map(row => ({ ...row })) })], prompt())).toBe(0);
  for (const change of [
    { connection: 'second' }, { server: 'other' }, { name: 'new' }, { arguments: [] },
    { arguments: mcp.arguments.slice().reverse() },
    { arguments: mcp.arguments.map(row => ({ ...row, required: false })) },
  ]) expect(reviewedChoiceIndex([prompt(change)], prompt())).toBe(-1);
});

it('uses separate namespaces for exact paths, skills and agents even with separator characters', () => {
  const skill = { id: 'same', name: 'Identical', description: null, scope: 'project' as const, path: 'p' };
  const agent = { name: 'same', scope: 'project', description: 'Primary', mode: 'all', tools: 'All', model: null };
  const items: PopupItem[] = [
    { kind: 'file', path: 'same' }, { kind: 'directory', path: 'same' },
    { kind: 'skill', skill }, { kind: 'agent', agent }, { kind: 'file', path: 'same|f:other' },
  ];
  items.forEach((row, index) => expect(reviewedChoiceIndex(items, row)).toBe(index));
  expect(reviewedChoiceIndex(items, { kind: 'file', path: 'other' })).toBe(-1);
  for (const change of [{ scope: 'global' as const }, { path: 'alternate' }]) {
    expect(reviewedChoiceIndex(items, { kind: 'skill', skill: { ...skill, ...change } })).toBe(-1);
  }
  for (const change of [{ scope: 'global' }, { mode: 'primary' }, { model: 'other' }, { tools: 'Only read' }]) {
    expect(reviewedChoiceIndex(items, { kind: 'agent', agent: { ...agent, ...change } })).toBe(-1);
  }
});

it('keeps a session through normal activity and rejects replacements, moves and restaged files', () => {
  const current = { ...session(), workspace_path: 'C:/workspace' };
  const chat: PopupItem = { kind: 'session', session: current };
  const newer = { ...current, updated_at: current.updated_at + 1 };
  expect(reviewedChoiceIndex([{ kind: 'session', session: newer }], chat)).toBe(0);
  for (const change of [{ workspace_path: 'C:/other' }, { created_at: current.created_at + 1 }, { parent_id: 'child' }]) {
    expect(reviewedChoiceIndex([{ kind: 'session', session: { ...newer, ...change } }], chat)).toBe(-1);
  }
  const attachment = { id: 'x', name: 'x.pdf', media_type: 'application/pdf' as const, data: '', size: 0 };
  const choice = { label: 'x.pdf', position: 1, attachment };
  const staged: PopupItem = { kind: 'attachment', choice };
  expect(reviewedChoiceIndex([{ kind: 'attachment', choice: { ...choice, position: 2 } }], staged)).toBe(0);
  expect(reviewedChoiceIndex([{ kind: 'attachment', choice: { ...choice, attachment: { ...attachment } } }], staged)).toBe(-1);
  expect(reviewedChoiceIndex([{ kind: 'attachment', choice: { ...choice, label: 'x-2.pdf' } }], staged)).toBe(-1);
});
