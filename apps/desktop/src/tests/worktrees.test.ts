// T37 Git worktrees helpers: name validation matching the Rust host, base
// options, row badges/labels, compact path truncation, composer location
// control and clean error copy. Pure functions only — no Tauri/IPC here.

import { describe, expect, it } from 'vitest';
import type { WorktreeInfo, WorktreeList } from '../contract';
import {
  WORKTREE_CREATED_STARTUP_OK_TOAST,
  WORKTREE_CREATED_TOAST,
  WORKTREE_STARTUP_HINT,
  WORKTREE_STARTUP_MAX_CHARS,
  WORKTREE_STARTUP_OUTPUT_MAX_BYTES,
  WORKTREE_STARTUP_TIMEOUT_MS,
  WORKTREE_BRANCH_PREFIX,
  WORKTREE_DETACHED_LABEL,
  WORKTREE_DIRTY_PREFIX,
  WORKTREE_NAME_MAX_CHARS,
  WORKTREE_NOT_GIT,
  compactWorktreePath,
  composerWorktreeControl,
  currentWorktree,
  formatWorktreeDuration,
  isDirtyWorktreeError,
  isNotGitRepository,
  validateWorktreeName,
  validateWorktreeStartup,
  worktreeBadges,
  worktreeBaseLabel,
  worktreeBaseOptions,
  worktreeSettingsMatch,
  worktreesForWorkspace,
  worktreeBranchLabel,
  worktreeBranchName,
  worktreeCanOpen,
  worktreeCanRemove,
  worktreeCountLabel,
  worktreeCreateHint,
  worktreeCreatedToast,
  worktreeNameFromPath,
  worktreeStartupFailed,
  worktreeStartupLength,
  worktreeStartupMeta,
  worktreeStartupStatusLabel,
  worktreeStartupSummary,
} from '../lib/worktrees';
import type { WorktreeStartupResult } from '../contract';

function worktree(name: string, overrides: Partial<WorktreeInfo> = {}): WorktreeInfo {
  return {
    name,
    path: `/data/opencode-rs/worktrees/repo-hash/${name}`,
    branch: `truongcode/${name}`,
    head: '0123456789abcdef0123456789abcdef01234567',
    is_main: false,
    is_current: false,
    detached: false,
    locked: false,
    prunable: false,
    ...overrides,
  };
}

function list(overrides: Partial<WorktreeList> = {}): WorktreeList {
  return {
    repo_root: '/work/truongcode',
    repo_name: 'truongcode',
    worktrees_dir: '/data/opencode-rs/worktrees/repo-hash',
    branches: ['feature', 'main'],
    worktrees: [worktree('main', { path: '/work/truongcode', branch: 'main', is_main: true, is_current: true })],
    ...overrides,
  };
}

describe('worktree inventory ownership', () => {
  it('pairs startup settings with the primary checkout for either platform', () => {
    const settings = (config_path: string) => ({ startup: '', config_path });
    expect(worktreeSettingsMatch(list(), settings('/work/truongcode/opencode.toml'))).toBe(true);
    expect(worktreeSettingsMatch(list(), settings('/work/other/opencode.toml'))).toBe(false);
    expect(worktreeSettingsMatch(list(), settings('/work/truongcode/copy/opencode.toml'))).toBe(false);
    expect(worktreeSettingsMatch(list({ repo_root: 'C:/work/main/' }), settings('C:\\work\\main\\opencode.toml'))).toBe(true);
    expect(worktreeSettingsMatch(list({ repo_root: '/' }), settings('/opencode.toml'))).toBe(true);
  });

  it('accepts checkout subfolders and linked checkouts and rejects stale paths on both platforms', () => {
    expect(worktreesForWorkspace(list(), '/work/truongcode/bin')).toBe(true);
    expect(worktreesForWorkspace(list(), '/work/truongcode-copy')).toBe(false);
    expect(worktreesForWorkspace(list(), '/work/truongcode/../other')).toBe(false);
    expect(worktreesForWorkspace(list(), '')).toBe(false);
    const linked = worktree('dev', { path: 'C:/work/linked', is_current: true });
    const main = worktree('project', { is_main: true, path: 'C:/repo' });
    const inventory = list({ repo_root: main.path, worktrees: [main, linked] });
    expect(worktreesForWorkspace(inventory, 'C:\\work\\linked\\src')).toBe(true);
    expect(worktreesForWorkspace(inventory, 'C:/repo')).toBe(false);
    expect(worktreesForWorkspace(inventory, 'D:/work/linked')).toBe(false);
    expect(worktreesForWorkspace(list({ worktrees: [linked, linked] }), linked.path)).toBe(false);
    expect(worktreesForWorkspace(list({ worktrees: [{ ...linked, prunable: true }] }), linked.path)).toBe(false);
    expect(worktreesForWorkspace(null, linked.path)).toBe(false);
  });
});

