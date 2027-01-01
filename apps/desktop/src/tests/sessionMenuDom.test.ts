// @vitest-environment jsdom
// T62 DOM tests: the row action menu for a cross-project session offers
// `Open session` first, explains the open-first policy for backend actions and
// keeps the local overlay actions available; same-workspace rows are unchanged.
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { SessionDto } from '../contract';
import { ContextMenu } from '../components/ContextMenu';
import { SessionMenu, SESSION_MENU_ID } from '../components/SessionMenu';
import { CROSS_PROJECT_MENU_NOTE } from '../lib/sessionActions';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type SessionMenuProps = ComponentProps<typeof SessionMenu>;

const SESSION: SessionDto = {
  id: 'b-1',
  parent_id: null,
  title: 'Borealis thread',
  mode: 'build',
  model_id: 'muse-ember-1.1',
  created_at: 1_800_000_000_000 - 60_000,
  updated_at: 1_800_000_000_000,
};

let container: HTMLDivElement;
let root: Root;
let anchor: HTMLButtonElement;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  anchor = document.createElement('button');
  anchor.type = 'button';
  anchor.textContent = '⋯';
  document.body.appendChild(anchor);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  anchor.remove();
  vi.restoreAllMocks();
});

function baseProps(overrides: Partial<SessionMenuProps> = {}): SessionMenuProps {
  return {
    anchor,
    session: SESSION,
    isActive: false,
    pinned: false,
    archived: false,
    unread: false,
    muted: false,
    hidden: false,
    crossProject: true,
    onClose: vi.fn(),
    onAction: vi.fn(),
    ...overrides,
  };
}

function render(overrides: Partial<SessionMenuProps> = {}) {
  const props = baseProps(overrides);
  act(() => {
    root.render(createElement(SessionMenu, props));
  });
  return props;
}

const menu = () => document.getElementById(SESSION_MENU_ID) as HTMLElement;
const items = () => Array.from(menu().querySelectorAll<HTMLButtonElement>('[data-session-action]'));
const actionIds = () => items().map((item) => item.getAttribute('data-session-action'));

describe('SessionMenu — cross-project row policy (T62)', () => {
  it('shows the row title, Open session first and the open-first note', () => {
    render();
    expect(menu().querySelector('.session-menu-title')?.textContent).toBe('Borealis thread');
    expect(menu().querySelector('.session-menu-meta')?.textContent).toContain('just now');
    expect(menu().querySelector('.session-menu-note')?.textContent).toBe(CROSS_PROJECT_MENU_NOTE);
    expect(actionIds()[0]).toBe('open');
    const open = items()[0]!;
    expect(open.querySelector('.project-menu-name')?.textContent).toBe('Open session');
    expect(open.getAttribute('title')).toContain('Switch to this session’s project');
    // Local overlay actions + copy stay available; backend actions stay in the
    // menu because they open the row's project first (not disabled).
    for (const id of ['pin', 'unread', 'mute', 'hide', 'copy-id', 'copy-title', 'copy-project']) {
      expect(actionIds()).toContain(id);
    }
    for (const id of ['rename', 'fork', 'save-json', 'save-markdown', 'delete']) {
      expect(items().find((item) => item.getAttribute('data-session-action') === id)?.disabled).toBe(
        false,
      );
    }
    // Delete remains the final, only danger item.
    expect(actionIds()[actionIds().length - 1]).toBe('delete');
    expect(menu().querySelectorAll('.session-menu-item.is-danger')).toHaveLength(1);
  });

  it('dispatches Open session and overlay actions to the shared handler', () => {
    const props = render();
    act(() => {
      items()[0]!.click();
    });
    expect(props.onAction).toHaveBeenCalledWith('open');
    const pin = items().find((item) => item.getAttribute('data-session-action') === 'pin')!;
    act(() => {
      pin.click();
    });
    expect(props.onAction).toHaveBeenLastCalledWith('pin');
    const unread = items().find((item) => item.getAttribute('data-session-action') === 'unread')!;
    act(() => {
      unread.click();
    });
    expect(props.onAction).toHaveBeenLastCalledWith('unread');
  });

  it('keeps the cross-project menu safe for subagent child rows (Open first, no top-level-only actions)', () => {
    render({ session: { ...SESSION, parent_id: 'b-parent', mode: 'explore' } });
    expect(actionIds()).toEqual([
      'open',
      'rename',
      'fork',
      'copy-id',
      'copy-title',
      'copy-project',
      'save-json',
      'save-markdown',
      'import-json',
      'delete',
    ]);
    expect(actionIds()).not.toContain('pin');
    expect(actionIds()).not.toContain('archive');
    expect(actionIds()).not.toContain('unread');
    expect(actionIds()).not.toContain('mute');
    expect(actionIds()).not.toContain('hide');
    expect(menu().querySelector('.session-menu-note')?.textContent).toBe(CROSS_PROJECT_MENU_NOTE);
  });

  it('offers a separate sanitized copy action only for the current workspace', () => {
    const props = render({ crossProject: false });
    const summary = items().find((item) => item.dataset.sessionAction === 'copy-summary')!;
    expect(summary.textContent).toContain('Copy sanitized summary');
    expect(summary.title).toContain('roles and part types only');
    act(() => summary.click());
    expect(props.onAction).toHaveBeenCalledExactlyOnceWith('copy-summary');
  });

  it('leaves the same-workspace row menu unchanged (no Open item, no note)', () => {
    render({ crossProject: false });
    expect(menu().querySelector('.session-menu-note')).toBeNull();
    expect(actionIds()[0]).toBe('rename');
    expect(actionIds()).not.toContain('open');
    expect(actionIds()).toContain('pin');
    expect(actionIds()).toContain('delete');
  });

  it('focuses Open session on mount and Escape asks the owner to restore focus', () => {
    const props = render();
    expect(document.activeElement).toBe(items()[0]);
    act(() => {
      document.activeElement!.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }),
      );
    });
    expect(props.onClose).toHaveBeenCalledWith(true);
  });

  it('supports right-click pointer mode with the same cross-project items', () => {
    render({ point: { x: 100, y: 120 } });
    expect(menu().getAttribute('data-pointer-mode')).toBe('true');
    expect(actionIds()[0]).toBe('open');
    expect(menu().querySelector('.session-menu-note')?.textContent).toBe(CROSS_PROJECT_MENU_NOTE);
  });

  it.each(['', '   ', 'New session - ' + new Date(SESSION.created_at).toISOString()])(
    'omits copy for an unnamed row %j in both menu positions', title => {
      for (const crossProject of [false, true]) {
        render({ session: { ...SESSION, title }, crossProject, point: crossProject ? { x: 40, y: 20 } : undefined });
        expect(actionIds()).not.toContain('copy-title');
        expect(actionIds()).toContain('copy-id');
        expect(actionIds()).toContain('copy-project');
        expect(actionIds().includes('copy-summary')).toBe(!crossProject);
      }
    },
  );

  it('keeps a fresh title action deliberate through held or composing keys', () => {
    const props = render({ session: { ...SESSION, title: 'Untitled' } });
    const item = menu().querySelector<HTMLButtonElement>('[data-session-action="copy-title"]')!;
    item.focus();
    for (const flags of [{ repeat: true }, { key: ' ', isComposing: true }, { keyCode: 229 }]) {
      const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...flags });
      act(() => { item.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
    }
    expect(props.onAction).not.toHaveBeenCalled();
    act(() => item.click());
    expect(props.onAction).toHaveBeenCalledExactlyOnceWith('copy-title');
  });
});

