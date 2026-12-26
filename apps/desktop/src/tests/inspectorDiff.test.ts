// @vitest-environment jsdom
import { expect, it } from 'vitest';
import { inspectorFileIndex, type InspectorDiffJump } from '../lib/inspectorDiff';
import type { ToolStepView } from '../lib/ledger';
import { recordedToolFiles } from '../lib/turnChanges';
import { MESSAGE_ID, MESSAGE_ID_2 } from './fixtures';

const workspace = '/work/project';
const patch = (file: string) => '--- a/' + file + '\n+++ b/' + file + '\n@@ -1 +1 @@\n-old\n+new\n';
const tool = (attributes: Partial<ToolStepView> = {}): ToolStepView => ({
  name: 'apply_patch', messageId: MESSAGE_ID, resultId: MESSAGE_ID_2, callId: 'edit', changeChecked: true,
  status: 'completed', isError: false, truncated: false, seq: 0, durationMs: null, startedAt: null, finishedAt: null,
  arguments: { path: 'wrong.rs' }, argumentsText: 'wrong.rs', images: [], output: 'done', progress: '',
  diff: patch('app.rs') + patch('src/文件 café.rs'), ...attributes,
});
function jump(step: ToolStepView, path: string): InspectorDiffJump {
  return {
    scope: 'work', token: Symbol(), anchor: new WeakRef(document.createElement('button')),
    edit: { tool: step, path, current: () => true, kind: 'modified', additions: 1, deletions: 1 },
  };
}

it('uses exact case, owner and spelling without falling back to arguments, an earlier file or stale bytes', () => {
  const step = tool();
  const data = recordedToolFiles(step, workspace)!;
  const choice = jump(step, 'src/文件 café.rs');
  expect(inspectorFileIndex(data, 'work', choice)).toBe(1);
  expect(inspectorFileIndex(data, 'work', jump(step, 'app.rs'))).toBe(0);
  for (const path of ['wrong.rs', 'APP.rs', 'src/文件 café.rs'.normalize('NFD'), 'missing.rs']) {
    expect(inspectorFileIndex(data, 'work', jump(step, path))).toBe(-1);
  }
  expect(inspectorFileIndex(data, 'elsewhere', choice)).toBe(-1);
  expect(inspectorFileIndex(data, 'work', jump({ ...step }, choice.edit.path))).toBe(-1);
  choice.edit.current = () => false;
  expect(inspectorFileIndex(data, 'work', choice)).toBe(-1);
  step.diff = patch('app.rs');
  expect(data.current()).toBe(false);
  expect(inspectorFileIndex(data, 'work', jump(step, 'app.rs'))).toBe(-1);
});

it('does not index ambiguous, protected, truncated or unverified sections', () => {
  for (const props of [
    { name: 'bash' }, { name: 'edit' }, { resultId: undefined }, { status: 'cancelled' as const },
    { truncated: true }, { changeChecked: undefined }, { diff: patch('d/a.rs') + patch('D/A.rs') },
    { diff: patch('.env') }, { diff: patch('../escaped.rs') }, { diff: patch('main.rs').trimEnd() },
    { diff: patch('app.rs') + 'Binary files differ\n' }, { diff: patch('app.rs') + patch('app.rs') },
  ]) expect(recordedToolFiles(tool(props), workspace)).toBeNull();
  expect(recordedToolFiles(tool(), '')).toBeNull();
});

it('accepts all 128 approved sections, including empty adds and deletes, with the same hard caps as the summary', () => {
  const diff = '--- /dev/null\n+++ b/added\n--- a/deleted\n+++ /dev/null\n' +
    Array.from({ length: 126 }, (_, i) => patch('folder/file ' + i)).join('');
  const step = tool({ diff });
  const data = recordedToolFiles(step, workspace)!;
  expect(data.paths.slice(0, 2)).toEqual(['added', 'deleted']);
  expect(inspectorFileIndex(data, 'work', jump(step, 'folder/file 125'))).toBe(127);
  expect(recordedToolFiles(tool({ diff: diff + patch('extra') }), workspace)).toBeNull();
  expect(recordedToolFiles(tool({ diff: patch('large').replace('+new', '+' + '字'.repeat(350_000)) }), workspace)).toBeNull();
});