describe('validateWorktreeName', () => {
  it('accepts strict ASCII slugs up to exactly 64 characters', () => {
    for (const valid of ['a', 'A1', 'fix-login', 'feat_2.0', 'x-y_z.9', '0-start', 'a'.repeat(64)]) {
      expect(validateWorktreeName(valid), valid).toBeNull();
    }
    // Surrounding whitespace is trimmed before validating (host does the same).
    expect(validateWorktreeName('  fix-login  ')).toBeNull();
  });

  it('rejects empty and over-long names with the host copy', () => {
    expect(validateWorktreeName('')).toBe('Enter a worktree name.');
    expect(validateWorktreeName('   ')).toBe('Enter a worktree name.');
    expect(validateWorktreeName('a'.repeat(WORKTREE_NAME_MAX_CHARS + 1))).toBe(
      'Worktree names must be 64 characters or fewer.',
    );
    expect(WORKTREE_NAME_MAX_CHARS).toBe(64);
  });

  it('rejects path traversal and every shell/space/slash injection shape', () => {
    expect(validateWorktreeName('a..b')).toBe("Worktree names cannot contain '..'.");
    expect(validateWorktreeName('..')).toBe("Worktree names cannot contain '..'.");
    for (const bad of [
      'fix login',
      'a/b',
      'a\\b',
      '-lead',
      '.hidden',
      'a;rm -rf /',
      '$(touch pwned)',
      '`id`',
      'a|b',
      'a&b',
      'a\nb',
      'a\tb',
      'a@b',
    ]) {
      expect(validateWorktreeName(bad), bad).toBe(
        "Use letters, numbers, '.', '_' or '-' for the worktree name, starting with a letter or number.",
      );
    }
  });

  it('rejects trailing dots, lock suffixes and reserved device names', () => {
    expect(validateWorktreeName('foo.')).toBe("Worktree names cannot end with '.' or '.lock'.");
    expect(validateWorktreeName('foo.lock')).toBe("Worktree names cannot end with '.' or '.lock'.");
    expect(validateWorktreeName('foo.LOCK')).toBe("Worktree names cannot end with '.' or '.lock'.");
    for (const reserved of ['con', 'NUL', 'prn', 'aux', 'com1', 'lpt9', 'con.txt']) {
      expect(validateWorktreeName(reserved), reserved).toBe(
        'That worktree name is reserved. Choose another name.',
      );
    }
  });
});

describe('worktree branch and create hint copy', () => {
  it('names branches under the truongcode namespace', () => {
    expect(WORKTREE_BRANCH_PREFIX).toBe('truongcode');
    expect(worktreeBranchName('fix-login')).toBe('truongcode/fix-login');
    expect(worktreeBranchName('  spaced  ')).toBe('truongcode/spaced');
  });

  it('previews branch, base and destination folder', () => {
    expect(worktreeCreateHint('fix-login', '', '/data/wt/hash')).toBe(
      'Creates branch truongcode/fix-login from the current HEAD in /data/wt/hash/fix-login.',
    );
    expect(worktreeCreateHint('fix-login', 'main', '/data/wt/hash/')).toBe(
      'Creates branch truongcode/fix-login from main in /data/wt/hash/fix-login.',
    );
    expect(worktreeCreateHint('', '', '/data/wt')).toBe(
      'Creates branch truongcode/<name> from the current HEAD in /data/wt/<name>.',
    );
  });
});