describe('SessionMenu — T78 background Stop', () => {
  it.each(['session', 'context'])('requires a new key press only on the %s Stop action', mode => {
    const stop = vi.fn();
    const onClose = vi.fn();
    if (mode === 'session') render({ running: true, onAction: () => stop(), onClose });
    else act(() => root.render(createElement(ContextMenu, {
      request: { id: 1, x: 10, y: 20, label: 'Actions', anchor, sections: [{ id: 'row', items: [
        { id: 'tab-stop', label: 'Stop turn', onSelect: stop },
        { id: 'other', label: 'Open', onSelect: vi.fn() },
      ] }] },
      onDismiss: onClose,
    })));
    const [target, other] = document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]');
    expect(target.textContent).toContain('Stop turn');
    const blocked = (button: HTMLButtonElement, init: KeyboardEventInit) => {
      const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...init });
      act(() => { button.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    act(() => target.focus());
    expect(blocked(target, { repeat: true })).toBe(true);
    expect(blocked(target, { key: ' ', isComposing: true })).toBe(true);
    expect(blocked(target, { keyCode: 229 })).toBe(true);
    expect(blocked(target, {})).toBe(false);
    expect(document.activeElement).toBe(target);
    expect(blocked(target, { key: 'ArrowDown', repeat: true })).toBe(true);
    expect(document.activeElement).toBe(other);
    expect(blocked(other, { repeat: true })).toBe(false);
    expect(stop).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    act(() => target.click());
    expect(stop).toHaveBeenCalledOnce();
  });

  it('offers Stop turn first for a running row (including cross-project) and dispatches stop', () => {
    const props = render({ running: true });
    expect(actionIds()[0]).toBe('stop');
    const stop = items()[0]!;
    expect(stop.querySelector('.project-menu-name')?.textContent).toBe('Stop turn');
    expect(stop.getAttribute('title')).toContain('Other sessions keep running');
    expect(stop.disabled).toBe(false);
    // Stop is a quiet action, not the destructive Delete treatment.
    expect(stop.classList.contains('is-danger')).toBe(false);
    expect(actionIds()[actionIds().length - 1]).toBe('delete');
    // Cross-project running rows keep Open session right after Stop (the stop
    // itself does not switch projects).
    expect(actionIds()[1]).toBe('open');
    act(() => stop.click());
    expect(props.onAction).toHaveBeenCalledWith('stop');
  });

  it('flips the item to Stopping… and shows the pending header flag', () => {
    render({ running: true, stopping: true });
    const stop = items()[0]!;
    expect(stop.querySelector('.project-menu-name')?.textContent).toBe('Stopping…');
    expect(stop.getAttribute('title')).toContain('other sessions keep running');
    expect(menu().querySelector('.session-menu-flag')?.textContent).toBe('Stopping…');
  });

  it('omits Stop turn for idle rows (existing menu shape unchanged)', () => {
    render();
    expect(actionIds()).not.toContain('stop');
    expect(actionIds()[0]).toBe('open');
    expect(menu().querySelector('.session-menu-flag')).toBeNull();
  });
});

