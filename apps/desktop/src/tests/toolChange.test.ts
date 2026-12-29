import { describe, expect, it } from 'vitest';
import type { SessionReview } from '../contract';
import { currentToolChange, matchesTimelineFile, timelineTargets, resolveToolChange, toolChangeOpener, toolChangeTarget, type ToolChangeTarget } from '../lib/toolChange';
import type { ToolStepView } from '../lib/ledger';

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

it('binds an opener to one live step even if replacement calls repeat the same IDs and patch', () => {
  const step: ToolStepView = {
    ...tool, messageId: 'message', callId: 'call', resultId: 'result', argumentsText: '', progress: '',
    images: [], durationMs: 2, startedAt: 1, finishedAt: 3, seq: 1,
  };
  const link = { ...target, opener: toolChangeOpener(step) };
  expect(toolChangeOpener(step)).toBe(link.opener);
  expect(toolChangeOpener({ ...step }).key).not.toBe(link.opener.key);
  expect(currentToolChange([{ tools: [step] }], link)).toBe(true);
  expect(currentToolChange([{ tools: [{ ...step }] }], link)).toBe(false);
  expect(currentToolChange([{ tools: [step] }, { tools: [{ ...step }] }], link)).toBe(false);
  expect(currentToolChange([{ tools: [step] }], target)).toBe(false);
});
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

describe('source links from recorded native diffs', () => {
  const incoming = (label: string, next = label) => '--- ' + label + '\n+++ ' + next + '\n' + hunk;
  const file = { kind: 'file', path, line: 9 } as const;

  it('uses a single literal current path for both buttons, including absolute checkout labels', () => {
    for (const [root, diff] of [
      [workspace, patch],
      [workspace, incoming('a/D:/My Repo/' + path, 'b/D:/My Repo/' + path)],
      [workspace, incoming('d:\\My Repo\\src\\β file.rs')],
      ['/work/project', incoming('/work/project/' + path)],
      ['/work/project', incoming('a//work/project/' + path, 'b//work/project/' + path)],
    ]) {
      for (const name of ['edit', 'write', 'multiedit', 'apply_patch', 'patch']) {
        const step = { ...tool, name, diff: diff.replaceAll('\n', '\r\n'), arguments: { path: '/different/report' } };
        expect(timelineTargets(step, root)).toEqual({ file, change: name === 'write' ? null : target });
        expect(matchesTimelineFile(step, root, file)).toBe(true);
        for (const wrong of [{ ...file, line: 8 }, { ...file, endLine: 12 }, { ...file, heading: 'X' },
          { ...file, path: 'relative.rs' }]) expect(matchesTimelineFile(step, root, wrong)).toBe(false);
      }
    }
  });

  it('does not use raw arguments to repair deleted, ambiguous, unsafe or incomplete live changes', () => {
    const changes = [
      '', patch.slice(0, -11), patch + 'garbage\n', patch + patch,
      patch.replace(' +8,2', ' +8,3'), header, header + '@@ -1 +1 @@\n context\n',
      incoming('a/src/old.rs', 'b/src/new.rs'), incoming('old.rs', 'new.rs'),
      incoming('https://example.test/source'), incoming('file:///work/project/src/a.rs'),
      incoming('a//work/project-other/src/x', 'b//work/project-other/src/x'),
      incoming('a//work/project/../x', 'b//work/project/../x'),
      incoming('a//work/project/./x', 'b//work/project/./x'),
      incoming('a/x\t2026-01-01', 'b/x\t2026-01-01'), incoming('a/src\\x', 'b/src\\x'),
      incoming('a/src/\u202ex', 'b/src/\u202ex'), incoming('a/src/../x', 'b/src/../x'),
      incoming('a/C:/Users/x', 'b/C:/Users/x'), incoming('//server/share/path'),
      incoming('/work/Project/src/a.rs'), incoming('a/src/aux.rs', 'b/src/aux.rs'),
      header + '@@ -1,0 +1,1 @@\n+' + 'x'.repeat(1_048_576),
    ];
    for (const diff of changes) {
      expect(timelineTargets({ ...tool, arguments: { path: 'trusted.rs' }, diff }, '/work/project'), diff.slice(0, 100)).toEqual({});
    }
    for (const bad of [{ truncated: true }, { name: 'bash' }, { isError: true }, { name: 'read' },
      { status: 'running' as const }, { diff: incoming('D:/My Repository/x') }, { diff: incoming('C:/My Repo/x') }]) {
      expect(timelineTargets({ ...tool, ...bad }, workspace)).toEqual({});
    }
    const deleted = '--- a/' + path + '\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n';
    expect(timelineTargets({ ...tool, diff: deleted }, workspace)).toEqual({
      file: null, change: { kind: 'change', side: 'old', path, text: 'gone', line: 1 },
    });
  });

  it('preserves empty creation, CRLF, no-newline markers, and exact per-file choices in multi-file patches', () => {
    const added = '--- /dev/null\n+++ b/new.rs\n';
    expect(timelineTargets({ ...tool, name: 'write', diff: added }, workspace).file).toEqual({ kind: 'file', path: 'new.rs' });
    const diff = patch + '\n' + added + '@@ -0,0 +1 @@\n+new\n\\ No newline at end of file\n';
    expect(timelineTargets({ ...tool, diff }, workspace)).toEqual({});
    const step = { ...tool, name: 'apply_patch', diff };
    const actions = timelineTargets(step, workspace);
    expect(actions.file).toBeUndefined();
    expect(actions.choices?.map((row) => row.file)).toEqual([file, { kind: 'file', path: 'new.rs', line: 1 }]);
    expect(matchesTimelineFile(step, workspace, file)).toBe(true);
    expect(matchesTimelineFile(step, workspace, { ...file, path: 'new.rs' })).toBe(false);
    expect(timelineTargets({ ...step, diff: diff + 'unexpected suffix' }, workspace)).toEqual({});
  });

  it('keeps restored source hints separate from live diffs and refuses argument-only mutations', () => {
    for (const output of ['', 'directory entry', 'Read image successfully: sample.png', '--- Page 1 ---']) {
      expect(timelineTargets({ ...restored, name: 'read', output }, workspace)).toEqual({});
    }
    expect(timelineTargets({ ...restored, name: 'read', output: '3: sample' }, workspace).file)
      .toEqual({ kind: 'file', path, line: 3 });
    expect(timelineTargets(restored, workspace).file).toEqual({ kind: 'file', path });
    expect(timelineTargets({ ...restored, output: 'Edited another.rs (1 replacement)' }, workspace)).toEqual({});
    expect(timelineTargets({ ...restored, name: 'write' }, workspace)).toEqual({});
    expect(timelineTargets({ ...restored, name: 'write', output: 'Wrote ' + path + ' (4 bytes)' }, workspace).file)
      .toEqual({ kind: 'file', path });
    const imported = { ...restored, name: 'apply_patch', arguments: { patch }, output: 'Applied patch to 1 file' };
    expect(timelineTargets(imported, workspace).file).toBeFalsy();
  });
});
