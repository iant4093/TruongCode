import { describe, expect, it } from 'vitest';
import type { SessionReview } from '../contract';
import { resolveToolChange, toolChangeTarget, type ToolChangeTarget } from '../lib/toolChange';

const path = 'src/β file.rs';
const workspace = 'D:\\My Repo';
const sessionId = 'chat';
const header = '--- a/' + path + '\n+++ b/' + path + '\n';
const hunk = '@@ -8,2 +8,2 @@\n context\n-old\n+  after\n';
const patch = header + hunk;
const tool = {
  name: 'edit', arguments: { path: 'relative.rs' }, status: 'completed' as const,
  isError: false, truncated: false, diff: patch, output: 'Edited ' + path + ' (1 replacement)',
};
const restored = {
  ...tool, diff: null,
  arguments: { path: 'D:\\My Repo\\src\\β file.rs', oldString: 'context\nold\n', newString: 'context\n  after\n' },
};
const target: ToolChangeTarget = { kind: 'change', path, side: 'new', line: 9, text: '  after' };
const request = { sessionId, workspace, target };
function review(diff = patch): SessionReview {
  return {
    session_id: sessionId, source: 'session', baseline: { snapshot_id: 'before', created_at: 1, snapshots: 1 },
    files: [{ path, status: 'modified', additions: 1, deletions: 1, diff, binary: false, truncated: false }],
    totals: { files: 1, additions: 1, deletions: 1, truncated: false },
  };
}

describe('completed edit destinations', () => {
  it('uses the native path and added line for live edits, multi-edits and patches', () => {
    for (const name of ['edit', 'multiedit', 'apply_patch', 'patch']) {
      expect(toolChangeTarget({ ...tool, name, diff: patch.replaceAll('\n', '\r\n') }, workspace)).toEqual(target);
    }
    const git = 'diff --git a/' + path + ' b/' + path + '\nindex 123..456\n' +
      header.replaceAll('\n', '\t\n') + hunk;
    expect(resolveToolChange(review(git), request)).toBe('new:9');
  });

  it.each([
    ['--- /dev/null\n+++ b/' + path + '\n@@ -0,0 +1,2 @@\n+\n+created\n', 'new', 2, 'created'],
    ['--- a/' + path + '\n+++ /dev/null\n@@ -1 +0,0 @@\n-deleted\n', 'old', 1, 'deleted'],
    [header + '@@ -3,2 +3 @@\n stays\n-removed\n', 'old', 4, 'removed'],
  ] as const)('locates created and removed lines in %s', (diff, side, line, text) => {
    const destination = toolChangeTarget({ ...tool, name: 'apply_patch', diff }, workspace);
    expect(destination).toEqual({ kind: 'change', path, side, line, text });
    expect(resolveToolChange(review(diff), { ...request, target: destination! })).toBe(side + ':' + line);
  });

  it('does not invent anchors for failed, running, unsupported or truncated steps', () => {
    for (const value of [
      { status: 'running' as const }, { status: 'error' as const }, { isError: true },
      { truncated: true }, { name: 'read' }, { name: 'write' }, { name: 'bash' },
    ]) expect(toolChangeTarget({ ...tool, ...value }, workspace)).toBeNull();
  });

  it('refuses ambiguous paths, unsafe headers, partial hunks and invalid line coordinates', () => {
    for (const diff of [
      '', header, hunk, patch + patch, patch + patch.replaceAll(path, 'b'), patch.replace(path, 'other'),
      ...['../escape', 'C:/Repo/else', 'nul.txt', 'z\u202e', 'name\tmore', 'file ', 'z\\b'].map((value) =>
        patch.replaceAll(path, value)),
      patch.replace('  after', '   '), patch.replace('8,2', '0,2'), patch.replace('+8,2', '+4294967295,2'),
      patch.replace('-8,2', '-8,4'), patch + hunk, patch + '\0', patch + 'x'.repeat(1_048_576),
    ]) expect(toolChangeTarget({ ...restored, diff }, workspace)).toBeNull();
  });

  it('refuses stale, mismatched, ambiguous, binary and truncated review data', () => {
    const file = review().files[0];
    for (const result of [
      review(patch.replace('+8,2', '+9,2')), review(patch.replace('  after', 'after')),
      review(patch.replaceAll(path, 'another')), review(header + '@@ -9 +9 @@\n   after\n'),
      review(header + '@@ -9 +9 @@\n-  after\n+other\n'),
      { ...review(), session_id: 'other' }, { ...review(), source: 'branch' as const },
      { ...review(), files: [] }, { ...review(), files: [file, file] },
      ...[{ binary: true }, { truncated: true }, { old_path: 'another' }, { path: 'another' }]
        .map((override) => ({ ...review(), files: [{ ...file, ...override }] })),
    ]) expect(resolveToolChange(result, request)).toBeNull();
  });

  it('requires a unique complete replacement and confirmed native path for a restored call', () => {
    const change = toolChangeTarget(restored, workspace);
    expect(change).toEqual({ ...target, line: null, replacement: ['-old', '+  after'] });
    const recovered = { ...request, target: change! };
    expect(resolveToolChange(review(), recovered)).toBe('new:9');
    expect(resolveToolChange(review(patch.replace('-old', '-another')), recovered)).toBeNull();
    expect(resolveToolChange(review(patch + hunk.replaceAll('8,2', '16,2')), recovered)).toBeNull();
    expect(resolveToolChange(review(patch.replace('  after', '  after and more')), recovered)).toBeNull();
    for (const variant of [
      { output: '' }, { output: tool.output.replace(path, 'other') },
      { output: tool.output.replace('1 replacement', '2 replacements') },
      { arguments: { ...restored.arguments, oldString: 'x'.repeat(32_769) } },
      { arguments: { ...restored.arguments, path: '../other' } },
      { arguments: { ...restored.arguments, oldString: restored.arguments.newString } },
    ]) expect(toolChangeTarget({ ...restored, ...variant }, workspace)).toBeNull();
  });
});
