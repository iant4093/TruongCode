import { describe, expect, it } from 'vitest';
import type { ReviewFile, SessionReview } from '../contract';
import { resolveToolChange, toolChangeTarget, toolPatchChanges } from '../lib/toolChange';

const workspace = 'C:\\project';
const oldFile = '--- a/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n';
const newFile = '--- /dev/null\n+++ b/new.rs\n@@ -0,0 +1 @@\n+created\n';
const modified = '--- a/code.rs\n+++ b/code.rs\n@@ -9,2 +9,2 @@\n unchanged\n-previous\n+current\n';
const context = [
  '*** Begin Patch', '*** Update File: code.rs', '@@', ' unchanged', '-previous', '+current',
  '*** End of File', '*** Add File: new.rs', '+created', '*** End Patch',
].join('\n');
const step = {
  name: 'apply_patch', status: 'completed' as const, arguments: {}, truncated: false, isError: false,
  output: 'Applied patch to 3 files', diff: oldFile + '\n' + modified + '\n' + newFile,
};
const restored = {
  ...step, arguments: { patchText: context }, diff: null, output: 'Applied patch to 2 files',
};
function file(path: string, status: ReviewFile['status'], diff: string): ReviewFile {
  return { path, status, diff, additions: 1, deletions: 1, binary: false, truncated: false };
}
function review(): SessionReview {
  return {
    session_id: 'chat', baseline: null, totals: { files: 3, additions: 2, deletions: 2, truncated: false },
    files: [file('code.rs', 'modified', modified), file('new.rs', 'added', newFile), file('gone.rs', 'deleted', oldFile)],
  };
}

describe('multi-file patch review', () => {
  it('offers every native changed path, and only existing sources, instead of choosing the first', () => {
    const entries = toolPatchChanges(step, workspace)!;
    expect(entries.map((entry) => [entry.target.path, entry.target.side, entry.target.line])).toEqual([
      ['gone.rs', 'old', 1], ['code.rs', 'new', 10], ['new.rs', 'new', 1],
    ]);
    expect(entries.map((entry) => entry.file)).toEqual([
      null, { kind: 'file', path: 'code.rs', line: 10 }, { kind: 'file', path: 'new.rs', line: 1 },
    ]);
    expect(entries.map(({ target }) => resolveToolChange(review(), { target, workspace, sessionId: 'chat' })))
      .toEqual(['old:1', 'new:10', 'new:1']);
    expect(toolChangeTarget(step, workspace)).toBeNull();
  });

  it('rejects duplicate paths across platforms, moves, incomplete native data and oversized payloads', () => {
    for (const diff of [
      step.diff + modified, step.diff + modified.replaceAll('code.rs', 'Code.rs'),
      step.diff.replace('a/code.rs', 'a/old.rs'), step.diff.replace('b/new.rs', 'b/../unsafe.rs'),
      step.diff.replace('+9,2', '+9,8'), step.diff.slice(0, -9), step.diff + 'x'.repeat(1_048_576),
    ]) expect(toolPatchChanges({ ...restored, diff }, workspace)).toEqual([]);
    const paths = Array.from({ length: 201 }, (_, i) => newFile.replace('new.rs', 'path' + i));
    expect(toolPatchChanges({ ...step, diff: paths.slice(0, 200).join('') }, workspace)).toHaveLength(200);
    expect(toolPatchChanges({ ...step, diff: paths.join('') }, workspace)).toEqual([]);
  });

  it.each([context, context.replaceAll('\n', '\r\n'), modified + newFile])(
    'requires a unique verified replacement for each restored patch entry', (patch) => {
      const entries = toolPatchChanges({ ...restored, arguments: { patch } }, workspace)!;
      expect(entries.map(({ target }) => target.path)).toEqual(['code.rs', 'new.rs']);
      expect(entries.map(({ file }) => file)).toEqual([null, null]);
      const request = { target: entries[0].target, workspace, sessionId: 'chat' };
      expect(resolveToolChange(review(), request)).toBe('new:10');
      expect(resolveToolChange(review(), { ...request, target: entries[1].target })).toBe('new:1');
      const changed = review();
      changed.files[0].diff = modified.replace('-previous', '-something else');
      expect(resolveToolChange(changed, request)).toBeNull();
      const duplicate = review();
      duplicate.files.push(file('nested/code.rs', 'modified', modified.replaceAll('code.rs', 'nested/code.rs')));
      expect(resolveToolChange(duplicate, request)).toBeNull();
      const clipped = review();
      clipped.totals.truncated = true;
      expect(resolveToolChange(clipped, request)).toBeNull();
      const moved = review();
      moved.files[0].old_path = 'old.rs';
      expect(resolveToolChange(moved, request)).toBeNull();
    },
  );

  it('handles a restored deletion with exact unified evidence and never fabricates a removed row', () => {
    const patch = { ...restored, output: 'Applied patch to 1 file', arguments: { patch: oldFile } };
    const target = toolChangeTarget(patch, workspace)!;
    expect(target).toMatchObject({ path: 'gone.rs', side: 'old', line: 1 });
    expect(resolveToolChange(review(), { target, workspace, sessionId: 'chat' })).toBe('old:1');
    const removed = '*** Begin Patch\n*** Delete File: gone.rs\n*** End Patch';
    expect(toolPatchChanges({ ...patch, arguments: { patch: removed } }, workspace)).toEqual([]);
  });

  it('disallows modified output, unconfirmed paths, conflicting inputs, ambiguous bodies and incomplete tools', () => {
    for (const output of [
      '', 'Applied patch to 1 file', 'Applied patch to 2 files\nEdited other.rs',
      'Applied patch to 2 files\nFormatted 2 files with rustfmt.', 'Applied patch to 2 files ',
    ]) expect(toolPatchChanges({ ...restored, output }, workspace)).toEqual([]);
    for (const patchText of [
      context.replace('code.rs', 'C:/project/code.rs'), context.replace('code.rs', '/work/code.rs'),
      context.replace('code.rs', '../code.rs'), context.replace('code.rs', 'NUL.txt'),
      context.replace('code.rs', 'code.rs\n*** Move to: moved.rs'), context.replace('new.rs', 'Code.rs'),
      context.replace('new.rs', 'new.rs '), context.replace('new.rs', 'unsafe\u202e'),
      context.replace('@@', 'bad'), context.replace('+current', '+current\n@@\n-old\n+new'),
      context.replace('+created', '-unexpected'), context.replace('*** End Patch', ''), context + '\nextra',
      modified.replaceAll('code.rs', 'C:/project/code.rs') + newFile,
      modified + '+unexpected\n' + newFile, modified + newFile + 'trailing text',
    ]) expect(toolPatchChanges({ ...restored, arguments: { patchText } }, workspace)).toEqual([]);
    for (const override of [
      { status: 'running' as const }, { isError: true }, { truncated: true }, { diff: '' },
      { arguments: { patch: context, patchText: context } },
    ]) expect(toolPatchChanges({ ...restored, ...override }, workspace)).toEqual([]);
    expect(toolPatchChanges(step, '')).toEqual([]);
  });
});
