// @vitest-environment jsdom
// T36 DOM tests for the rewind confirmation dialog: copy, safe initial focus,
// Escape/Cancel/backdrop behavior, the disabled busy state and inline errors.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { RewindConfirmModal } from '../components/RewindConfirmModal';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const review = {
  ticket: '359485fd-9c1d-4135-9e00-7f38a7626730',
  removed_messages: 5,
  files: [
    { path: 'src/a b.rs', action: 'restore' }, { path: 'src/b.rs', action: 'recreate' },
    { path: 'src/c.rs', action: 'remove' }, { path: 'src/d.rs', action: 'absent' },
  ],
} satisfies import('../contract').SessionRewindPreview;
type Props = {
  busy: boolean;
  blocked: boolean;
  error: string | null;
  preparing?: boolean;
  preview?: typeof review | null;
};

interface Harness {
  root: Root;
  container: HTMLDivElement;
  onCancel: ReturnType<typeof vi.fn>;
  onConfirm: ReturnType<typeof vi.fn>;
  onReview: ReturnType<typeof vi.fn>;
  rerender: (props: Props) => void;
}

const harnesses: Harness[] = [];

function renderModal(initial: Props): Harness {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  const onCancel = vi.fn();
  const onConfirm = vi.fn();
  const onReview = vi.fn();
  const render = (props: Props) => {
    act(() => {
      root.render(
        createElement(RewindConfirmModal, {
          preview: review, preparing: false,
          ...props,
          onReview,
          onCancel,
          onConfirm,
        }),
      );
    });
  };
  render(initial);
  const harness: Harness = { root, container, onCancel, onConfirm, onReview, rerender: render };
  harnesses.push(harness);
  return harness;
}

function button(container: HTMLElement, label: string): HTMLButtonElement {
  const match = Array.from(container.querySelectorAll('button')).find(
    (candidate) => candidate.textContent?.trim() === label,
  );
  if (!match) throw new Error(`button ${label} not found`);
  return match;
}

function click(element: HTMLElement) {
  act(() => {
    element.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  });
}

