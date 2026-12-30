import { describe, expect, it } from 'vitest';
import type { ToolStepView } from '../lib/ledger';
import { inspectorSource } from '../lib/inspectorText';

const row: ToolStepView = {
  callId: 'a', messageId: 'm', resultId: 'r', name: 'bash', status: 'completed', isError: false,
  arguments: { command: 'cargo test' }, argumentsText: '{}', progress: '', output: 'Build passed\n',
  images: [], diff: null, seq: 0, truncated: false, startedAt: 2, finishedAt: 3, durationMs: 1,
};
const output = (update: Partial<ToolStepView>) => inspectorSource({ ...row, ...update }, 'output', '/work');

describe('Inspector text policy', () => {
  it('exposes only the pane that contains recorded text and ignores untrusted live fragments', () => {
    const partial = { ...row, diff: 'shown code', output: 'recorded', progress: 'only live' };
    expect(inspectorSource(partial, 'diff', '/work')).toEqual({ pane: 'diff', text: 'shown code', copy: false });
    expect(inspectorSource(partial, 'arguments', '/work')).toBeNull();
    expect(output({ ...partial, status: 'running' })).toBeNull();
    expect(output({ name: 'TODOWRITE' })).toBeNull();
    expect(output({ callId: '' })).toBeNull();
    expect(output({ output: '' })).toBeNull();
    expect(output({ ...partial, truncated: true })).toEqual({ pane: 'output', text: 'recorded', copy: false });
  });

  it('supports plain local results within the native byte limit, including failed checks and CRLF', () => {
    const report = 'Status\t🙂\r\nFailed on Straße\r\n';
    expect(output({ isError: true, status: 'error', output: report })).toEqual({
      pane: 'output', text: report, copy: true,
    });
    expect(output({ output: '界'.repeat(10922) + 'aa' })?.copy).toBe(true);
    expect(output({ output: '界'.repeat(10923) })?.copy).toBe(false);
    for (const workspace of ['/project', 'C:/project']) {
      const read = { ...row, name: 'read', arguments: { path: 'src/source.rs' } };
      expect(inspectorSource(read, 'output', workspace)?.copy).toBe(true);
    }
  });

  it('uses the same local output checks for explicit shell cwd and workdir', () => {
    for (const workspace of ['/work', 'C:/work']) {
      const shell = (fields: Record<string, unknown>) =>
        inspectorSource({ ...row, arguments: { command: 'cargo test', ...fields } }, 'output', workspace);
      for (const cwd of ['.', 'src', 'src/test folder']) {
        expect(shell({ cwd })?.copy).toBe(true);
        expect(shell({ cwd })).toEqual(shell({ workdir: cwd }));
      }
      for (const cwd of ['', '   ', null, false, 1, [], '../other', 'src/.hidden', 'credentials', '/outside']) {
        expect(shell({ cwd })).toEqual({ pane: 'output', text: row.output, copy: false });
      }
      expect(shell({ cwd: 'src', workdir: 'src' })?.copy).toBe(false);
      expect(shell({ cwd: 'src', workdir: null })?.copy).toBe(false);
    }
  });

  it('excludes jobs, nonlocal or ambiguous sources and protected documents', () => {
    const changes: Partial<ToolStepView>[] = [
      { messageId: null }, { resultId: 'm' }, { resultId: undefined },
      { images: [{ media_type: 'image/png', data: 'AA==' }] },
      { name: 'bash_output' }, { name: 'webfetch' }, { name: 'plugin_report' },
      { arguments: null }, { arguments: { command: 'env' } },
      { arguments: { command: 'cargo test', background: true } },
      { arguments: { command: 'cargo test', yield_ms: 3000 } },
      { arguments: { command: 'npm test', workdir: '../other' } },
      { arguments: { command: 'cat .env' } },
    ];
    for (const change of changes) expect(output(change)?.copy).toBe(false);
    for (const path of ['.env', 'id_rsa', 'src/.hidden', '../outside', '/home/plain', 'credentials.json']) {
      expect(output({ name: 'read', arguments: { path } })?.copy).toBe(false);
    }
  });

  it('never turns an invisible, private or scrubbed result into a bulk copy affordance', () => {
    for (const value of [
      'value\u200bhidden', 'format\u2066', 'text\u00admore', 'a\u0000b', 'arrow\rrewritten',
      'a\x1b[8mconceal', 'invalid\ufffd', '[redacted]', 'api_key: test', 'token synthetic',
      'sk-test00000000', 'Authorization: test', 'https://u:p@local.test/', 'cookie: example',
      'BEGIN PRIVATE KEY', 'github_pat_test', 'login password is test', 'x'.repeat(128),
      '... [output truncated: 500 lines] ...',
    ]) {
      // The original, already displayed text is not rewritten or moved to
      // some other pane just because the bulk copy action is unavailable.
      expect(output({ output: value })).toEqual({ pane: 'output', text: value, copy: false });
    }
  });
});