describe('worktree row metadata', () => {
  it('shows branch names and a detached fallback', () => {
    expect(worktreeBranchLabel(worktree('fix-login'))).toBe('truongcode/fix-login');
    expect(worktreeBranchLabel({ branch: null })).toBe(WORKTREE_DETACHED_LABEL);
    expect(worktreeBranchLabel({ branch: '  ' })).toBe('Detached HEAD');
  });

  it('orders Main, Current, Detached, Locked and Prunable badges', () => {
    expect(
      worktreeBadges({
        is_main: true,
        is_current: true,
        detached: true,
        locked: true,
        prunable: true,
      }),
    ).toEqual(['Main', 'Current', 'Detached', 'Locked', 'Prunable']);
    expect(
      worktreeBadges({
        is_main: false,
        is_current: false,
        detached: false,
        locked: false,
        prunable: false,
      }),
    ).toEqual([]);
    expect(worktreeBadges({ is_main: false, is_current: true, detached: false, locked: false, prunable: false })).toEqual([
      'Current',
    ]);
  });

  it('counts worktrees with singular/plural/zero copy', () => {
    expect(worktreeCountLabel(0)).toBe('No worktrees');
    expect(worktreeCountLabel(-3)).toBe('No worktrees');
    expect(worktreeCountLabel(1)).toBe('1 worktree');
    expect(worktreeCountLabel(3)).toBe('3 worktrees');
  });

  it('only allows opening existing folders and removing non-main non-current rows', () => {
    const row = worktree('fix-login');
    expect(worktreeCanOpen(row)).toBe(true);
    expect(worktreeCanOpen({ prunable: true })).toBe(false);
    expect(worktreeCanRemove(row)).toBe(true);
    expect(worktreeCanRemove({ is_main: true, is_current: true })).toBe(false);
    expect(worktreeCanRemove({ is_main: true, is_current: false })).toBe(false);
    expect(worktreeCanRemove({ is_main: false, is_current: true })).toBe(false);
    // Locked rows stay actionable so the host's clean refusal is shown.
    expect(worktreeCanRemove({ is_main: false, is_current: false })).toBe(true);
  });
});

describe('compactWorktreePath', () => {
  it('leaves short paths untouched', () => {
    expect(compactWorktreePath('/work/app', 44)).toBe('/work/app');
    expect(compactWorktreePath('  /work/app  ', 44)).toBe('/work/app');
    expect(compactWorktreePath('')).toBe('');
  });

  it('keeps the meaningful tail within the budget, ending with the worktree name', () => {
    const path =
      '/Users/iantruong/.local/share/opencode-rs/worktrees/0123456789abcdef/T37-fix-login';
    const compact = compactWorktreePath(path, 40);
    expect(compact.startsWith('…/')).toBe(true);
    expect(compact.length).toBeLessThanOrEqual(40);
    expect(compact.endsWith('T37-fix-login')).toBe(true);
    expect(compact).not.toBe(path);
    // A larger budget keeps the worktrees context too.
    expect(compactWorktreePath(path, 60)).toContain('worktrees');
    expect(compactWorktreePath(path, 60).endsWith('T37-fix-login')).toBe(true);
  });

  it('honours tiny budgets without overflowing or splitting the final name', () => {
    for (const budget of [12, 20]) {
      const compact = compactWorktreePath('/a/very/long/path/to/worktrees/abc/fix-login', budget);
      expect(compact.length).toBeLessThanOrEqual(budget);
      expect(compact.endsWith('fix-login')).toBe(true);
      expect(compact.startsWith('…/')).toBe(true);
    }
    const tiny = compactWorktreePath('/a/very/long/path/to/worktrees/abc/fix-login', 8);
    expect(tiny.length).toBeLessThanOrEqual(8);
    expect(tiny.startsWith('…/')).toBe(true);
    expect(compactWorktreePath('/a/very/long/path', 5).length).toBeLessThanOrEqual(8);
  });
});

describe('worktree base options', () => {
  it('offers Current HEAD first then local branches, de-duplicated and ordered', () => {
    expect(worktreeBaseOptions(['feature', 'main', 'feature', 'HEAD', '  '])).toEqual([
      { value: '', label: 'Current HEAD' },
      { value: 'feature', label: 'feature' },
      { value: 'main', label: 'main' },
    ]);
    expect(worktreeBaseOptions([])).toEqual([{ value: '', label: 'Current HEAD' }]);
    expect(worktreeBaseLabel('')).toBe('Current HEAD');
    expect(worktreeBaseLabel('  feature ')).toBe('feature');
    expect(worktreeBaseLabel(null)).toBe('Current HEAD');
  });
});

