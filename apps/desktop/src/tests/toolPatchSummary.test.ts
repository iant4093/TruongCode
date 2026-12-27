import { expect, it } from 'vitest';
import { summarizeToolCall } from '../lib/format';
import type { ToolStepView } from '../lib/ledger';
import { patchCallSummary } from '../lib/toolPatchSummary';

const workspace = 'C:\\Work\\alpha';
const update = '--- a/src/code.rs\n+++ b/src/code.rs\n@@ -1 +1 @@\n--- a/fiction\n+++ b/fiction\n';
const addition = '--- /dev/null\n+++ b/docs/β file.md\n@@ -0,0 +1 @@\n+example\n';
const deletion = '--- a/unused.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-removed\n';
const context = [
  '*** Begin Patch', '*** Update File: src/code.rs', '@@', '--- a/fiction', '+++ b/fiction',
  '*** End of File', '*** Add File: docs/β file.md', '+example', '*** Delete File: unused.txt',
  '*** End Patch',
].join('\n');
const args = (patch: string) => summarizeToolCall('apply_patch', { patch });
const tool: ToolStepView = {
  name: 'apply_patch', messageId: 'owner', callId: 'edit', status: 'completed',
  arguments: { patchText: context }, argumentsText: '', images: [], diff: update + addition + deletion,
  output: 'Updated only unknown.rs', progress: '', isError: false, truncated: false,
  durationMs: null, startedAt: null, finishedAt: null, seq: 0,
};
const summary = (overrides: Partial<ToolStepView>) => patchCallSummary({ ...tool, ...overrides }, workspace)?.label;

it('reads complete operation headers, never an added line resembling a filename', () => {
  const literal = '*** Begin Patch\n*** Update File: main.rs\n@@\n-before\n+++ literal source text\n*** End Patch';
  for (const key of ['patch', 'patchText']) {
    expect(summarizeToolCall('apply_patch', { [key]: literal })).toBe('main.rs');
    expect(summarizeToolCall('apply_patch', { [key]: context.replaceAll('\n', '\r\n') })).toBe('src/code.rs +2 more');
    expect(summarizeToolCall('apply_patch', { [key]: update.trimEnd() })).toBe('src/code.rs');
  }
  expect(args(deletion)).toBe('unused.txt');
  expect(args(update + addition + deletion)).toBe('src/code.rs +2 more');
  expect(args('*** Begin Patch\n*** Delete File: a.rs\n*** End Patch')).toBe('a.rs');
  expect(args('*** Begin Patch\n*** Add File: new.rs\n+++ client code\n*** End Patch')).toBe('new.rs');
});

it('distinguishes update, creation and deletion in the approved diff from instructions or output', () => {
  expect(summary({})).toBe('src/code.rs +2 more · 1 added, 1 updated, 1 deleted');
  expect(summary({ diff: update })).toBe('Updated src/code.rs');
  expect(summary({ diff: addition })).toBe('Added docs/β file.md');
  expect(summary({ diff: deletion, resultId: 'result', changeChecked: true })).toBe('Deleted unused.txt');
  expect(summary({ diff: '--- /dev/null\n+++ b/new.txt\n' })).toBe('Added new.txt');
  expect(summary({ diff: '--- a/unused.txt\n+++ /dev/null\n' })).toBe('Deleted unused.txt');
  expect(summary({ diff: null, status: 'running' })).toBe('Requested · src/code.rs +2 more · 1 addition, 1 update, 1 deletion');
  expect(summary({ diff: null, status: 'error', isError: true, arguments: { patch: deletion } }))
    .toBe('Requested deletion · unused.txt');
  expect(summary({ diff: null, arguments: { patch: addition }, output: 'Applied patch to 1 file' }))
    .toBe('Requested addition · docs/β file.md');
});

it('withholds all paths for stale, withheld, malformed, incomplete and ambiguous patches', () => {
  expect(patchCallSummary(tool)?.label).toBe('patch');
  for (const change of [
    { messageId: null }, { callId: '' }, { changeChecked: true }, { changeChecked: true, diff: null, resultId: 'result' },
    { status: 'unknown' }, { status: 'cancelled', isError: true }, { status: 'error', isError: true },
    { status: 'running' }, { truncated: true }, { isError: true }, { diff: '' }, { diff: update.trimEnd() },
    { diff: update + 'partial\n' }, { diff: update + update.replaceAll('code', 'Code') },
    { diff: update.replace('+1 @@', '+2 @@') }, { diff: update + deletion.replace('unused.txt', '.env') },
  ] as Partial<ToolStepView>[]) expect(summary(change)).toBe('patch');
  for (const path of ['../escape', '/outside', 'C:/outside', 'src/a\u202efile', 'secrets.txt', 'src/.env',
    'secret.pem', 'src/aux.log', 'src/MASK[redacted].rs', 'file://root/app', 'src/Code.rs']) {
    expect(args(context.replace('unused.txt', path))).toBe('patch');
  }
  for (const patch of [
    '+++ source text', update + 'unknown', deletion + deletion, addition + '\0',
    context.replace('@@', 'unprefixed'), context.replace('*** End of File', '@@'),
    context.replace('*** End Patch', '+invalid\n*** End Patch'), context + '\ntrailing',
    context.replace('*** End Patch', ''), context.replace('@@', '*** Move to: other.rs'),
    '*** Begin Patch\n*** Update File: path\n context\n*** End Patch',
    '*** Begin Patch\n*** Add File: path\n-not-an-addition\n*** End Patch',
  ]) expect(args(patch)).toBe('patch');
  for (const fields of [{ patch: addition, patchText: deletion }, { other: update }, { patch: 1 }, { patch: deletion, mode: true }]) {
    expect(summarizeToolCall('apply_patch', fields)).toBe('patch');
  }
  expect(summarizeToolCall('patch', { patch: context })).toBe('patch');
});

it('bounds operation counts, bytes, lines and labels without splitting supplementary characters', () => {
  const many = (n: number) => '*** Begin Patch\n' +
    Array.from({ length: n }, (_, i) => '*** Delete File: src/' + i + '.ts\n').join('') + '*** End Patch';
  expect(args(many(128))).toBe('src/0.ts +127 more');
  expect(args(many(129))).toBe('patch');
  expect(args(context.replace('example', 'x\n+x'.repeat(20_001)))).toBe('patch');
  expect(args(context.replace('example', '💾'.repeat(262_144)))).toBe('patch');
  const text = summary({ diff: (update + addition + deletion).replaceAll('code', '💾'.repeat(180)) })!;
  expect(Array.from(text)).toHaveLength(84);
  expect(text).toContain('… +2 more · 1 added, 1 updated, 1 deleted');
  expect(text).not.toMatch(/\p{Cs}/u);
});
