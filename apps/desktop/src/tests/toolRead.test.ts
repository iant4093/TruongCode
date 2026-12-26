import { expect, it } from 'vitest';
import type { ToolStepView } from '../lib/ledger';
import { timelineTargets } from '../lib/toolChange';
import { readRequestLabel } from '../lib/toolRead';

const workspace = '/work/repo';
const path = 'src/β file.rs';
const tool: ToolStepView = {
  callId: 'read-id', messageId: 'assistant', name: 'read', arguments: { path }, argumentsText: '',
  status: 'completed', progress: '', output: '73: example', diff: null, durationMs: null, isError: false,
  truncated: false, images: [], startedAt: null, finishedAt: 5, seq: 1,
};

function label(fields: Record<string, unknown>, change: Partial<ToolStepView> = {}, root = workspace) {
  const step = { ...tool, arguments: { path, ...fields }, ...change };
  const file = timelineTargets(step, root).file;
  return readRequestLabel(step, root, file)?.label;
}

it('labels the request rather than claiming the returned range or exposing an absolute root', () => {
  expect(label({ offset: 73, limit: 120 })).toBe(path + ' · offset 73 · limit 120');
  expect(label({ offset: -3 })).toBe(path + ' · offset -3');
  expect(label({ path: './' + path, limit: 1 })).toBe(path + ' · limit 1');
  expect(label({ path: workspace + '/' + path, offset: 900 }, { output: '[End of file. 42 lines]' }))
    .toBe(path + ' · offset 900');
  expect(label({ path: 'D:\\work\\src\\β file.rs', limit: 120 }, {}, 'D:\\work')).toBe(path + ' · limit 120');
  const long = label({ path: 'src/'.repeat(40) + 'main.rs', offset: -999999, limit: 999999 });
  expect(long).toHaveLength(84);
  expect(long).toMatch(/… · offset -999999 · limit 999999$/);
  const unicode = label({ path: 'src/𝄞  ' + '💾'.repeat(84), limit: 17 });
  expect(unicode).toContain('src/𝄞  ');
  expect(Array.from(unicode ?? '')).toHaveLength(84);
  expect(unicode).not.toMatch(/\p{Cs}/u);
});

it('rejects the whole range on malformed or unsupported requests', () => {
  for (const value of [undefined, 0, -0, null, '2', false, {}, [], 2.4, 1000000, NaN, Infinity, -Infinity]) {
    expect(label({ limit: 4, offset: value })).toBeUndefined();
    expect(label({ offset: -5, limit: value })).toBeUndefined();
  }
  expect(label({})).toBeUndefined();
  expect(label({ limit: -1 })).toBeUndefined();
  expect(label({ offset: -1000000 })).toBeUndefined();
  for (const extra of [{ pages: '1' }, { page_char: 20 }, { native_pdf: true }, { command: 'test' }, { file_path: path }]) {
    expect(label({ offset: 7, ...extra })).toBeUndefined();
  }
});

it('requires a visible text source and a paired completed read', () => {
  for (const path of ['.env', 'src/SECRET.rs', 'work/../outside', '/work/repository/file.rs',
    'src/file.pem', 'src/aux.txt', 'src/file\u202e.md', 'file://host/path', 'src\\file.rs']) {
    expect(label({ path, offset: 7 })).toBeUndefined();
  }
  for (const output of ['', 'folder/', '--- Page 1 ---', 'Read image successfully: image.png']) {
    expect(label({ limit: 3 }, { output })).toBeUndefined();
  }
  for (const state of [
    { status: 'running' }, { status: 'error' }, { status: 'unknown' }, { status: 'cancelled' },
    { isError: true }, { truncated: true }, { changeChecked: true }, { messageId: null }, { callId: '' },
    { name: 'edit' }, { name: 'Read' }, { diff: 'diff' },
    { images: [{ media_type: 'image/png', data: 'AAAA', name: 'x.png' }] },
  ] as Partial<ToolStepView>[]) expect(label({ limit: 10 }, state)).toBeUndefined();
  expect(readRequestLabel(tool, workspace)).toBeUndefined();
  expect(readRequestLabel({ ...tool, arguments: { path, offset: 4 } }, workspace,
    { kind: 'file', path: 'elsewhere.rs', line: 4 })).toBeUndefined();
});