describe('composer worktree location control', () => {
  it('shows the current linked worktree name with branch/path in the title', () => {
    const linked = worktree('fix-login', { is_current: true });
    const control = composerWorktreeControl(
      list({
        worktrees: [
          worktree('main', { path: '/work/truongcode', branch: 'main', is_main: true }),
          linked,
        ],
      }),
      null,
    );
    expect(control.label).toBe('fix-login');
    expect(control.active).toBe(true);
    expect(control.title).toContain('truongcode/fix-login');
    expect(control.title).toContain(linked.path);
    expect(currentWorktree(list({ worktrees: [linked] }))?.name).toBe('fix-login');
  });

  it('shows Worktrees on the main checkout with the repository in the title', () => {
    const repo = list();
    const control = composerWorktreeControl(repo, null);
    expect(control.label).toBe('Worktrees');
    expect(control.active).toBe(false);
    expect(control.title).toContain('truongcode');
    expect(control.title).toContain('1 worktree');
  });

  it('handles loading, generic errors and the non-git state cleanly', () => {
    expect(composerWorktreeControl(null, null).label).toBe('Worktrees');
    expect(composerWorktreeControl(null, 'boom').active).toBe(false);
    const nonGit = composerWorktreeControl(null, WORKTREE_NOT_GIT);
    expect(nonGit.label).toBe('Worktrees');
    expect(nonGit.title).toContain('Not a git repository.');
    expect(nonGit.active).toBe(false);
  });
});

describe('worktree error and path copy', () => {
  it('recognises the host non-git and dirty-removal refusals', () => {
    expect(isNotGitRepository(WORKTREE_NOT_GIT)).toBe(true);
    expect(isNotGitRepository('  Not a git repository. ')).toBe(true);
    expect(isNotGitRepository('Not a git repository: /x')).toBe(false);
    expect(isNotGitRepository(null)).toBe(false);
    expect(isDirtyWorktreeError(`${WORKTREE_DIRTY_PREFIX} Commit, stash or discard them before removing it.`)).toBe(true);
    expect(isDirtyWorktreeError('The active worktree can\'t be removed.')).toBe(false);
    expect(WORKTREE_DIRTY_PREFIX).toBe('Worktree has uncommitted changes.');
  });

  it('derives a display name from a worktree path for toasts', () => {
    expect(worktreeNameFromPath('/data/worktrees/hash/fix-login')).toBe('fix-login');
    expect(worktreeNameFromPath('/data/worktrees/hash/fix-login/')).toBe('fix-login');
    expect(worktreeNameFromPath('C:\\data\\worktrees\\hash\\fix-login')).toBe('fix-login');
    expect(worktreeNameFromPath('')).toBe('worktree');
  });
});

// ---------------------------------------------------------------------------
// T48: worktree startup script helpers
// ---------------------------------------------------------------------------

function startupResult(overrides: Partial<WorktreeStartupResult> = {}): WorktreeStartupResult {
  return {
    status: 'ok',
    exit_code: 0,
    duration_ms: 1234,
    output: 'startup complete\n',
    truncated: false,
    ...overrides,
  };
}

describe('worktree startup validation and constants', () => {
  it('mirrors the Rust limits and copy', () => {
    expect(WORKTREE_STARTUP_MAX_CHARS).toBe(2000);
    expect(WORKTREE_STARTUP_TIMEOUT_MS).toBe(180_000);
    expect(WORKTREE_STARTUP_OUTPUT_MAX_BYTES).toBe(64 * 1024);
    expect(WORKTREE_STARTUP_HINT).toBe('Runs once after creating a worktree.');
  });

  it('accepts multiline scripts, tabs and CRLF up to exactly 2000 characters', () => {
    for (const valid of [
      '',
      '   \n\t ',
      'npm install',
      'npm ci\r\nnpm run build\n\techo ok',
      'x'.repeat(WORKTREE_STARTUP_MAX_CHARS),
      'é'.repeat(WORKTREE_STARTUP_MAX_CHARS),
    ]) {
      expect(validateWorktreeStartup(valid), JSON.stringify(valid.slice(0, 24))).toBeNull();
    }
    // The limit counts Unicode scalar values, like Rust `chars().count()`.
    expect(worktreeStartupLength('€€')).toBe(2);
    expect(worktreeStartupLength('😀')).toBe(1);
    expect(validateWorktreeStartup('😀'.repeat(2000))).toBeNull();
    expect(validateWorktreeStartup('😀'.repeat(2001))).toBe(
      'Startup scripts must be 2000 characters or fewer.',
    );
  });

  it('rejects over-long and control-character scripts with the host copy', () => {
    expect(validateWorktreeStartup('x'.repeat(2001))).toBe(
      'Startup scripts must be 2000 characters or fewer.',
    );
    for (const bad of ['echo\0hi', 'echo\u0007hi', 'echo\u001b[31m', 'a\u0085b']) {
      expect(validateWorktreeStartup(bad), JSON.stringify(bad)).toBe(
        'Startup scripts cannot contain control characters other than newlines and tabs.',
      );
    }
  });
});