describe('SessionMenu — T89 move to workspace/worktree', () => {
  it('shows an enabled Move to workspace… item on idle rows and dispatches move', () => {
    const props = render({ crossProject: false });
    const move = items().find((item) => item.getAttribute('data-session-action') === 'move');
    expect(move).toBeDefined();
    expect(move?.querySelector('.project-menu-name')?.textContent).toBe('Move to workspace…');
    expect(move?.disabled).toBe(false);
    expect(move?.getAttribute('aria-disabled')).toBeNull();
    expect(move?.querySelector('.session-menu-hint')).toBeNull();
    act(() => move?.click());
    expect(props.onAction).toHaveBeenCalledWith('move');
  });

  it('disables Move with the visible Stop-the-turn hint on a running row and never dispatches it', () => {
    const props = render({ running: true, crossProject: false });
    const move = items().find((item) => item.getAttribute('data-session-action') === 'move')!;
    expect(move.disabled).toBe(true);
    expect(move.getAttribute('aria-disabled')).toBe('true');
    expect(move.classList.contains('is-disabled')).toBe(true);
    expect(move.querySelector('.session-menu-hint')?.textContent).toBe(
      'Stop the turn before moving',
    );
    expect(move.getAttribute('title')).toBe('Stop the turn before moving');
    act(() => move.click());
    expect(props.onAction).not.toHaveBeenCalled();

    // Keyboard roving skips the disabled item entirely.
    const enabledIds = items()
      .filter((item) => !item.disabled)
      .map((item) => item.getAttribute('data-session-action'));
    expect(enabledIds).not.toContain('move');
    const visited: Array<string | null> = [];
    for (let step = 0; step < enabledIds.length; step += 1) {
      const active = document.activeElement;
      expect(active).toBeInstanceOf(HTMLButtonElement);
      visited.push(active?.getAttribute('data-session-action') ?? null);
      act(() => {
        (active as HTMLElement).dispatchEvent(
          new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }),
        );
      });
    }
    expect(visited).not.toContain('move');
    expect(new Set(visited)).toEqual(new Set(enabledIds));
  });

  it('keeps Move available on cross-project rows (it works directly) and omits it for children', () => {
    render({ crossProject: true, running: false });
    expect(actionIds()).toContain('move');
    act(() => root.unmount());
    root = createRoot(container);
    render({ session: { ...SESSION, parent_id: 'b-parent', mode: 'explore' } });
    expect(actionIds()).not.toContain('move');
  });
});

describe('menus while following streamed output', () => {
  for (const mode of ['session', 'context']) {
    it(mode + ' keeps an unrelated menu usable and closes on owner movement', () => {
      const transcript = document.createElement('div');
      transcript.className = 'workbench-scroll';
      document.body.appendChild(transcript);
      const close = vi.fn();
      try {
        if (mode === 'session') render({ point: { x: 10, y: 20 }, onClose: close });
        else act(() => root.render(createElement(ContextMenu, {
          request: { id: 1, x: 10, y: 20, label: 'Actions', anchor, sections: [] },
          onDismiss: close,
        })));
        const popup = document.querySelector('[role="menu"]')!;
        popup.dispatchEvent(new Event('scroll'));
        popup.dispatchEvent(new WheelEvent('wheel'));
        transcript.dispatchEvent(new Event('scroll'));
        expect(close).not.toHaveBeenCalled();
        transcript.dispatchEvent(new WheelEvent('wheel'));
        expect(close).toHaveBeenCalledTimes(1);
        transcript.appendChild(anchor);
        transcript.dispatchEvent(new Event('scroll'));
        expect(close).toHaveBeenCalledTimes(2);
        anchor.remove();
        transcript.dispatchEvent(new Event('scroll'));
        expect(close).toHaveBeenCalledTimes(3);
      } finally {
        transcript.remove();
      }
    });
  }
});

it('drops a detached result immediately, before the observer callback can run', async () => {
  const props = render({ point: { x: 10, y: 20 } });
  const action = items().find((item) => item.dataset.sessionAction === 'unread')!;
  await act(async () => {
    anchor.remove();
    action.click();
  });
  expect(props.onAction).not.toHaveBeenCalled();
  expect(props.onClose).toHaveBeenCalledWith(false);
});

it('dismisses an anchored menu when a result list unmounts without another shell render', async () => {
  const list = document.createElement('div');
  document.body.append(list);
  list.append(anchor);
  const props = render();
  await act(async () => list.remove());
  expect(props.onClose).toHaveBeenCalledWith(false);
  expect(props.onAction).not.toHaveBeenCalled();
});
