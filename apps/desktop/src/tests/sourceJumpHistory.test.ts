import { describe, expect, it, vi } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { FILE_TAB_LIMIT, type FileTabs } from '../lib/fileTabs';
import { SourceJumpHistory, sourceLocator } from '../lib/sourceJumpHistory';

const workspace = 'C:/Work';
const root = 'chat';
const a = 'src/first.ts';
const b = 'src/second.ts';
const c = 'src/third.ts';
const content = 'secret text\r\nα🕊z\r\n\r\nlast\r\n';
const ticket = 'eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee';
const file = (path: string, value = content): WorkspaceFileContent => ({
  name: path.split('/').at(-1)!, dir: 'src', extension: 'ts', language: 'TypeScript', path,
  content: value, size: new TextEncoder().encode(value).length, mtime_ms: 10, binary: false,
  truncated: false, copy_ticket: ticket, outline_ticket: ticket,
});
const tabs = (active: string): FileTabs => ({ workspace, root, active, paths: [a, b, c], closed: [] });
const files = tabs(a);
const other = tabs(b);

async function started() {
  const left = (await sourceLocator(workspace, file(a), true))!;
  const right = (await sourceLocator(workspace, file(b), false))!;
  const history = new SourceJumpHistory(workspace, root);
  expect(history.record(files, left, { line: 2, column: 4 })).toBe(true);
  expect(history.record(other, right, { line: 1, endLine: 3 })).toBe(true);
  return { history, left, right };
}

