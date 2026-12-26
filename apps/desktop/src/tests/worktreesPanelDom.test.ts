// @vitest-environment jsdom
// T48 DOM-level tests: Settings → Worktrees Startup script field — load, hint,
// unchanged-disabled Save, saved indicator, validation copy, save errors,
// creating state, and the inline last-run report with expandable output tail.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { WorktreesPanel, type WorktreesPanelProps } from '../components/WorktreesPanel';
import type { WorktreeList, WorktreeSettings, WorktreeStartupResult } from '../contract';
import type { WorktreeStartupReport } from '../lib/worktrees';
import { setFieldValue } from '../lib/fieldEdit';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const REPO_ROOT = '/work/truongcode';
const CONFIG_PATH = '/work/truongcode/opencode.toml';

function repoList(branches = ['main'], startup = ''): WorktreeList {
  const head = '0123456789abcdef0123456789abcdef01234567';
  return {
    repo_root: REPO_ROOT,
    repo_name: 'truongcode',
    worktrees_dir: '/data/opencode-rs/worktrees/repo-hash',
    branches,
    creation: {
      id: '11111111-1111-4111-8111-111111111111', head, startup,
      branches: branches.map(name => [name, head]),
    },
    worktrees: [
      {
        name: 'truongcode',
        path: REPO_ROOT,
        branch: 'main',
        head,
        is_main: true,
        is_current: true,
        detached: false,
        locked: false,
        prunable: false,
      },
    ],
  };
}

function startupSettings(overrides: Partial<WorktreeSettings> = {}): WorktreeSettings {
  return { startup: '', config_path: CONFIG_PATH, ...overrides };
}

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

function report(result: WorktreeStartupResult): WorktreeStartupReport {
  return { worktree: 'fix-login', path: '/data/worktrees/hash/fix-login', repoRoot: REPO_ROOT, result };
}

function baseProps(overrides: Partial<WorktreesPanelProps> = {}): WorktreesPanelProps {
  return {
    worktrees: repoList(['main'], overrides.startup?.startup),
    loading: false,
    error: null,
    busy: null,
    createError: null,
    actionError: null,
    confirmPath: null,
    switchLocked: false,
    mutateLocked: false,
    onRefresh: vi.fn(),
    onOpen: vi.fn(),
    onCreate: vi.fn(async () => true),
    onRequestRemove: vi.fn(),
    onCancelRemove: vi.fn(),
    onConfirmRemove: vi.fn(),
    startup: startupSettings(),
    startupLoading: false,
    startupError: null,
    startupSaving: false,
    startupSaveError: null,
    startupReport: null,
    onSaveStartup: vi.fn(async () => true),
    onDismissStartupReport: vi.fn(),
    ...overrides,
  };
}