async function flushMicrotasks() {
  await act(async () => {
    await Promise.resolve();
  });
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

describe('RewindConfirmModal', () => {
  it('renders the destructive confirmation copy and focuses Cancel first', async () => {
    const harness = renderModal({ busy: false, blocked: false, error: null });
    await flushMicrotasks();
    const dialog = harness.container.querySelector('[role="alertdialog"]');
    expect(dialog).not.toBeNull();
    expect(dialog?.getAttribute('aria-modal')).toBe('true');
    expect(dialog?.getAttribute('aria-labelledby')).toBe('rewind-message-title');
    expect(dialog?.getAttribute('aria-describedby')).toContain('rewind-message-desc');
    const title = harness.container.querySelector('#rewind-message-title');
    expect(title?.textContent).toBe('Rewind to this message?');
    expect(harness.container.querySelector('#rewind-message-desc')?.textContent).toBe(
      'This turn and all later messages will be removed.',
    );
    expect(harness.container.querySelector('#rewind-message-footnote')?.textContent).toContain(
      'cannot be undone',
    );
    expect(document.activeElement).toBe(button(harness.container, 'Cancel'));
    const confirm = button(harness.container, 'Rewind');
    expect(confirm.disabled).toBe(false);
    expect(confirm.className).toContain('button-danger');
  });

  it('confirms on Rewind and cancels on Cancel without cross-calling', async () => {
    const harness = renderModal({ busy: false, blocked: false, error: null });
    await flushMicrotasks();
    click(button(harness.container, 'Rewind'));
    expect(harness.onConfirm).toHaveBeenCalledTimes(1);
    expect(harness.onCancel).not.toHaveBeenCalled();

    click(button(harness.container, 'Cancel'));
    expect(harness.onCancel).toHaveBeenCalledTimes(1);
    expect(harness.onConfirm).toHaveBeenCalledTimes(1);
  });

  it('cancels on Escape and on a backdrop click, but not while a rewind is in flight', async () => {
    const harness = renderModal({ busy: false, blocked: false, error: null });
    await flushMicrotasks();
    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(harness.onCancel).toHaveBeenCalledTimes(1);

    const backdrop = harness.container.querySelector('.modal-backdrop');
    expect(backdrop).not.toBeNull();
    act(() => {
      backdrop?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    });
    expect(harness.onCancel).toHaveBeenCalledTimes(2);

    harness.rerender({ busy: true, blocked: false, error: null });
    await flushMicrotasks();
    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    act(() => {
      backdrop?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    });
    expect(harness.onCancel).toHaveBeenCalledTimes(2);
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });

  it('blocks Confirm with the busy refusal inline while a turn is running', async () => {
    const harness = renderModal({ busy: false, blocked: true, error: null });
    await flushMicrotasks();
    const confirm = button(harness.container, 'Rewind');
    expect(confirm.disabled).toBe(true);
    expect(confirm.getAttribute('title')).toBe('Turn is running. Stop it first, then rewind.');
    const status = harness.container.querySelector('.rewind-busy');
    expect(status?.textContent).toBe('Turn is running. Stop it first, then rewind.');
    click(confirm);
    expect(harness.onConfirm).not.toHaveBeenCalled();
    // Cancel stays available so the user can back out.
    expect(button(harness.container, 'Cancel').disabled).toBe(false);
    // Tab trapping still cycles among the enabled focusables (Cancel only).
    act(() => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }),
      );
    });
    expect(document.activeElement).toBe(button(harness.container, 'Cancel'));
  });

  it('shows a spinner and disables both actions while the rewind IPC runs', async () => {
    const harness = renderModal({ busy: true, blocked: false, error: null });
    await flushMicrotasks();
    const cancel = button(harness.container, 'Cancel');
    const working = button(harness.container, 'Rewinding…');
    expect(cancel.disabled).toBe(true);
    expect(working.disabled).toBe(true);
    expect(harness.container.querySelector('.rewind-busy')).toBeNull();
    expect(harness.container.textContent).toContain('Rewinding…');
  });

  it('never confirms a missing or preparing preview and shows an exact count for history-only changes', () => {
    const harness = renderModal({ busy: false, blocked: false, error: null, preparing: true, preview: null });
    const confirm = button(harness.container, 'Rewind');
    expect(confirm.disabled).toBe(true);
    click(confirm);
    expect(harness.onConfirm).not.toHaveBeenCalled();
    expect(harness.container.querySelector('[role=status]')?.textContent).toContain('Checking saved messages');
    harness.rerender({ busy: false, blocked: false, error: null, preview: null });
    expect(button(harness.container, 'Rewind').disabled).toBe(true);
    harness.rerender({ busy: false, blocked: false, error: null, preview: { ...review, files: [], removed_messages: 1 } });
    expect(harness.container.textContent).toContain('Permanently removes 1 saved message. No files will change.');
    expect(harness.container.querySelector('li')).toBeNull();
    expect(document.activeElement).toBe(button(harness.container, 'Cancel'));
  });

  it('lists every reviewed path and its exact impact, with no ticket or implicit confirmation', () => {
    const harness = renderModal({ busy: false, blocked: false, error: null });
    const { container } = harness;
    expect(container.querySelector('[role=status]')?.textContent).toBe('Permanently removes 5 saved messages.');
    expect(Array.from(container.querySelectorAll('li'), li =>
      [li.querySelector('span')?.textContent, li.querySelector('bdi')?.textContent],
    )).toEqual([['Overwrite', 'src/a b.rs'], ['Recreate', 'src/b.rs'], ['Delete', 'src/c.rs'], ['Keep absent', 'src/d.rs']]);
    expect(container.querySelector('ul')?.tabIndex).toBe(0);
    expect(container.textContent).toContain('Any current edits in those files may be lost.');
    expect(container.innerHTML).not.toContain(review.ticket);
    for (const init of [{ repeat: true }, { isComposing: true }]) {
      const key = new KeyboardEvent('keydown', { key: 'Enter', ...init, bubbles: true, cancelable: true });
      button(container, 'Rewind').dispatchEvent(key);
      expect(key.defaultPrevented).toBe(true);
    }
    expect(harness.onConfirm).not.toHaveBeenCalled();
  });

  it('keeps the dialog open with the inline error when the rewind fails', async () => {
    const harness = renderModal({
      busy: false,
      blocked: false,
      error: 'Could not rewind: workspace snapshot restore failed',
    });
    await flushMicrotasks();
    const alert = harness.container.querySelector('.error-banner[role="alert"]');
    expect(alert?.textContent).toBe('Could not rewind: workspace snapshot restore failed');
    // A failed commit requires a fresh review, never an automatic retry.
    expect(button(harness.container, 'Rewind').disabled).toBe(true);
    click(button(harness.container, 'Rewind'));
    expect(harness.onConfirm).not.toHaveBeenCalled();
    click(button(harness.container, 'Review again'));
    expect(harness.onReview).toHaveBeenCalledOnce();
    harness.rerender({ busy: false, blocked: false, error: null, preview: { ...review, ticket: review.ticket.replace(/0$/, '1') } });
    expect(button(harness.container, 'Rewind').disabled).toBe(false);
    click(button(harness.container, 'Rewind'));
    expect(harness.onConfirm).toHaveBeenCalledTimes(1);
    click(button(harness.container, 'Cancel'));
    expect(harness.onCancel).toHaveBeenCalledTimes(1);
  });
});
