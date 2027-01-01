// @vitest-environment jsdom
// T89 DOM tests for the Move session dialog: loading → grouped project/root/
// worktree locations, the current location marked + disabled, first valid
// target preselected, confirm payload, running/busy/empty/load-error/Retry/
// warning/host-error states, Escape/backdrop cancel and the Tab focus trap.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { MoveTargets, SessionMovePreview } from '../contract';
import { MoveSessionModal } from '../components/MoveSessionModal';
import type { MoveWorktreeAccess } from '../components/MoveWorktree';
import { setFieldValue } from '../lib/fieldEdit';
import { MOVE_HISTORY_NOTE, MOVE_NO_TARGETS_MESSAGE, type MoveLoss } from '../lib/moveSession';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const A = '/work/aurora';
const A_WT = '/work/aurora-wt';
const B = '/work/borealis';
const B_WT = '/work/build/borealis-side';

const TARGETS: MoveTargets = {
  session_id: 'session-1',
  workspace_path: A,
  groups: [
    {
      project_path: A,
      project_name: 'aurora',
      is_current: true,
      is_active: true,
      locations: [
        { path: A, name: 'aurora', kind: 'root', branch: null, is_current: true, is_active: true },
        {
          path: A_WT,
          name: 'aurora-wt',
          kind: 'worktree',
          branch: 'truongcode/fix',
          is_current: false,
          is_active: false,
        },
      ],
    },
    {
      project_path: B,
      project_name: 'borealis',
      is_current: false,
      is_active: false,
      locations: [
        { path: B, name: 'borealis', kind: 'root', branch: null, is_current: false, is_active: false },
        {
          path: B_WT,
          name: 'borealis-side',
          kind: 'worktree',
          branch: 'truongcode/side',
          is_current: false,
          is_active: false,
        },
      ],
    },
  ],
  warnings: [],
};

function preview(path: string): SessionMovePreview {
  return {
    session_id: TARGETS.session_id, review_id: 'review-' + path, title: 'Harden the runner',
    source: A, destination: path, workers: 2, snapshots: 4,
    branch: TARGETS.groups.flatMap((group) => group.locations).find((loc) => loc.path === path)?.branch ?? null,
  };
}

const ONLY_CURRENT: MoveTargets = {
  session_id: 'session-1',
  workspace_path: A,
  groups: [
    {
      project_path: A,
      project_name: 'aurora',
      is_current: true,
      is_active: true,
      locations: [
        { path: A, name: 'aurora', kind: 'root', branch: null, is_current: true, is_active: true },
      ],
    },
  ],
  warnings: [],
};

interface Harness {
  root: Root;
  container: HTMLDivElement;
  onCancel: ReturnType<typeof vi.fn>;
  onConfirm: ReturnType<typeof vi.fn>;
  loadTargets: ReturnType<typeof vi.fn>;
  rerender: (patch: {
    running?: boolean;
    busy?: boolean;
    error?: string | null;
    workspacePath?: string;
    creation?: MoveWorktreeAccess;
    loss?: MoveLoss;
    reading?: boolean;
    sourceChanged?: boolean;
  }) => void;
}

const harnesses: Harness[] = [];

function renderModal(
  options: {
    running?: boolean;
    busy?: boolean;
    error?: string | null;
    workspacePath?: string;
    creation?: MoveWorktreeAccess;
    loss?: MoveLoss;
    reading?: boolean;
    sourceChanged?: boolean;
    loadTargets?: () => Promise<MoveTargets>;
    proposal?: { session_id: string; request_id: string; destination: string };
    prepare?: (id: string, path: string, proposalId?: string) => Promise<SessionMovePreview>;
    discard?: (token: string) => Promise<void>;
  } = {},
): Harness {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  const onCancel = vi.fn();
  const onConfirm = vi.fn();
  const prepare = options.prepare ?? (async (_: string, path: string) => preview(path));
  const discard = options.discard ?? (async () => undefined);
  const loadTargets = vi.fn(options.loadTargets ?? (async () => TARGETS));
  let current = {
    running: options.running ?? false,
    busy: options.busy ?? false,
    error: options.error ?? null,
    workspacePath: options.workspacePath ?? A,
    creation: options.creation,
    loss: options.loss,
    reading: options.reading,
    sourceChanged: options.sourceChanged,
  };
  const render = (patch: Partial<typeof current> = {}) => {
    current = { ...current, ...patch };
    act(() => {
      root.render(
        createElement(MoveSessionModal, {
          sessionId: TARGETS.session_id,
          proposal: options.proposal,
          sessionTitle: 'Harden the runner',
          prepare,
          discard,
          workspacePath: current.workspacePath,
          creation: current.creation,
          loss: current.loss,
          reading: current.reading,
          sourceChanged: current.sourceChanged,
          running: current.running,
          busy: current.busy,
          error: current.error,
          loadTargets,
          onCancel,
          onConfirm,
        }),
      );
    });
  };
  render();
  const harness: Harness = {
    root,
    container,
    onCancel,
    onConfirm,
    loadTargets,
    rerender: (patch) => render(patch),
  };
  harnesses.push(harness);
  return harness;
}