describe('WorktreesPanel — T48 startup script', () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  function render(overrides: Partial<WorktreesPanelProps> = {}): WorktreesPanelProps {
    const props = baseProps(overrides);
    act(() => {
      root.render(createElement(WorktreesPanel, props));
    });
    return props;
  }

  function rerender(overrides: Partial<WorktreesPanelProps> = {}) {
    const props = baseProps(overrides);
    act(() => {
      root.render(createElement(WorktreesPanel, props));
    });
    return props;
  }

  const nameField = () => container.querySelector<HTMLInputElement>('[name="worktree-name"]')!;
  const baseField = () => container.querySelector<HTMLSelectElement>('[name="worktree-base"]')!;
  const submit = () => container.querySelector<HTMLButtonElement>('.settings-worktree-create-button')!;
  const selectBase = (value: string) => act(() => {
    baseField().value = value;
    baseField().dispatchEvent(new Event('change', { bubbles: true }));
  });

  it('preserves a selected base across loading and blocked refresh, and never substitutes HEAD', async () => {
    const onCreate = vi.fn(async () => true);
    render({ onCreate });
    act(() => setFieldValue(nameField(), 'work', 4));
    selectBase('main');
    rerender({ onCreate, worktrees: null, loading: true });
    rerender({ onCreate, worktrees: null, error: 'Refresh failed' });
    rerender({ onCreate });
    expect(baseField().value).toBe('main');
    expect(nameField().value).toBe('work');
    expect(submit().disabled).toBe(false);

    rerender({ onCreate, worktrees: repoList(['next']) });
    expect(baseField().value).toBe('main');
    expect(baseField().selectedOptions[0]?.disabled).toBe(true);
    expect(baseField().getAttribute('aria-invalid')).toBe('true');
    expect(nameField().hasAttribute('aria-invalid')).toBe(false);
    expect(container.textContent).toContain('This branch is no longer available.');
    expect(submit().disabled).toBe(true);
    await act(async () => { submit().form!.requestSubmit(); });
    expect(onCreate).not.toHaveBeenCalled();

    // A recreated branch can point to a new commit. It needs a fresh choice.
    rerender({ onCreate });
    expect(submit().disabled).toBe(true);
    expect(baseField().value).not.toBe('');
    expect(baseField().selectedOptions[0]?.textContent).toContain('Confirm · main');
    selectBase('main');
    expect(submit().disabled).toBe(false);
    await act(async () => submit().click());
    expect(onCreate).toHaveBeenCalledWith('work', 'main');
  });

  it('allows Current HEAD only after explicitly replacing a missing branch', async () => {
    const onCreate = vi.fn(async () => true);
    render({ onCreate });
    act(() => setFieldValue(nameField(), 'fix', 3));
    selectBase('main');
    rerender({ onCreate, worktrees: repoList([]) });
    expect(submit().disabled).toBe(true);
    selectBase('');
    expect(submit().disabled).toBe(false);
    await act(async () => submit().click());
    expect(onCreate).toHaveBeenCalledWith('fix', '');
  });

  it('blocks direct form submission until both Git and startup settings are verified', async () => {
    const onCreate = vi.fn(async () => true);
    render({ onCreate });
    act(() => setFieldValue(nameField(), 'test', 4));
    for (const update of [
      { loading: true }, { startupLoading: true }, { startup: null }, { startupSaving: true },
      { startupError: 'Unavailable' }, { busy: 'remove:/test' }, { switchLocked: true },
    ]) {
      rerender({ onCreate, ...update });
      expect(submit().disabled).toBe(true);
      await act(async () => { submit().form!.requestSubmit(); });
    }
    expect(onCreate).not.toHaveBeenCalled();
    rerender({ onCreate });
    expect(submit().disabled).toBe(false);
  });

  it('finds a late local branch by substring without choosing it or creating from a filter', async () => {
    const branches = Array.from({ length: 140 }, (_, i) => 'feature/area-' + i);
    const onCreate = vi.fn(async () => true);
    render({ onCreate, worktrees: repoList(branches) });
    act(() => setFieldValue(nameField(), 'test', 4));
    const filter = container.querySelector<HTMLInputElement>('[aria-label="Filter base branches"]')!;
    expect(filter.getAttribute('aria-controls')).toBe(baseField().id);
    act(() => setFieldValue(filter, 'REA-139', 7));
    expect(baseField().options).toHaveLength(2);
    expect(baseField().options[1]?.value).toBe('feature/area-139');
    expect(container.textContent).toContain('One match · feature/area-139');
    expect(submit().disabled).toBe(true);
    await act(async () => {
      filter.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    });
    expect(document.activeElement).toBe(baseField());
    expect(onCreate).not.toHaveBeenCalled();
    selectBase('feature/area-139');
    expect(filter.value).toBe('');
    expect(baseField().value).toBe('feature/area-139');
    expect(submit().disabled).toBe(false);
    act(() => setFieldValue(filter, 'nowhere', 7));
    expect(submit().disabled).toBe(true);
    expect(baseField().disabled).toBe(true);
    expect(container.textContent).toContain('No matches.');
    act(() => {
      filter.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(filter.value).toBe('');
    expect(baseField().value).toBe('feature/area-139');
    await act(async () => submit().click());
    expect(onCreate).toHaveBeenCalledWith('test', 'feature/area-139');
  });

  function startupInput(): HTMLTextAreaElement {
    const input = container.querySelector('textarea[aria-label="Startup script"]');
    expect(input).not.toBeNull();
    return input as HTMLTextAreaElement;
  }

  function saveButton(): HTMLButtonElement {
    const button = container.querySelector('[data-worktree-startup-save]');
    expect(button).not.toBeNull();
    return button as HTMLButtonElement;
  }

  it('renders the Startup script label, hint, loaded value and unchanged-disabled Save', () => {
    const script = 'npm ci\nnpm run build';
    render({ startup: startupSettings({ startup: script }) });

    expect(container.textContent).toContain('Startup script');
    expect(container.textContent).toContain('Runs once after creating a worktree.');
    expect(container.textContent).toContain('$TRUONGCODE_WORKTREE_PATH');
    expect(container.textContent).toContain('$TRUONGCODE_WORKTREE_BASE');
    expect(startupInput().value).toBe(script);
    expect(saveButton().disabled).toBe(true);
    expect(container.querySelector('[data-worktree-startup-saved]')?.textContent).toContain('Saved');
    expect(container.textContent).toContain(`${script.length} / 2000`);
    // Existing list/create UI stays intact alongside the new card.
    expect(container.querySelector('[data-worktree="truongcode"]')).not.toBeNull();
    expect(container.querySelector('.settings-worktree-create')).not.toBeNull();
  });

  it('enables Save only when changed and valid, and passes the draft to onSaveStartup', async () => {
    const onSaveStartup = vi.fn(async () => true);
    render({ startup: startupSettings(), onSaveStartup });
    expect(saveButton().disabled).toBe(true);

    act(() => setFieldValue(startupInput(), 'npm install', 11));
    expect(saveButton().disabled).toBe(false);
    expect(container.querySelector('[data-worktree-startup-saved]')).toBeNull();

    await act(async () => {
      saveButton().click();
    });
    expect(onSaveStartup).toHaveBeenCalledTimes(1);
    expect(onSaveStartup).toHaveBeenCalledWith('npm install');

    // After the parent applies the saved value, the field is clean again and the
    // saved indicator returns while Save is disabled.
    rerender({ startup: startupSettings({ startup: 'npm install' }), onSaveStartup });
    expect(startupInput().value).toBe('npm install');
    expect(saveButton().disabled).toBe(true);
    expect(container.querySelector('[data-worktree-startup-saved]')?.textContent).toContain('Saved');
  });

  it('shows live validation copy, disables Save and marks the counter over the limit', () => {
    render({ startup: startupSettings() });
    act(() => setFieldValue(startupInput(), 'x'.repeat(2001), 2001));
    const error = container.querySelector('[data-worktree-startup-error]');
    expect(error?.textContent).toContain('Startup scripts must be 2000 characters or fewer.');
    expect(saveButton().disabled).toBe(true);
    expect(container.textContent).toContain('2001 / 2000');
    expect(container.querySelector('.settings-worktree-startup-count.is-over')).not.toBeNull();

    act(() => setFieldValue(startupInput(), 'echo\u0007bad', 9));
    expect(container.querySelector('[data-worktree-startup-error]')?.textContent).toContain(
      'Startup scripts cannot contain control characters other than newlines and tabs.',
    );
    expect(saveButton().disabled).toBe(true);
  });

  it('shows the saving state and a backend save error inline', () => {
    render({ startup: startupSettings(), startupSaving: true });
    expect(container.querySelector('.settings-worktree-startup-saving')?.textContent).toContain(
      'Saving…',
    );
    expect(saveButton().disabled).toBe(true);
    expect(startupInput().disabled).toBe(true);

    rerender({
      startup: startupSettings(),
      startupSaveError: '`worktree` in the project config is not a table; fix or remove it before editing the startup script.',
    });
    expect(container.querySelector('[data-worktree-startup-save-error]')?.textContent).toContain(
      'not a table',
    );
    // A retry is possible: editing enables Save again.
    act(() => setFieldValue(startupInput(), 'npm test', 8));
    expect(saveButton().disabled).toBe(false);
  });

  it('hides the startup card in the non-git empty state and shows load errors inline', () => {
    render({ worktrees: null, error: 'Not a git repository.', startup: null });
    expect(container.textContent).toContain('Not a git repository.');
    expect(container.querySelector('[data-worktree-startup]')).toBeNull();
    expect(container.querySelector('textarea[aria-label="Startup script"]')).toBeNull();

    render({
      worktrees: repoList(),
      startup: null,
      startupError: 'Could not read the project config at `/work/truongcode/opencode.toml`: bad',
    });
    expect(container.querySelector('[data-worktree-startup-load-error]')?.textContent).toContain(
      'Could not load the startup script',
    );
    expect(container.querySelector('textarea[aria-label="Startup script"]')).toBeNull();
    const retry = container.querySelector('[data-worktree-startup-load-error] button');
    expect(retry?.textContent).toContain('Retry');
  });

  it('reports a failed run with the exit code and an open output tail, and lets it be dismissed', () => {
    const onDismissStartupReport = vi.fn();
    const failed = startupResult({
      status: 'failed',
      exit_code: 1,
      duration_ms: 420,
      output: 'npm ERR! missing script: build\n',
    });
    render({ startupReport: report(failed), onDismissStartupReport });

    const reportEl = container.querySelector('[data-worktree-startup-report]');
    expect(reportEl).not.toBeNull();
    expect(reportEl?.getAttribute('data-startup-status')).toBe('failed');
    expect(reportEl?.textContent).toContain('Startup script failed (exit 1).');
    expect(reportEl?.textContent).toContain('fix-login');
    expect(reportEl?.textContent).toContain('Ran for 420ms');
    const details = container.querySelector('[data-worktree-startup-output]') as HTMLDetailsElement;
    expect(details.open).toBe(true);
    expect(details.querySelector('pre')?.textContent).toBe('npm ERR! missing script: build\n');

    const dismiss = container.querySelector('button[aria-label="Dismiss startup report"]');
    expect(dismiss).not.toBeNull();
    act(() => (dismiss as HTMLButtonElement).click());
    expect(onDismissStartupReport).toHaveBeenCalledTimes(1);
  });

  it('reports a timeout and keeps ok output behind a collapsed details toggle', () => {
    const timedOut = startupResult({
      status: 'timeout',
      exit_code: null,
      duration_ms: 180_000,
      output: 'waiting for install\n',
    });
    render({ startupReport: report(timedOut) });
    const timeoutReport = container.querySelector('[data-worktree-startup-report]');
    expect(timeoutReport?.textContent).toContain('Startup script timed out after 180.0s.');
    expect(timeoutReport?.textContent).toContain('process group killed');

    const ok = startupResult({ duration_ms: 1500, output: 'installed 42 packages\n' });
    rerender({ startupReport: report(ok) });
    const okReport = container.querySelector('[data-worktree-startup-report]');
    expect(okReport?.textContent).toContain('Startup script finished.');
    expect(okReport?.textContent).toContain('Ran for 1.5s');
    const details = container.querySelector('[data-worktree-startup-output]') as HTMLDetailsElement;
    expect(details.open).toBe(false);
    expect(details.querySelector('pre')?.textContent).toContain('installed 42 packages');
  });

  it('shows the longer Creating worktree… state with a startup note while creating', () => {
    render({
      busy: 'create',
      startup: startupSettings({ startup: 'npm install' }),
    });
    const button = container.querySelector('.settings-worktree-create-button') as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    expect(button.textContent).toContain('Creating worktree…');
    expect(button.getAttribute('data-worktree-creating')).toBe('true');
    expect(container.querySelector('.settings-worktree-create-hint')?.textContent).toContain(
      'Creating the worktree and running the startup script…',
    );
  });
});