describe('source navigation history', () => {
  it('checks exact CRLF rows, columns in UTF-16 and complete ranges', async () => {
    const read = (await sourceLocator(workspace, file(a), false))!;
    expect(read({ line: 2, column: 4 })).toMatchObject({ line: 2, column: 4, path: a });
    expect(read({ line: 3 })).toMatchObject({ line: 3 });
    expect(read({ line: 2, endLine: 4 })).toMatchObject({ line: 2, endLine: 4 });
    for (const point of [
      { line: 0 }, { line: 5 }, { line: 3.1 }, { line: 2, column: 0 }, { line: 2, column: 3 },
      { line: 2, column: 5 }, { line: 3, column: 1 }, { line: 2, endLine: 1 }, { line: 2, endLine: 5 },
    ]) expect(read(point)).toBeNull();
  });

  it('rejects incomplete, untrusted and malformed reads, including hash fallback', async () => {
    for (const bad of [
      { truncated: true }, { binary: true }, { size: 4 }, { mtime_ms: 0 }, { name: 'changed.ts' },
      { dir: 'other' }, { content: '\0' }, { path: '../first.ts' }, { path: 'src/.env', name: '.env' },
      { extension: 'pdf' }, { ...file(a, 'x'.repeat(512 * 1024 + 1)) },
    ]) expect(await sourceLocator(workspace, { ...file(a), ...bad }, false)).toBeNull();
    const changed = file(a);
    const pending = sourceLocator(workspace, changed, false);
    changed.content = content.replace('last', 'next');
    expect(await pending).toBeNull();
    const digest = vi.spyOn(crypto.subtle, 'digest').mockRejectedValue(new Error());
    try {
      expect(await sourceLocator(workspace, file(a), false)).toBeNull();
    } finally {
      digest.mockRestore();
    }
  });

  it('stores no file text, native ticket, caller properties or callbacks', async () => {
    const { history, right } = await started();
    history.record(other, right, { ...file(b), line: 4 });
    const step = history.begin(other, -1, right)!;
    expect(Object.isFrozen(step)).toBe(true);
    expect(Object.isFrozen(step.to)).toBe(true);
    expect(Object.keys(step.to).sort()).toEqual([
      'column', 'diagnostic', 'endLine', 'fingerprint', 'line', 'modified', 'path', 'size', 'workspace',
    ]);
    expect(JSON.stringify(history)).not.toContain('secret text');
    expect(JSON.stringify(history)).not.toContain(ticket);
  });

  it('moves one step per confirmed read and rejects repeated or stale completions', async () => {
    const { history, left, right } = await started();
    const back = history.begin(other, -1, right)!;
    expect(back.to).toMatchObject({ diagnostic: true, path: a, line: 2, column: 4 });
    expect(history.current?.path).toBe(b);
    expect(history.begin(other, -1, right)).toBeUndefined();
    expect(history.accept(other, back, left)).toBe(true);
    expect(history.accept(other, back, left)).toBe(false);
    expect(history.current).toBe(back.to);
    const forward = history.begin(files, 1, left)!;
    expect(forward.to).toMatchObject({ diagnostic: false, path: b, line: 1, endLine: 3 });
    expect(history.accept(files, forward, right)).toBe(true);
    expect(history.current).toBe(back.from);
    expect(history.begin(other, 1, right)).toBeUndefined();
  });

  it('shows controls only on the exact current read, independently of strip order', async () => {
    const { history, left, right } = await started();
    const replacement = (await sourceLocator(workspace, file(b, content.replace('last', 'next')), false))!;
    expect(history.atCurrentRead(other, right)).toBe(true);
    expect(history.atCurrentRead({ ...other, paths: [c, b, a] }, right)).toBe(true);
    expect(history.atCurrentRead(other, left)).toBe(false);
    expect(history.atCurrentRead(other, replacement)).toBe(false);
    expect(history.atCurrentRead(files, right)).toBe(false);
    history.clear();
    expect(history.atCurrentRead(other, right)).toBe(false);
  });

  it('denial leaves the cursor intact and late cancellation cannot consume the retry', async () => {
    const { history, left, right } = await started();
    const denied = history.begin(other, -1, right)!;
    history.cancel(denied);
    const retry = history.begin(other, -1, right)!;
    expect(denied).not.toBe(retry);
    history.cancel(denied);
    expect(history.accept(other, denied, left)).toBe(false);
    expect(history.current?.path).toBe(b);
    expect(history.accept(other, retry, left)).toBe(true);
  });

  it.each(['bytes', 'revision', 'renamed', 'different route', 'project'])(
    'refuses a changed target (%s) without advancing', async reason => {
      const { history, left, right } = await started();
      const target = file(reason === 'renamed' ? c : a);
      if (reason === 'bytes') target.content = content.replace('last', 'next');
      if (reason === 'revision') target.mtime_ms++;
      const changed = (await sourceLocator(reason === 'project' ? 'C:/Else' : workspace, target, reason !== 'different route'))!;
      const back = history.begin(other, -1, right)!;
      expect(history.accept(other, back, changed)).toBe(false);
      expect(history.current?.path).toBe(b);
      expect(history.accept(other, history.begin(other, -1, right)!, left)).toBe(true);
    },
  );

  it('requires the active current read even on a same-stat and same-name replacement', async () => {
    const { history, left, right } = await started();
    const stale = (await sourceLocator(workspace, file(b, content.replace('last', 'next')), false))!;
    expect(history.begin(other, -1, stale)).toBeUndefined();
    expect(history.begin(files, -1, right)).toBeUndefined();
    expect(history.record(other, left, { line: 2 })).toBe(false);
    expect(history.record(other, right, { line: 2, column: 3 })).toBe(false);
    const back = history.begin(other, -1, right)!;
    expect(history.accept({ ...other }, back, left)).toBe(false);
    expect(history.current).toBe(back.from);
  });

  it('branches at a new location but collapses repeated visits and identical first columns', async () => {
    const { history, left, right } = await started();
    const back = history.begin(other, -1, right)!;
    expect(history.accept(other, back, left)).toBe(true);
    expect(history.record(files, left, { line: 2, column: 4 })).toBe(false);
    expect(history.destination(files, 1)).toBe(back.from);
    const pending = history.begin(files, 1, left)!;
    expect(history.record(files, left, { line: 2, column: 2 })).toBe(true);
    expect(history.accept(files, pending, right)).toBe(false);
    expect(history.destination(files, 1)).toBeUndefined();
    expect(history.destination(files, -1)?.column).toBe(4);
    expect(history.record(files, left, { line: 2 })).toBe(true);
    expect(history.record(files, left, { line: 2, column: 1, endLine: 2 })).toBe(false);
    expect(history.destination(files, -1)?.column).toBe(2);
  });

  it('evicts the oldest confirmed locations beyond the 24-stop bound', async () => {
    const history = new SourceJumpHistory(workspace, root);
    const read = (await sourceLocator(workspace, file(a, 'row\n'.repeat(40)), false))!;
    for (let line = 1; line <= 40; line++) expect(history.record(files, read, { line })).toBe(true);
    for (let line = 39; line >= 17; line--) {
      const step = history.begin(files, -1, read)!;
      expect(step.to.line).toBe(line);
      expect(history.accept(files, step, read)).toBe(true);
    }
    expect(history.current?.line).toBe(17);
    expect(history.destination(files, -1)).toBeUndefined();
  });

  it('expires confirmed replacements even if the path and stat are unchanged', async () => {
    const { history, right } = await started();
    const replacement = (await sourceLocator(workspace, file(a, content.replace('last', 'next')), true))!;
    expect(history.record(files, replacement, { line: 3 })).toBe(true);
    const back = history.begin(files, -1, replacement)!;
    expect(back.to.path).toBe(b);
    expect(history.accept(files, back, right)).toBe(true);
    expect(history.destination(other, -1)).toBeUndefined();
  });

  it.each([-1, 1] as const)('previews the nearest surviving location in direction %i before retention', async direction => {
    const { history, left, right } = await started();
    const last = (await sourceLocator(workspace, file(c), false))!;
    history.record(tabs(c), last, { line: 4 });
    if (direction === 1) {
      const end = tabs(c);
      expect(history.accept(end, history.begin(end, -1, last)!, right)).toBe(true);
      expect(history.accept(other, history.begin(other, -1, right)!, left)).toBe(true);
    }
    const [before, here, next, path] = direction === 1
      ? [files, left, last, c] as const : [tabs(c), last, left, a] as const;
    const remaining = { ...before, paths: [a, c], closed: [b] };
    const original = history.current;
    expect(history.destination(remaining, direction)?.path).toBe(path);
    expect(history.destination(before, direction)?.path).toBe(b);
    expect(history.destination({ ...remaining, root: 'elsewhere' }, direction)).toBeUndefined();
    expect(history.current).toBe(original);
    const pending = history.begin(remaining, direction, here)!;
    expect(pending.to.path).toBe(path);
    expect(history.accept(remaining, pending, right)).toBe(false);
    expect(history.current).toBe(original);
    expect(history.accept(remaining, history.begin(remaining, direction, here)!, next)).toBe(true);
    expect(history.current?.path).toBe(path);
    history.retain(tabs(path));
    expect(history.destination(tabs(path), direction === 1 ? -1 : 1)).toBe(original);
  });

  it('skips an equal neighbor exposed by closing a tab without consuming a pending read', async () => {
    const { history, left, right } = await started();
    history.record(files, left, { line: 2, column: 4 });
    const pending = history.begin(files, -1, left)!;
    const remaining = { ...files, paths: [a, c], closed: [b] };
    expect(history.destination(remaining, -1)).toBeUndefined();
    expect(history.accept(files, pending, right)).toBe(true);
    expect(history.current?.path).toBe(b);
    expect(history.accept(other, history.begin(other, -1, right)!, left)).toBe(true);
    expect(history.destination(remaining, 1)).toBeUndefined();
    history.retain(remaining);
    expect(history.begin(remaining, 1, left)).toBeUndefined();
  });

  it('drops closed paths, collapsing equal neighbors without resurrecting them on reopen', async () => {
    const { history, left } = await started();
    history.record(files, left, { line: 2, column: 4 });
    history.record(files, left, { line: 4 });
    const step = history.begin(files, -1, left)!;
    history.retain({ ...files, paths: [a, c], closed: [b] });
    history.retain(files);
    expect(history.accept(files, step, left)).toBe(false);
    const latest = history.begin(files, -1, left)!;
    expect(history.accept(files, latest, left)).toBe(true);
    expect(history.current?.line).toBe(2);
    expect(history.destination(files, -1)).toBeUndefined();
  });

  it('clears the view on owner loss, malformed tabs, current file closure or explicit dismissal', async () => {
    for (const reset of [
      { ...other, root: null }, { ...other, root: 'other' }, { ...other, workspace: '/other' },
      { ...files, paths: [a] }, { ...other, active: null }, { ...other, paths: [a, b, b] },
      { ...other, paths: [b, ...Array.from({ length: FILE_TAB_LIMIT }, (_, i) => String(i))] }, null,
    ]) {
      const { history, left, right } = await started();
      const pending = history.begin(other, -1, right)!;
      if (reset) history.retain(reset);
      else history.clear();
      history.retain(other);
      expect(history.accept(other, pending, left)).toBe(false);
      expect(history.current).toBeUndefined();
    }
  });
});