async function flush(times = 5) {
  for (let index = 0; index < times; index += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

function dialog(): HTMLElement {
  const element = document.querySelector<HTMLElement>('[data-testid="move-session-dialog"]');
  if (element === null) throw new Error('move dialog not found');
  return element;
}

function confirmButton(): HTMLButtonElement {
  return document.querySelector<HTMLButtonElement>('[data-testid="move-session-confirm"]')!;
}

function cancelButton(): HTMLButtonElement {
  return document.querySelector<HTMLButtonElement>('[data-testid="move-session-cancel"]')!;
}

function retryButton(): HTMLButtonElement | null {
  return document.querySelector<HTMLButtonElement>('[data-testid="move-session-retry"]');
}

function rows(): HTMLElement[] {
  return Array.from(document.querySelectorAll<HTMLElement>('[data-testid="move-target-row"]'));
}

function row(path: string): HTMLElement {
  const match = rows().find((candidate) => candidate.dataset.locationPath === path);
  if (match === undefined) throw new Error(`target row ${path} not found`);
  return match;
}

function radio(path: string): HTMLInputElement {
  return row(path).querySelector<HTMLInputElement>('input[type="radio"]')!;
}

function click(element: HTMLElement) {
  act(() => {
    element.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  });
}

function press(key: string, options: KeyboardEventInit = {}) {
  act(() => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options }));
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

beforeEach(() => {
  document.body.innerHTML = '';
});

afterEach(() => {
  for (const harness of harnesses.splice(0)) {
    act(() => harness.root.unmount());
    harness.container.remove();
  }
  document.body.innerHTML = '';
  vi.restoreAllMocks();
});

describe('MoveSessionModal — loading, locations and confirm', () => {
  it('shows the loading state, then groups project roots and worktrees with the current location marked and disabled', async () => {
    const pending = deferred<MoveTargets>();
    const harness = renderModal({ loadTargets: () => pending.promise });
    expect(harness.container.querySelector('[data-testid="move-session-loading"]')?.textContent).toContain(
      'Loading workspaces and worktrees…',
    );
    expect(confirmButton().disabled).toBe(true);
    expect(harness.loadTargets).toHaveBeenCalledTimes(1);

    await act(async () => {
      pending.resolve(TARGETS);
      await pending.promise;
    });
    await flush();

    const panel = dialog();
    expect(panel.getAttribute('role')).toBe('dialog');
    expect(panel.getAttribute('aria-modal')).toBe('true');
    expect(panel.getAttribute('aria-labelledby')).toBe('move-session-title');
    expect(panel.getAttribute('aria-describedby')).toContain('move-session-note');
    expect(document.querySelector('#move-session-title')?.textContent).toBe('Move session');
    expect(document.querySelector('#move-session-desc')?.textContent).toContain(
      'Harden the runner',
    );
    expect(document.querySelector('#move-session-note')?.textContent).toBe(MOVE_HISTORY_NOTE);
    expect(harness.container.querySelector('.move-session-current-path')?.textContent).toContain(A);

    const groups = Array.from(document.querySelectorAll<HTMLElement>('[data-testid="move-target-group"]'));
    expect(groups.map((group) => group.dataset.projectPath)).toEqual([A, B]);
    expect(groups[0]?.textContent).toContain('aurora');
    expect(groups[0]?.textContent).toContain('Current project');
    expect(groups[1]?.textContent).toContain('borealis');
    expect(groups[1]?.textContent).not.toContain('Current project');

    expect(rows().map((element) => element.dataset.locationPath)).toEqual([A, A_WT, B, B_WT]);
    // The session's current location is visible, marked Current and disabled.
    const currentRow = row(A);
    expect(currentRow.dataset.locationCurrent).toBe('true');
    expect(currentRow.textContent).toContain('Current');
    expect(currentRow.textContent).toContain('Project root');
    expect(radio(A).disabled).toBe(true);
    expect(radio(A).checked).toBe(false);
    // Worktree rows carry their kind + branch; project B shows its root.
    expect(row(A_WT).dataset.locationKind).toBe('worktree');
    expect(row(A_WT).textContent).toContain('Worktree · truongcode/fix');
    expect(row(A_WT).textContent).toContain(A_WT);
    expect(row(B).dataset.locationKind).toBe('root');
    expect(row(B_WT).textContent).toContain('Worktree · truongcode/side');

    // First selectable target is preselected + focused for keyboard picking.
    expect(radio(A_WT).checked).toBe(true);
    expect(document.activeElement).toBe(radio(A_WT));
    expect(confirmButton().disabled).toBe(false);
    expect(confirmButton().textContent).toContain('Move session');
    expect(confirmButton().dataset.targetPath).toBe(A_WT);
    expect(confirmButton().getAttribute('title')).toBe('Move session to aurora-wt');
  });

  it('confirms with the selected target path and updates the payload when another location is picked', async () => {
    const harness = renderModal();
    await flush();
    expect(radio(A_WT).checked).toBe(true);

    // Pick the other project's worktree.
    act(() => {
      radio(B_WT).click();
    });
    await flush();
    expect(radio(B_WT).checked).toBe(true);
    expect(radio(A_WT).checked).toBe(false);
    expect(confirmButton().dataset.targetPath).toBe(B_WT);
    expect(confirmButton().getAttribute('title')).toBe('Move session to borealis-side');
    click(confirmButton());
    expect(harness.onConfirm).toHaveBeenCalledTimes(1);
    expect(harness.onConfirm).toHaveBeenCalledWith(B_WT, 'review-' + B_WT);
    expect(harness.onCancel).not.toHaveBeenCalled();

    // Pick a project root and confirm it too.
    act(() => {
      radio(B).click();
    });
    await flush();
    click(confirmButton());
    expect(harness.onConfirm).toHaveBeenCalledTimes(2);
    expect(harness.onConfirm).toHaveBeenLastCalledWith(B, 'review-' + B);
  });

  it('cancels via Cancel, Escape and backdrop click while idle', async () => {
    const harness = renderModal();
    await flush();
    click(cancelButton());
    expect(harness.onCancel).toHaveBeenCalledTimes(1);

    press('Escape');
    expect(harness.onCancel).toHaveBeenCalledTimes(2);

    const backdrop = harness.container.querySelector<HTMLElement>('.modal-backdrop');
    act(() => {
      backdrop?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    });
    expect(harness.onCancel).toHaveBeenCalledTimes(3);
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });
});

describe('MoveSessionModal — running, busy and error states', () => {
  it('disables every target and confirm with the Stop-the-turn hint while the session runs', async () => {
    const harness = renderModal({ running: true });
    await flush();
    const hint = harness.container.querySelector('[data-testid="move-session-running"]');
    expect(hint?.textContent).toBe('Stop the turn before moving');
    for (const path of [A, A_WT, B, B_WT]) {
      expect(radio(path).disabled, path).toBe(true);
    }
    const confirm = confirmButton();
    expect(confirm.disabled).toBe(true);
    expect(confirm.getAttribute('title')).toBe('Stop the turn before moving');
    click(confirm);
    expect(harness.onConfirm).not.toHaveBeenCalled();
    // Cancel remains available; the dialog stays dismissible.
    expect(cancelButton().disabled).toBe(false);
    press('Escape');
    expect(harness.onCancel).toHaveBeenCalledTimes(1);
    // The host's own busy refusal is shown inline if it races the dialog open.
    harness.rerender({ running: true, error: 'Turn is running. Stop it first, then move the session.' });
    await flush();
    expect(
      harness.container.querySelector('[data-testid="move-session-error"]')?.textContent,
    ).toContain('Turn is running. Stop it first, then move the session.');
  });

  it('locks both actions and ignores Escape/backdrop while the move IPC is in flight', async () => {
    const harness = renderModal({ busy: true });
    await flush();
    expect(confirmButton().disabled).toBe(true);
    expect(confirmButton().textContent).toContain('Moving…');
    expect(cancelButton().disabled).toBe(true);
    for (const path of [A, A_WT, B, B_WT]) {
      expect(radio(path).disabled, path).toBe(true);
    }
    const backdrop = harness.container.querySelector<HTMLElement>('.modal-backdrop');
    press('Escape');
    act(() => {
      backdrop?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    });
    expect(harness.onCancel).not.toHaveBeenCalled();
    click(confirmButton());
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });

  it('keeps the dialog open with the host error inline and allows another attempt', async () => {
    const harness = renderModal({
      error: 'Cannot move the session to `/work/aurora-wt`: it is not a known project workspace or worktree.',
    });
    await flush();
    const banner = harness.container.querySelector<HTMLElement>('[data-testid="move-session-error"]');
    expect(banner?.getAttribute('role')).toBe('alert');
    expect(banner?.textContent).toContain('not a known project workspace or worktree');
    // Still usable: the user can pick another target and retry.
    expect(confirmButton().disabled).toBe(false);
    harness.rerender({ error: null });
    await flush();
    expect(harness.container.querySelector('[data-testid="move-session-error"]')).toBeNull();
    click(confirmButton());
    expect(harness.onConfirm).toHaveBeenCalledWith(A_WT, 'review-' + A_WT);
  });

  it('shows the empty state and keeps confirm disabled when only the current location exists', async () => {
    const harness = renderModal({ loadTargets: async () => ONLY_CURRENT });
    await flush();
    const empty = harness.container.querySelector<HTMLElement>('[data-testid="move-session-empty"]');
    expect(empty?.textContent).toContain(MOVE_NO_TARGETS_MESSAGE);
    expect(harness.container.querySelector('[data-testid="move-session-groups"]')).toBeNull();
    expect(confirmButton().disabled).toBe(true);
    click(confirmButton());
    expect(harness.onConfirm).not.toHaveBeenCalled();
    // Cancel and Escape still work; no radio is rendered.
    press('Escape');
    expect(harness.onCancel).toHaveBeenCalledTimes(1);
  });
});

describe('MoveSessionModal — load failure, Retry and warnings', () => {
  it('shows the load error with focus on Retry and recovers when Retry succeeds', async () => {
    let calls = 0;
    const harness = renderModal({
      loadTargets: async () => {
        calls += 1;
        if (calls === 1) throw new Error('Git unavailable');
        return TARGETS;
      },
    });
    await flush();
    const error = harness.container.querySelector<HTMLElement>('[data-testid="move-session-load-error"]');
    expect(error?.getAttribute('role')).toBe('alert');
    expect(error?.textContent).toContain('Could not load move locations: Git unavailable');
    expect(confirmButton().disabled).toBe(true);
    expect(document.activeElement).toBe(retryButton());
    expect(harness.loadTargets).toHaveBeenCalledTimes(1);

    click(retryButton()!);
    expect(harness.loadTargets).toHaveBeenCalledTimes(2);
    expect(
      harness.container.querySelector('[data-testid="move-session-loading"]')?.textContent,
    ).toContain('Loading workspaces and worktrees…');
    await flush();
    expect(harness.container.querySelector('[data-testid="move-session-load-error"]')).toBeNull();
    expect(rows()).toHaveLength(4);
    expect(radio(A_WT).checked).toBe(true);
    expect(confirmButton().disabled).toBe(false);
  });

  it('shows non-fatal worktree warnings with Retry while keeping valid roots selectable', async () => {
    let calls = 0;
    const harness = renderModal({
      loadTargets: async () => {
        calls += 1;
        if (calls === 1) {
          return {
            ...TARGETS,
            warnings: ['Could not list worktrees for `/work/aurora`: Git was not found.'],
          };
        }
        return TARGETS;
      },
    });
    await flush();
    const warning = harness.container.querySelector<HTMLElement>('[data-testid="move-session-warning"]');
    expect(warning?.textContent).toContain('Some worktrees could not be listed');
    expect(warning?.textContent).toContain('Git was not found.');
    expect(retryButton()).not.toBeNull();
    // Targets still render and can be confirmed despite the warning.
    expect(rows()).toHaveLength(4);
    expect(confirmButton().disabled).toBe(false);

    click(retryButton()!);
    await flush();
    expect(harness.container.querySelector('[data-testid="move-session-warning"]')).toBeNull();
    expect(harness.loadTargets).toHaveBeenCalledTimes(2);
  });
});

describe('MoveSessionModal — keyboard and focus trap', () => {
  it('visits the selected checkout and all enabled actions without leaving its label clipped', async () => {
    const harness = renderModal();
    await flush();
    const last = radio(B_WT);
    const reveal = vi.fn();
    Object.defineProperty(last.closest('.move-target-row')!, 'scrollIntoView', { value: reveal });
    act(() => { last.focus(); last.click(); });
    await flush();
    expect(last.checked).toBe(true);
    expect(reveal).toHaveBeenCalledWith({ block: 'nearest', inline: 'nearest' });
    reveal.mockClear();
    for (const next of [cancelButton(), confirmButton(), last]) {
      press('Tab');
      expect(document.activeElement).toBe(next);
      expect(last.checked).toBe(true);
      expect(radio(A_WT).checked).toBe(false);
    }
    expect(reveal).toHaveBeenCalled();
    for (const previous of [confirmButton(), cancelButton(), last]) {
      press('Tab', { shiftKey: true });
      expect(document.activeElement).toBe(previous);
    }
    expect(harness.onConfirm).not.toHaveBeenCalled();
    expect(harness.onCancel).not.toHaveBeenCalled();
  });

  it('reveals the selected checkout after a move error without taking focus from the action', async () => {
    const harness = renderModal();
    await flush();
    const selected = radio(A_WT);
    const reveal = vi.fn();
    const action = cancelButton();
    const visible = vi.fn();
    Object.defineProperty(selected.closest('.move-target-row')!, 'scrollIntoView', { value: reveal });
    Object.defineProperty(action, 'scrollIntoView', { value: visible });
    action.focus();
    const error = 'Could not verify the destination ' + 'worktree/'.repeat(32);
    harness.rerender({ error });
    await flush();
    expect(dialog().querySelector('[role="alert"]')?.textContent).toBe(error);
    expect(reveal).toHaveBeenCalledWith({ block: 'nearest', inline: 'nearest' });
    expect(visible).toHaveBeenCalledWith({ block: 'nearest', inline: 'nearest' });
    expect(document.activeElement).toBe(action);
    expect(selected.checked).toBe(true);
    press('Tab');
    expect(document.activeElement).toBe(confirmButton());
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });

  it('keeps the destination and actions visible when the failed move refreshes its title', async () => {
    const next = deferred<SessionMovePreview>();
    let reads = 0;
    const harness = renderModal({ prepare: async (_id, path) => ++reads === 1 ? preview(path) : next.promise });
    await flush();
    const reveal = vi.fn();
    const visible = vi.fn();
    Object.defineProperty(radio(A_WT).closest('.move-target-row')!, 'scrollIntoView', { value: reveal });
    Object.defineProperty(cancelButton(), 'scrollIntoView', { value: visible });
    harness.rerender({ busy: true });
    dialog().focus();
    harness.rerender({ busy: false, error: 'Could not move to this checkout' });
    await flush();
    expect(confirmButton().disabled).toBe(true);
    reveal.mockClear();
    visible.mockClear();
    next.resolve({ ...preview(A_WT), title: 'M'.repeat(120) });
    await flush();
    expect(reveal).toHaveBeenCalled();
    expect(visible).toHaveBeenCalled();
    expect(document.activeElement).toBe(dialog());
    expect(confirmButton().disabled).toBe(false);
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });

  it('reveals the focused checkout again after its reviewed title changes the available list height', async () => {
    const next = deferred<SessionMovePreview>();
    const harness = renderModal({ prepare: async (_id, path) => path === B_WT ? next.promise : preview(path) });
    await flush();
    const last = radio(B_WT);
    const reveal = vi.fn();
    Object.defineProperty(last.closest('.move-target-row')!, 'scrollIntoView', { value: reveal });
    act(() => { last.focus(); last.click(); });
    await flush();
    expect(confirmButton().disabled).toBe(true);
    reveal.mockClear();
    next.resolve({ ...preview(B_WT), title: 'M'.repeat(120) });
    await flush();
    expect(reveal).toHaveBeenCalledWith({ block: 'nearest', inline: 'nearest' });
    expect(last.checked).toBe(true);
    expect(document.activeElement).toBe(last);
    expect(confirmButton().disabled).toBe(false);
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });

  it('keeps Cancel reachable while a target reload or a fresh review is pending', async () => {
    const reload = deferred<MoveTargets>();
    const next = deferred<SessionMovePreview>();
    let reads = 0;
    const harness = renderModal({
      loadTargets: async () => ++reads === 1 ? { ...TARGETS, warnings: ['Refresh the locations'] } : reload.promise,
      prepare: async (_id, path) => reads === 1 ? preview(path) : next.promise,
    });
    await flush();
    const retry = retryButton()!;
    press('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(retry);
    click(retry);
    expect(document.activeElement).toBe(cancelButton());
    press('Tab');
    expect(document.activeElement).toBe(cancelButton());
    reload.resolve(TARGETS);
    await flush();
    expect(confirmButton().disabled).toBe(true);
    press('Tab');
    expect(document.activeElement).toBe(radio(A_WT));
    press('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(cancelButton());
    next.resolve(preview(A_WT));
    await flush();
    expect(document.activeElement).toBe(cancelButton());
    press('Tab');
    expect(document.activeElement).toBe(confirmButton());
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });

  it('leaves composition and modified keys alone and ignores a held Escape', async () => {
    const harness = renderModal();
    await flush();
    const target = document.activeElement;
    for (const modifiers of [{ isComposing: true }, { ctrlKey: true }, { altKey: true }, { metaKey: true }]) {
      press('Tab', modifiers);
      press('Escape', modifiers);
    }
    press('Escape', { repeat: true });
    press('Escape', { shiftKey: true });
    expect(harness.onCancel).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(target);
    press('Escape');
    expect(harness.onCancel).toHaveBeenCalledOnce();
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });

  it('wraps Tab/Shift+Tab inside the dialog and skips disabled controls', async () => {
    renderModal();
    await flush();
    const focusables = Array.from(
      dialog().querySelectorAll<HTMLElement>(
        'button:not([disabled]), input:not([disabled]), [href], select:not([disabled]), textarea:not([disabled])',
      ),
    );
    const first = focusables[0]!;
    const last = focusables[focusables.length - 1]!;
    expect(first).toBe(radio(A_WT));
    expect(last).toBe(confirmButton());
    expect(focusables).not.toContain(radio(A));

    last.focus();
    press('Tab');
    expect(document.activeElement).toBe(first);

    first.focus();
    press('Tab', { shiftKey: true });
    expect(document.activeElement).toBe(last);

    // A middle control lets the browser handle Tab normally (no preventDefault).
    const middle = focusables.find((element) => element !== first && element !== last)!;
    middle.focus();
    const event = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
    act(() => {
      window.dispatchEvent(event);
    });
    expect(event.defaultPrevented).toBe(false);
  });

  it('uses a dialog (not alertdialog) with the snapshot note and no destructive styling', async () => {
    renderModal();
    await flush();
    expect(document.querySelector('[role="alertdialog"]')).toBeNull();
    expect(dialog().textContent).toContain('Snapshot history resets');
    expect(dialog().textContent).toContain('never restored into the new workspace');
    expect(confirmButton().className).toContain('button-primary');
    expect(confirmButton().className).not.toContain('button-danger');
  });
});

describe('Move session review ownership', () => {
  const proposal = { session_id: TARGETS.session_id, request_id: 'proposed', destination: B_WT };

  it.each(['manual', 'proposed'])('describes local notes and unsent quotes before a %s move', async origin => {
    const harness = renderModal(origin === 'proposed' ? { proposal, workspacePath: A } : {});
    await flush();
    const confirm = confirmButton();
    expect(confirm.disabled).toBe(false);
    expect(confirm.getAttribute('aria-describedby')?.split(' ')).toEqual(['move-session-impact', 'move-session-note']);
    const note = dialog().querySelector('#move-session-note')!;
    expect(note.textContent).toContain('Drafts lose unsent quotes and attachments');
    expect(note.textContent).toContain('Move back for file comments');
    expect(note.textContent).toContain('Review comments appear on matching lines');
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });

  it('limits an agent proposal to the reviewed worktree and starts focus on Cancel', async () => {
    const prepare = vi.fn(async (_: string, path: string) => preview(path));
    const harness = renderModal({ proposal, prepare });
    await flush();
    expect(rows().map((item) => item.dataset.locationPath)).toEqual([B_WT]);
    expect(dialog().textContent).toContain('Your agent suggested moving');
    expect(document.activeElement).toBe(cancelButton());
    expect(prepare).toHaveBeenCalledWith(TARGETS.session_id, B_WT, 'proposed');
    expect(confirmButton().disabled).toBe(false);
    expect(harness.onConfirm).not.toHaveBeenCalled();
    click(confirmButton());
    expect(harness.onConfirm).toHaveBeenCalledWith(B_WT, 'review-' + B_WT);
  });

  it.each(['other owner', 'missing', 'root', 'wrong workspace', 'ambiguous'] as const)(
    'never chooses a fallback checkout for a proposal with %s', async (reason) => {
      const prepare = vi.fn(async (_: string, path: string) => preview(path));
      const offer = { ...proposal };
      if (reason === 'other owner') offer.session_id = 'someone else';
      if (reason === 'missing') offer.destination = '/forgotten';
      if (reason === 'root') offer.destination = B;
      const harness = renderModal({
        proposal: offer, prepare,
        workspacePath: reason === 'wrong workspace' ? B : A,
        loadTargets: async () => reason === 'ambiguous'
          ? { ...TARGETS, groups: [...TARGETS.groups, ...TARGETS.groups] }
          : TARGETS,
      });
      await flush();
      expect(dialog().textContent).toContain('suggested checkout changed');
      expect(prepare).not.toHaveBeenCalled();
      expect(confirmButton().disabled).toBe(true);
      expect(harness.onConfirm).not.toHaveBeenCalled();
    });

  it('drops a late directory review and confirms only the visible revision and counts', async () => {
    const discard = vi.fn(async (_token: string) => {});
    let finish!: (value: SessionMovePreview) => void;
    const waiting = new Promise<SessionMovePreview>((resolve) => { finish = resolve; });
    const { onConfirm, container } = renderModal({
      prepare: async (_id, path) => path === A_WT ? waiting : { ...preview(path), workers: 1, snapshots: 1 },
      discard,
    });
    await flush();
    expect(confirmButton().disabled).toBe(true);
    click(confirmButton());
    expect(onConfirm).not.toHaveBeenCalled();
    act(() => radio(B).click());
    await flush();
    await act(async () => finish(preview(A_WT)));
    expect(discard).toHaveBeenCalledWith('review-' + A_WT);
    expect(container.querySelector('#move-session-impact')?.textContent).toContain('1 worker chat moves');
    expect(container.querySelector('#move-session-impact')?.textContent).toContain('1 undo point will be cleared');
    click(confirmButton());
    expect(onConfirm).toHaveBeenCalledExactlyOnceWith(B, 'review-' + B);
    await flush();
  });

  it.each([
    ['branch', { branch: 'different' }],
    ['source', { source: '/other-repo' }],
    ['directory', { destination: B_WT }],
    ['session', { session_id: 'unrelated' }],
    ['history', { snapshots: -1 }],
    ['review', { review_id: '' }],
  ])('refuses a mismatched %s until the user refreshes the review', async (_, changes) => {
    let first = true;
    const { onConfirm, container } = renderModal({
      prepare: async (_id, path) => first ? { ...preview(path), ...(changes as Partial<SessionMovePreview>) } : preview(path),
    });
    await flush();
    expect(confirmButton().disabled).toBe(true);
    click(confirmButton());
    expect(onConfirm).not.toHaveBeenCalled();
    first = false;
    click(container.querySelector<HTMLButtonElement>('#move-session-impact button')!);
    await flush();
    expect(confirmButton().disabled).toBe(false);
    expect(container.querySelector('#move-session-impact')?.textContent).toContain('4 undo points will be cleared');
  });

  it('releases the selected directory handle when the dialog closes', async () => {
    const discard = vi.fn(async (_token: string) => {});
    const harness = renderModal({ discard });
    await flush();
    act(() => harness.root.unmount());
    expect(discard).toHaveBeenCalledExactlyOnceWith('review-' + A_WT);
  });
});

describe('new worktree in the Move dialog', () => {
  const access: MoveWorktreeAccess = {
    list: { repo_root: A, repo_name: 'aurora', worktrees_dir: '/managed', branches: [], worktrees: [] },
    settings: null, loading: false, blocked: false, pending: false,
    refresh: async () => {}, create: async () => undefined,
  };
  const newButton = () => dialog().querySelector<HTMLButtonElement>('[data-testid="move-worktree-new"]');

  it('offers creation without another destination and traps keyboard focus on the creation step', async () => {
    const h = renderModal({ creation: access, loadTargets: async () => ONLY_CURRENT });
    await flush();
    click(newButton()!);
    expect(dialog().querySelector('#move-worktree-name')).toBe(document.activeElement);
    expect(dialog().textContent).toContain('Uncommitted edits stay');
    expect(confirmButton()).toBeNull();
    press('Tab', { shiftKey: true });
    expect(document.activeElement?.textContent).toContain('Refresh');
    press('Tab');
    expect(dialog().querySelector('#move-worktree-name')).toBe(document.activeElement);
    press('Escape', { isComposing: true });
    expect(h.onCancel).not.toHaveBeenCalled();
    press('Escape');
    expect(h.onCancel).toHaveBeenCalledOnce();
  });

  it('retires a pending move review and obtains a new one on Back', async () => {
    const held = deferred<SessionMovePreview>();
    const discard = vi.fn(async () => {});
    const prepare = vi.fn().mockReturnValueOnce(held.promise).mockResolvedValue({ ...preview(A_WT), review_id: 'new' });
    const h = renderModal({ creation: access, prepare, discard });
    await flush();
    click(newButton()!);
    held.resolve({ ...preview(A_WT), review_id: 'retired' });
    await flush();
    expect(discard).toHaveBeenCalledWith('retired');
    click(Array.from(dialog().querySelectorAll('button')).find(button => button.textContent === 'Back')!);
    await flush();
    expect(h.loadTargets).toHaveBeenCalledTimes(2);
    click(confirmButton());
    expect(h.onConfirm).toHaveBeenCalledWith(A_WT, 'new');
  });

  it('never adds checkout creation to an agent proposal', async () => {
    renderModal({ creation: access, proposal: { session_id: TARGETS.session_id, request_id: 'agent', destination: A_WT } });
    await flush();
    expect(newButton()).toBeNull();
    expect(rows()).toEqual([row(A_WT)]);
  });

  it('does not expose a late result or load a destination for a replacement owner', async () => {
    const commit = 'a'.repeat(40);
    const held = deferred<Awaited<ReturnType<MoveWorktreeAccess['create']>>>();
    const create = vi.fn(() => held.promise);
    const h = renderModal({ creation: {
      ...access, create, settings: { startup: '', config_path: A + '/opencode.toml' },
      list: {
        repo_root: A, repo_name: 'aurora', worktrees_dir: '/managed', branches: ['main'],
        creation: { id: 'aabbbbbb-1111-4111-8111-111111111119', head: commit, startup: '', branches: [['main', commit]] },
        worktrees: [{ path: A, name: 'aurora', branch: 'main', head: commit,
          is_current: true, is_main: true, detached: false, locked: false, prunable: false }],
      },
    } });
    await flush();
    click(newButton()!);
    const field = dialog().querySelector<HTMLInputElement>('#move-worktree-name')!;
    act(() => setFieldValue(field, 'ticket', 6));
    click(dialog().querySelector<HTMLButtonElement>('[data-testid="move-worktree-create"]')!);
    expect(create).toHaveBeenCalledWith('ticket', '');
    h.rerender({ workspacePath: B, creation: undefined });
    held.resolve({ workspace: A, repo: A, path: '/managed/ticket', branch: 'truongcode/ticket',
      name: 'ticket', commit, startup: 'private result', failed: false });
    await flush();
    expect(h.loadTargets).toHaveBeenCalledTimes(1);
    expect(h.onConfirm).not.toHaveBeenCalled();
    expect(dialog().textContent).not.toContain('private result');
    expect(dialog().textContent).not.toContain('/managed/ticket');
    expect(dialog().querySelector('input, select, [data-testid="move-session-confirm"]')).toBeNull();
    expect(dialog().querySelector('button')).toBe(document.activeElement);
  });

  it('locks pending creation and disables access after losing the active owner', async () => {
    const h = renderModal({ creation: access });
    await flush();
    click(newButton()!);
    h.rerender({ creation: { ...access, pending: true } });
    press('Escape');
    expect(h.onCancel).not.toHaveBeenCalled();
    expect(dialog().querySelector('button:enabled')).toBeNull();
    h.rerender({ creation: undefined });
    expect(dialog().textContent).toContain('active chat changed');
    expect(dialog().querySelectorAll('button:enabled')).toHaveLength(1);
    expect(dialog().querySelector('button:enabled')?.textContent).toBe('Cancel');
  });
});

describe('consent for unsent items', () => {
  const loss = { chat: { quotes: 1, attachments: 1 }, other: { quotes: 0, attachments: 0 } };
  const checkbox = () => dialog().querySelector<HTMLInputElement>('.move-session-loss input')!;
  const toggle = () => act(() => checkbox().click());

  it('requires fresh consent for another destination, a revised tray of the same size and a retry', async () => {
    const h = renderModal({ loss });
    await flush();
    expect(confirmButton().disabled).toBe(true);
    press('Tab');
    expect(document.activeElement).toBe(checkbox());
    toggle();
    expect(confirmButton().disabled).toBe(false);
    h.rerender({ loss: { ...loss } });
    expect(checkbox().checked).toBe(false);
    expect(confirmButton().disabled).toBe(true);
    toggle();
    act(() => radio(B).click());
    await flush();
    expect(checkbox().checked).toBe(false);
    expect(confirmButton().disabled).toBe(true);
    toggle();
    click(confirmButton());
    await flush();
    expect(h.onConfirm).toHaveBeenCalledWith(B, expect.any(String), undefined, loss);
    expect(checkbox().checked).toBe(false);
    expect(confirmButton().disabled).toBe(true);
  });

  it('holds confirmation during a read, allows Cancel and refuses an unrelated source', async () => {
    const h = renderModal({ loss, reading: true });
    await flush();
    expect(checkbox()).toBeNull();
    expect(confirmButton().disabled).toBe(true);
    expect(cancelButton().disabled).toBe(false);
    h.rerender({ reading: false, workspacePath: B });
    await flush();
    expect(checkbox()).toBeNull();
    expect(confirmButton().disabled).toBe(true);
    h.rerender({ sourceChanged: true });
    await flush();
    expect(dialog().textContent).toContain('active chat changed');
    expect(confirmButton()).toBeNull();
    expect(h.onConfirm).not.toHaveBeenCalled();
  });
});