describe('worktree startup summaries, metadata and toasts', () => {
  it('formats durations for compact report metadata', () => {
    expect(formatWorktreeDuration(0)).toBe('0ms');
    expect(formatWorktreeDuration(-3)).toBe('0ms');
    expect(formatWorktreeDuration(450)).toBe('450ms');
    expect(formatWorktreeDuration(1000)).toBe('1.0s');
    expect(formatWorktreeDuration(180_000)).toBe('180.0s');
  });

  it('summarises skipped / ok / failed / timeout runs', () => {
    expect(worktreeStartupSummary(startupResult({ status: 'skipped', exit_code: null, duration_ms: 0, output: '' }))).toBe(
      'No startup script configured.',
    );
    expect(worktreeStartupSummary(startupResult())).toBe('Startup script finished.');
    expect(
      worktreeStartupSummary(startupResult({ status: 'failed', exit_code: 1, output: 'boom\n' })),
    ).toBe('Startup script failed (exit 1).');
    expect(
      worktreeStartupSummary(startupResult({ status: 'failed', exit_code: null, output: '' })),
    ).toBe('Startup script failed.');
    expect(
      worktreeStartupSummary(startupResult({ status: 'timeout', exit_code: null, duration_ms: 180_000 })),
    ).toBe('Startup script timed out after 180.0s.');
    expect(worktreeStartupFailed({ status: 'failed' })).toBe(true);
    expect(worktreeStartupFailed({ status: 'timeout' })).toBe(true);
    expect(worktreeStartupFailed({ status: 'ok' })).toBe(false);
    expect(worktreeStartupFailed({ status: 'skipped' })).toBe(false);
  });

  it('builds the metadata line with duration, exit and truncation notes', () => {
    expect(worktreeStartupMeta(startupResult())).toBe('Ran for 1.2s · exited 0');
    expect(
      worktreeStartupMeta(startupResult({ status: 'failed', exit_code: 2, output: 'boom' })),
    ).toBe('Ran for 1.2s · non-zero exit');
    expect(
      worktreeStartupMeta(startupResult({ status: 'timeout', exit_code: null, duration_ms: 180_000, output: 'waiting' })),
    ).toBe('Ran for 180.0s · process group killed');
    expect(
      worktreeStartupMeta(startupResult({ truncated: true, output: 'tail' })),
    ).toBe('Ran for 1.2s · exited 0 · output truncated to last 64 KiB');
    expect(
      worktreeStartupMeta(startupResult({ status: 'skipped', duration_ms: 0, exit_code: null, output: '' })),
    ).toBe('');
    expect(worktreeStartupMeta(startupResult({ output: '' }))).toBe('Ran for 1.2s · exited 0 · no output');
  });

  it('maps statuses to compact labels', () => {
    expect(worktreeStartupStatusLabel('skipped')).toBe('Skipped');
    expect(worktreeStartupStatusLabel('ok')).toBe('Finished');
    expect(worktreeStartupStatusLabel('failed')).toBe('Failed');
    expect(worktreeStartupStatusLabel('timeout')).toBe('Timed out');
  });

  it('uses the exact success toast copy and concise failure/timeout messages', () => {
    expect(WORKTREE_CREATED_TOAST).toBe('Worktree created.');
    expect(WORKTREE_CREATED_STARTUP_OK_TOAST).toBe('Worktree created; startup finished.');
    expect(worktreeCreatedToast(startupResult({ status: 'skipped', exit_code: null, duration_ms: 0, output: '' }))).toEqual({
      kind: 'success',
      text: 'Worktree created.',
    });
    expect(worktreeCreatedToast(startupResult())).toEqual({
      kind: 'success',
      text: 'Worktree created; startup finished.',
    });
    expect(worktreeCreatedToast(startupResult({ status: 'failed', exit_code: 1 }))).toEqual({
      kind: 'error',
      text: 'Worktree created, but the startup script failed (exit 1).',
    });
    expect(worktreeCreatedToast(startupResult({ status: 'failed', exit_code: null }))).toEqual({
      kind: 'error',
      text: 'Worktree created, but the startup script failed.',
    });
    expect(worktreeCreatedToast(startupResult({ status: 'timeout', exit_code: null, duration_ms: 180_000 }))).toEqual({
      kind: 'error',
      text: 'Worktree created, but the startup script timed out.',
    });
    // The toast never dumps the script output tail.
    const noisy = worktreeCreatedToast(
      startupResult({ status: 'failed', exit_code: 3, output: 'secret-ish noise\n'.repeat(500) }),
    );
    expect(noisy.text).not.toContain('secret-ish noise');
    expect(noisy.text.length).toBeLessThan(120);
  });
});
