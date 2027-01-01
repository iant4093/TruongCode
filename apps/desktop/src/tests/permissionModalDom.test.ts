// @vitest-environment jsdom
// T60 DOM tests for the permission alertdialog: the three wire choices keep
// their order/shortcuts, "Accept all in this chat" is an extra secondary action
// (allow-once + switch the root chat to acceptAll), keyboard `c` triggers it,
// the current chat access mode is labelled, and failures keep the dialog open.
import { incompleteRemovals, removals } from './worktreeRemovalFixtures';
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PermissionModal } from '../components/PermissionModal';
import type { PermissionRequest } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const REQUEST: PermissionRequest = {
  id: '11111111-1111-4111-8111-111111111111',
  session_id: '22222222-2222-4222-8222-222222222222',
  action: 'edit',
  target: 'src/main.rs',
  description: 'Edit src/main.rs',
};

type DecisionResult = { ok: boolean; message?: string };

function key(key: string): void {
  act(() => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  });
}

describe('PermissionModal — T60 accept all in this chat', () => {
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

  interface Harness {
    onDecide: ReturnType<typeof vi.fn>;
    onAcceptAllInChat: ReturnType<typeof vi.fn>;
  }

  function render(options: {
    request?: PermissionRequest;
    originLabel?: string;
    accessMode?: 'ask' | 'acceptEdits' | 'acceptAll';
    onceOnly?: boolean;
    onDecide?: (decision: string) => Promise<DecisionResult>;
    onAcceptAllInChat?: (() => Promise<DecisionResult>) | null;
  } = {}): Harness {
    const onDecide = vi.fn(options.onDecide ?? (async () => ({ ok: true })));
    const onAcceptAllInChat = vi.fn(options.onAcceptAllInChat ?? (async () => ({ ok: true })));
    act(() => {
      root.render(
        createElement(PermissionModal, {
          request: options.request ?? REQUEST,
          originLabel: options.originLabel,
          accessMode: options.accessMode,
          onceOnly: options.onceOnly,
          onAcceptAllInChat:
            options.onAcceptAllInChat === null ? undefined : onAcceptAllInChat,
          onDecide: (decision) => onDecide(decision),
        }),
      );
    });
    return { onDecide, onAcceptAllInChat };
  }

  it.each([true, false])('keeps the permission trap while the modal owns focus return = %s', modalReturn => {
    const anchor = document.body.appendChild(document.createElement('input'));
    const onDecide = vi.fn(async () => ({ ok: true }));
    try {
      anchor.focus();
      act(() => root.render(createElement(PermissionModal, {
        request: REQUEST, onDecide, restoreFocus: modalReturn ? undefined : false,
      })));
      const dialog = container.querySelector('[role="alertdialog"]')!;
      expect(dialog.contains(document.activeElement)).toBe(true);
      key('Tab');
      expect(dialog.contains(document.activeElement)).toBe(true);
      act(() => root.render(null));
      expect(document.activeElement).toBe(modalReturn ? anchor : document.body);
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      anchor.remove();
    }
  });

  it('keeps step denial in the tab order and blocks hidden, repeated or modified activation', async () => {
    const onDecide = vi.fn(async () => ({ ok: true }));
    const deny = vi.fn(async () => ({ ok: true }));
    const denyStepReads = vi.fn(async () => ({ ok: true }));
    const onStop = vi.fn(async () => true);
    const check = async () => true;
    await act(async () => {
      root.render(createElement(PermissionModal, {
        request: { ...REQUEST, action: 'read', description: 'Read src/main.rs' },
        onDecide, onStop, reviewedDecline: { check, deny, denyStepReads }, feedback: { check, deny },
      }));
    });
    const step = container.querySelector<HTMLButtonElement>('.permission-step-reads')!;
    const note = container.querySelector<HTMLButtonElement>('.permission-note-trigger')!;
    const stop = container.querySelector<HTMLButtonElement>('.permission-stop')!;
    note.focus();
    key('Tab');
    expect(document.activeElement).toBe(step);
    key('Tab');
    expect(document.activeElement).toBe(stop);
    act(() => { stop.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true })); });
    expect(document.activeElement).toBe(step);
    for (const key of ['Enter', ' ']) {
      for (const state of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }, { altKey: true }, { shiftKey: true }]) {
        const event = new KeyboardEvent('keydown', { key, ...state, bubbles: true, cancelable: true });
        step.dispatchEvent(event);
        expect(event.defaultPrevented).toBe(true);
      }
    }
    await act(async () => {
      step.dispatchEvent(new MouseEvent('click', { ctrlKey: true, bubbles: true }));
      step.dispatchEvent(new MouseEvent('click', { detail: 2, bubbles: true }));
      step.parentElement!.hidden = true;
      step.click();
      step.parentElement!.hidden = false;
    });
    expect(denyStepReads).not.toHaveBeenCalled();
    expect(onDecide).not.toHaveBeenCalled();
    expect(onStop).not.toHaveBeenCalled();
    // The ordinary keyboard shortcut never takes the step action, even with it focused.
    await act(async () => { step.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    expect(deny).toHaveBeenCalledTimes(1);
    expect(denyStepReads).not.toHaveBeenCalled();
  });

  it('focuses a literal, scrollable file proposal, keeps the target visible and requires an explicit choice', () => {
    const target = 'src/view.tsx';
    const request: PermissionRequest = { ...REQUEST, target, description:
      'Proposed file change · Apply patch · Preview truncated\n@@ line 3\n- old\n+ <img src=x onerror=alert(1)>\n  tail' };
    const { onDecide } = render({ request });
    const body = container.querySelector<HTMLElement>('.permission-file-body')!;
    expect(document.activeElement).toBe(body);
    expect(body.getAttribute('aria-labelledby')).toBe('permission-preview');
    expect(container.querySelector('#permission-preview')?.textContent).toContain('Preview truncated');
    expect(container.querySelector('.permission-target')?.textContent).toBe(target);
    expect(body.querySelector('.diff-line-remove')?.textContent).toBe('- old');
    expect(body.querySelector('.diff-line-add')?.textContent).toBe('+ <img src=x onerror=alert(1)>');
    expect(body.querySelector('img')).toBeNull();
    for (const key of ['Enter', 'End', 'PageDown', 'ArrowDown']) {
      act(() => { body.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); });
    }
    expect(onDecide).not.toHaveBeenCalled();
    act(() => { body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true })); });
    const last = Array.from(container.querySelectorAll('button')).at(-1);
    expect(document.activeElement).toBe(last);
    act(() => { last?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true })); });
    expect(document.activeElement).toBe(body);
    act(() => { body.dispatchEvent(new KeyboardEvent('keydown', { key: 'y', bubbles: true, repeat: true })); });
    expect(onDecide).not.toHaveBeenCalled();
    act(() => { body.dispatchEvent(new KeyboardEvent('keydown', { key: 'n', bubbles: true })); });
    expect(onDecide).toHaveBeenCalledWith('deny');
  });

  it('shows an empty full-file proposal without guessing at existing disk contents', () => {
    render({ request: { ...REQUEST, description: 'Proposed file change · Write entire file (0 bytes)' } });
    expect(container.querySelector('.permission-file-body')?.textContent).toBe('Empty file');
  });

  it('expands only the visible edit and preserves the same target, proposal, line and focus', () => {
    const request = { ...REQUEST, description: 'Proposed file change · Truncated\n- before\n+ after' };
    const { onDecide, onAcceptAllInChat } = render({ request, accessMode: 'ask' });
    const dialog = container.querySelector<HTMLElement>('[role="alertdialog"]')!;
    const body = dialog.querySelector<HTMLElement>('pre')!;
    const size = dialog.querySelector<HTMLButtonElement>('.permission-review-size')!;
    const line = body.lastElementChild!;
    const rect = (top: number) => new DOMRect(10, top, 150, 18);
    body.getBoundingClientRect = () => rect(120);
    body.firstElementChild!.getBoundingClientRect = () => rect(94);
    line.getBoundingClientRect = () => rect(dialog.classList.contains('permission-reading') ? 151 : 112);
    body.scrollTop = 60;
    const press = (key: string, modifiers?: KeyboardEventInit, target: Element = body) => {
      const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...modifiers });
      act(() => { target.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    expect(size.getAttribute('aria-keyshortcuts')).toBe('Control+F');
    for (const modifier of [{ altKey: true }, { shiftKey: true }, { repeat: true }, { metaKey: true }, { isComposing: true }]) {
      press('f', { ctrlKey: true, ...modifier });
      expect(size.getAttribute('aria-expanded')).toBe('false');
    }
    expect(press('f', { ctrlKey: true }, document.body)).toBe(false);
    expect(press('f', { ctrlKey: true })).toBe(true);
    expect(size.getAttribute('aria-expanded')).toBe('true');
    expect(dialog.classList.contains('permission-reading')).toBe(true);
    expect(size.getAttribute('aria-controls')).toBe(body.id);
    expect(size.getAttribute('aria-keyshortcuts')).toContain('Escape');
    expect(size.querySelector('kbd')?.textContent).toBe('Esc');
    expect(dialog.querySelector('#permission-preview')?.textContent).toContain('Truncated');
    expect(dialog.querySelector('.permission-target')?.textContent).toBe(request.target);
    expect(dialog.querySelector('pre')).toBe(body);
    expect(document.activeElement).toBe(body);
    expect(body.scrollTop).toBe(99);
    expect(decisionButtons()).toEqual([]);
    expect(dialog.querySelector('.permission-foot')).toBeNull();
    for (const k of ['y', 'Y', 'a', 'n', 'c', 'Enter', ' ']) press(k);
    press('Tab');
    expect(document.activeElement).toBe(size);
    press('Tab', undefined, size);
    expect(document.activeElement).toBe(body);
    press('Escape', { repeat: true });
    expect(size.getAttribute('aria-expanded')).toBe('true');
    expect(press('Escape')).toBe(true);
    expect(size.getAttribute('aria-expanded')).toBe('false');
    expect(body.scrollTop).toBe(60);
    expect(document.activeElement).toBe(body);
    expect(decisionButtons().map(b => b.dataset.decision)).toEqual(['allow', 'allow_always', 'accept-all', 'deny']);
    expect(onDecide).not.toHaveBeenCalled();
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    press('n');
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
  });

  it('keeps the larger review with one proposal and does not pass a rapid answer through the toggle', () => {
    const request = { ...REQUEST, description: 'Proposed file change · File\n+ example' };
    const { onDecide } = render({ request });
    const toggle = container.querySelector<HTMLButtonElement>('.permission-review-size')!;
    const body = container.querySelector('pre')!;
    act(() => {
      toggle.click();
      body.dispatchEvent(new KeyboardEvent('keydown', { key: 'y', bubbles: true }));
      toggle.click();
    });
    expect(onDecide).not.toHaveBeenCalled();
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    act(() => toggle.click());
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    act(() => toggle.click());
    render({ request: { ...request, id: 'test-change', target: 'next.txt' } });
    expect(container.querySelector('.permission-reading')).toBeNull();
    expect(container.querySelector('.permission-target')?.textContent).toBe('next.txt');
    expect(onDecide).not.toHaveBeenCalled();
    render();
    expect(container.querySelector('.permission-review-size')).toBeNull();
  });

  it('keeps the stop control available during enlarged review and blocks duplicate answers', async () => {
    const request = { ...REQUEST, description: 'Proposed file change · File\n+ text' };
    const onStop = vi.fn(async () => false);
    const onDecide = vi.fn(async () => ({ ok: true }));
    act(() => root.render(createElement(PermissionModal, { request, onStop, onDecide })));
    const size = container.querySelector<HTMLButtonElement>('.permission-review-size')!;
    act(() => size.click());
    const stop = container.querySelector<HTMLButtonElement>('.permission-stop')!;
    expect(stop).toBeTruthy();
    await act(async () => { stop.click(); stop.click(); });
    expect(onStop).toHaveBeenCalledTimes(1);
    expect(onDecide).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(stop);
    expect(size.getAttribute('aria-expanded')).toBe('true');
  });

  function decisionButtons(): HTMLButtonElement[] {
    return Array.from(container.querySelectorAll<HTMLButtonElement>('button[data-decision]'));
  }

  describe('project rule preview', () => {
    const button = () => container.querySelector<HTMLButtonElement>('.permission-rule-trigger')!;
    const back = () => container.querySelector<HTMLButtonElement>('.permission-rule-back')!;
    const body = () => container.querySelector<HTMLPreElement>('.permission-rule-pattern')!;
    const displayed = '"src/a  [*][[]unit[]][?]\\t\\n\\u{202e} <img src=x> "';
    async function mountPreview(read: () => Promise<string | null>, onceOnly = false) {
      const onDecide = vi.fn(async () => ({ ok: true }));
      const onAcceptAllInChat = vi.fn(async () => ({ ok: true }));
      const onStop = vi.fn(async () => true);
      const previewRule = vi.fn(read);
      const feedback = { check: async () => true, deny: vi.fn(async () => ({ ok: true })) };
      await act(async () => root.render(createElement(PermissionModal, {
        request: REQUEST, feedback, onceOnly, previewRule, onDecide, onAcceptAllInChat, onStop,
      })));
      return { previewRule, onDecide, onAcceptAllInChat, onStop, feedback };
    }
    function press(key: string, options: KeyboardEventInit = {}) {
      const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
      act(() => { document.activeElement!.dispatchEvent(event); });
      return event.defaultPrevented;
    }
    function release(key: string) {
      act(() => { window.dispatchEvent(new KeyboardEvent('keyup', { key })); });
    }

    it('opens only on intent, reads the complete quoted rule and keeps every decision out of the reader', async () => {
      let resolve!: (value: string) => void;
      const { previewRule, onDecide, onAcceptAllInChat, onStop, feedback } =
        await mountPreview(() => new Promise<string>(done => { resolve = done; }));
      expect(button().getAttribute('aria-keyshortcuts')).toBe('P');
      for (const options of [{ repeat: true }, { isComposing: true }, { keyCode: 229 },
        { ctrlKey: true }, { altKey: true }, { shiftKey: true }, { metaKey: true }]) press('p', options);
      act(() => {
        button().dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 }));
        button().dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }));
      });
      const selection = document.getSelection()!;
      selection.selectAllChildren(container.querySelector('.permission-target')!);
      press('p');
      selection.removeAllRanges();
      expect(previewRule).not.toHaveBeenCalled();
      expect(press('p')).toBe(true);
      release('p');
      expect(container.textContent).toContain('Checking the current rule');
      expect(document.activeElement).toBe(body());
      expect(decisionButtons()).toEqual([]);
      for (const key of ['a', 'c', 'y', 'n', 'Enter', ' ']) press(key);
      press('g', { ctrlKey: true });
      press('Escape', { repeat: true });
      press('p', { repeat: true });
      expect(press('Tab')).toBe(true);
      expect(document.activeElement).toBe(back());
      await act(async () => resolve(displayed));
      expect(document.activeElement).toBe(back());
      expect(previewRule).toHaveBeenCalledTimes(1);
      expect(body().textContent).toBe(displayed);
      expect(body().getAttribute('role')).toBe('region');
      expect(container.querySelector('img')).toBeNull();
      expect(container.textContent).not.toContain(REQUEST.target);
      press('Tab', { shiftKey: true });
      expect(document.activeElement).toBe(body());
      Object.defineProperty(body(), 'scrollHeight', { value: 700 });
      expect(press('End')).toBe(true);
      expect(body().scrollTop).toBe(700);
      expect(press('Home')).toBe(true);
      expect(body().scrollTop).toBe(0);
      for (const key of ['y', 'n', 'a', 'c', 'Enter', ' ']) press(key);
      press('f', { ctrlKey: true });
      expect(body().textContent).toBe(displayed);
      expect(press('Escape')).toBe(true);
      expect(document.activeElement).toBe(button());
      expect(body()).toBeNull();
      expect(container.textContent).not.toContain(displayed);
      for (const key of ['a', 'c', 'y', 'n']) press(key);
      release('Escape');
      expect(onDecide).not.toHaveBeenCalled();
      expect(onAcceptAllInChat).not.toHaveBeenCalled();
      expect(onStop).not.toHaveBeenCalled();
      expect(feedback.deny).not.toHaveBeenCalled();
    });

    it('retires a cancelled read before a second visit and clears its pattern on blur', async () => {
      const pending: ((value: string) => void)[] = [];
      const { onDecide } = await mountPreview(() => new Promise<string>(resolve => pending.push(resolve)));
      act(() => button().click());
      act(() => back().click());
      expect(document.activeElement).toBe(button());
      act(() => button().click());
      await act(async () => pending[0]('"old"'));
      expect(container.textContent).not.toContain('"old"');
      await act(async () => pending[1](displayed));
      expect(body().textContent).toBe(displayed);
      act(() => { window.dispatchEvent(new Event('blur')); });
      expect(container.textContent).not.toContain(displayed);
      expect(container.textContent).toContain('Rule preview unavailable');
      expect(decisionButtons()).toEqual([]);
      press('p');
      release('p');
      expect(document.activeElement).toBe(button());
      expect(onDecide).not.toHaveBeenCalled();
    });

    it.each(['failure', 'missing', 'malformed'])('offers only Back after a %s and never shows raw errors', async state => {
      const { onDecide } = await mountPreview(async () => {
        if (state === 'failure') throw Error('private host details');
        return state === 'missing' ? null : 'private host details';
      });
      await act(async () => button().click());
      expect(container.textContent).toContain('Rule preview unavailable');
      expect(container.textContent).not.toContain('private host details');
      expect(Array.from(container.querySelectorAll('button'))).toEqual([back()]);
      press('a');
      act(() => back().click());
      expect(document.activeElement).toBe(button());
      expect(onDecide).not.toHaveBeenCalled();
    });

    it('never previews a one-time request even if the host can offer feedback', async () => {
      const { previewRule } = await mountPreview(async () => displayed, true);
      expect(button()).toBeNull();
      press('p');
      expect(previewRule).not.toHaveBeenCalled();
    });
  });

  it('starts at an overflowing target and tabs through the decisions without answering', () => {
    const request: PermissionRequest = {
      ...REQUEST, action: 'shell', target: "printf '  資料 🔎  '\n".repeat(90) + '[workdir: C:/project/dir]',
    };
    const height = vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(function (this: Element) {
      return this.classList.contains('permission-target') ? 1700 : 0;
    });
    try {
      const { onDecide, onAcceptAllInChat } = render({ request });
      const target = container.querySelector<HTMLElement>('.permission-target')!;
      const press = (key: string, options: KeyboardEventInit = {}) => {
        const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
        act(() => { document.activeElement!.dispatchEvent(event); });
        return event.defaultPrevented;
      };
      expect(document.activeElement).toBe(target);
      expect(target.textContent).toBe(request.target);
      expect(target.getAttribute('aria-label')).toBe('Permission target');
      expect(target.getAttribute('role')).toBe('region');
      expect(target.tabIndex).toBe(0);
      for (const modifier of [{ isComposing: true }, { keyCode: 229 }, { ctrlKey: true }, { shiftKey: true },
        { altKey: true }, { metaKey: true }]) expect(press('End', modifier)).toBe(false);
      expect(target.scrollTop).toBe(0);
      expect(press('End')).toBe(true);
      expect(target.scrollTop).toBeGreaterThan(0);
      expect(press('Home')).toBe(true);
      expect(target.scrollTop).toBe(0);
      for (const key of ['Enter', ' ', 'a', 'y', 'c', 'Escape']) press(key, { repeat: true });
      press('Tab', { shiftKey: true });
      expect(document.activeElement).toBe(decisionButtons().at(-1));
      press('Tab');
      expect(document.activeElement).toBe(target);
      press('Tab');
      expect(document.activeElement).toBe(decisionButtons()[0]);
      press('Tab', { shiftKey: true });
      expect(document.activeElement).toBe(target);
      press('End');
      render({ request: { ...request, id: 'next' } });
      expect(target.isConnected).toBe(false);
      expect(document.activeElement).toBe(container.querySelector('.permission-target'));
      expect(document.activeElement?.scrollTop).toBe(0);
      expect(onDecide).not.toHaveBeenCalled();
      expect(onAcceptAllInChat).not.toHaveBeenCalled();
    } finally {
      height.mockRestore();
    }
  });

  it('adds the wrapped path before a file proposal and leaves resize focus with the reader', () => {
    let clipped = false;
    const height = vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockImplementation(function (this: Element) {
      return clipped && this.classList.contains('permission-target') ? 420 : 0;
    });
    try {
      const request = { ...REQUEST, description: 'Proposed file change · Write file\n+ content' };
      const { onDecide } = render({ request });
      const target = container.querySelector<HTMLElement>('.permission-target')!;
      const body = container.querySelector('pre')!;
      expect(target.hasAttribute('tabindex')).toBe(false);
      expect(document.activeElement).toBe(body);
      clipped = true;
      act(() => { window.dispatchEvent(new Event('resize')); });
      expect(document.activeElement).toBe(body);
      expect(target.tabIndex).toBe(0);
      act(() => { body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, shiftKey: true })); });
      expect(document.activeElement).toBe(target);
      clipped = false;
      act(() => { window.dispatchEvent(new Event('resize')); });
      expect(target.getAttribute('tabindex')).toBe('-1');
      expect(document.activeElement).toBe(target);
      key('Tab');
      expect(document.activeElement).toBe(body);
      act(() => { window.dispatchEvent(new Event('resize')); });
      expect(target.hasAttribute('tabindex')).toBe(false);
      expect(document.activeElement).toBe(body);
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      height.mockRestore();
    }
  });

  it('describes an MCP action and its preview without changing the policy target or decisions', () => {
    const request: PermissionRequest = {
      ...REQUEST, action: 'mcp', target: 'Docs_search',
      description: 'Call “search” on “Docs” through an HTTP connection.\nSends 1 text value. Values are hidden.',
    };
    const { onDecide } = render({ request, accessMode: 'ask' });
    expect(container.querySelector('#permission-title')?.textContent).toBe('Allow this MCP action?');
    expect(container.querySelector('#permission-desc')?.textContent).toContain('server’s permissions');
    expect(container.querySelector('[role="alertdialog"]')?.getAttribute('aria-describedby'))
      .toBe('permission-desc permission-preview');
    expect(container.querySelector('#permission-preview')?.textContent).toBe(request.description);
    expect(container.querySelector('.permission-target')?.textContent).toBe(request.target);
    expect(decisionButtons().map((row) => row.dataset.decision)).toEqual(['allow', 'allow_always', 'accept-all', 'deny']);
    expect(onDecide).not.toHaveBeenCalled();
  });

  it.each([
    ['classify:openai/gpt-6-luna', 'OpenAI', 'GPT-6 Luna'],
    ['classify:google/gemini-decision-1', 'Google', 'Gemini Decision 1'],
    ['classify:google/gemini-decision-2', 'Google', 'Gemini Decision 2'],
  ])('explains billing and repeat approvals without showing supplied data for %s', (target, provider, model) => {
    const request: PermissionRequest = {
      ...REQUEST, action: 'subagent', target, description: 'Synthetic private details <img src=x>',
    };
    const { onDecide, onAcceptAllInChat } = render({ request, accessMode: 'ask' });
    expect(container.querySelector('[role="alertdialog"]')?.getAttribute('aria-describedby')).toBe('permission-desc');
    expect(container.querySelector('#permission-title')?.textContent).toBe('Allow a paid classification?');
    const summary = container.querySelector('#permission-desc')?.textContent;
    for (const part of [provider, model, 'text or JSON', 'bill separately']) expect(summary).toContain(part);
    expect(container.textContent).not.toContain('Synthetic private details');
    expect(container.querySelector('#permission-preview')).toBeNull();
    expect(container.querySelector('.permission-target')?.textContent).toBe(target);
    expect(container.querySelector('.permission-value')?.textContent).toContain('Subagent');
    const choices = decisionButtons();
    expect(choices.map((item) => item.dataset.decision)).toEqual(['allow', 'allow_always', 'deny']);
    expect(document.activeElement).toBe(choices[0]);
    expect(choices[1]?.textContent).toContain('Save approval for future paid classifications');
    expect(choices[1]?.textContent).toContain('this model in this project');
    expect(choices[2]?.textContent).toContain('Deny');
    expect(container.querySelector('[data-decision="accept-all"]')).toBeNull();
    expect(container.querySelector('.permission-foot')?.textContent).not.toContain('accept all in chat');
    expect(onDecide).not.toHaveBeenCalled();
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
  });

  it.each([['y', 'allow'], ['a', 'allow_always'], ['n', 'deny'], ['Escape', 'deny']])(
    'keeps the classification keyboard action %s single-use while waiting for confirmation', async (pressed, result) => {
      const request: PermissionRequest = {
        ...REQUEST, action: 'subagent', target: 'classify:google/gemini-decision-2',
      };
      const { onDecide, onAcceptAllInChat } = render({ request, accessMode: 'ask' });
      await act(async () => { key(pressed); key('a'); });
      expect(onDecide).toHaveBeenCalledExactlyOnceWith(result);
      expect(onAcceptAllInChat).not.toHaveBeenCalled();
    },
  );

  it('ignores the chat-wide shortcut even when Accept all is already active for a paid route', async () => {
    const request: PermissionRequest = {
      ...REQUEST, action: 'subagent', target: 'classify:google/gemini-decision-1',
    };
    const { onDecide, onAcceptAllInChat } = render({ request, accessMode: 'acceptAll' });
    expect(container.querySelector('[data-testid="permission-chat-access"]')).toBeNull();
    await act(async () => { key('c'); });
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    expect(onDecide).not.toHaveBeenCalled();
    await act(async () => { key('a'); });
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('allow_always');
  });

  it('keeps only immediate choices when the host requires one-time consent', async () => {
    const request: PermissionRequest = {
      ...REQUEST, action: 'subagent', target: 'classify:openai/gpt-6-luna',
    };
    const { onDecide, onAcceptAllInChat } = render({ request, onceOnly: true });
    expect(decisionButtons().map((item) => item.dataset.decision)).toEqual(['allow', 'deny']);
    expect(container.textContent).toContain('bill separately');
    expect(container.textContent).not.toContain('Save approval');
    await act(async () => { key('a'); key('c'); key('Escape'); });
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
  });

  it('keeps ordinary permission details intact for similarly named targets', () => {
    const request: PermissionRequest = {
      ...REQUEST, action: 'subagent', target: 'classify:google/gemini-decision-2/test', description: 'Ordinary details',
    };
    render({ request });
    expect(container.querySelector('#permission-title')?.textContent).toBe('Permission required');
    expect(container.querySelector('#permission-preview')?.textContent).toBe('Ordinary details');
    expect(container.textContent).not.toContain('bill separately');
    expect(container.textContent).toContain('Always allow for this target.');
  });

  it('announces the requesting chat and project even with a one-time review pending', async () => {
    const originLabel = 'Background chat #abcd…000002 · Another project';
    const request: PermissionRequest = {
      ...REQUEST, action: 'read', target: 'history://calls/previous', description: 'Review the requested text',
    };
    const { onDecide, onAcceptAllInChat } = render({ originLabel, request });
    const panel = container.querySelector('[role="alertdialog"]')!;
    expect(panel.getAttribute('aria-describedby')).toContain('permission-desc');
    expect(panel.querySelector('#permission-desc #permission-origin')?.textContent).toBe(originLabel);
    expect(decisionButtons().map(b => b.dataset.decision)).toEqual(['allow', 'deny']);
    expect(document.activeElement).toBe(decisionButtons()[0]);
    await act(async () => { key('a'); key('c'); });
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    expect(onDecide).not.toHaveBeenCalled();
    await act(async () => key('Escape'));
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
    expect(panel.querySelector('#permission-origin')?.textContent).toBe(originLabel);
    expect(decisionButtons().every(b => b.disabled)).toBe(true);
  });

  it('renders Deny / Allow once / Always allow / Accept all in a sensible order with access context', () => {
    render({ accessMode: 'ask' });
    expect(decisionButtons().map((button) => button.dataset.decision)).toEqual([
      'allow',
      'allow_always',
      'accept-all',
      'deny',
    ]);
    const acceptAll = container.querySelector<HTMLButtonElement>(
      'button[data-decision="accept-all"]',
    );
    expect(acceptAll?.textContent).toContain('Accept all in this chat');
    expect(acceptAll?.textContent).toContain('Deny rules still apply');
    expect(container.querySelector('[data-testid="permission-chat-access"]')?.textContent).toBe(
      'Ask',
    );
    // Focus starts on the primary Allow once choice, as before.
    expect(document.activeElement).toBe(
      container.querySelector<HTMLButtonElement>('button[data-decision="allow"]'),
    );
    // The footer advertises the extra shortcut without removing the old keys.
    expect(container.querySelector('.permission-foot')?.textContent).toContain('accept all in chat');
  });

  it('shows the root chat access mode when it is Accept edits or Accept all', () => {
    render({ accessMode: 'acceptEdits' });
    expect(container.querySelector('[data-testid="permission-chat-access"]')?.textContent).toBe(
      'Accept edits',
    );
    act(() => root.unmount());
    root = createRoot(container);
    render({ accessMode: 'acceptAll' });
    expect(container.querySelector('[data-testid="permission-chat-access"]')?.textContent).toBe(
      'Accept all',
    );
  });

  it('clicking Accept all in this chat calls only that action (not onDecide) and shows pending state', async () => {
    let resolveAccept!: (result: DecisionResult) => void;
    const pending = new Promise<DecisionResult>((resolve) => {
      resolveAccept = resolve;
    });
    const { onDecide, onAcceptAllInChat } = render({ onAcceptAllInChat: () => pending });
    const acceptAll = container.querySelector<HTMLButtonElement>(
      'button[data-decision="accept-all"]',
    );
    await act(async () => {
      acceptAll?.click();
    });
    expect(onAcceptAllInChat).toHaveBeenCalledTimes(1);
    expect(onDecide).not.toHaveBeenCalled();
    expect(acceptAll?.disabled).toBe(true);
    expect(acceptAll?.textContent).toContain('Sending…');
    await act(async () => {
      resolveAccept({ ok: true });
      await pending;
    });
    // Awaiting the host's permission_resolved event; the dialog stays mounted.
    expect(acceptAll?.textContent).toContain('Confirming…');
    expect(onDecide).not.toHaveBeenCalled();
  });

  it('keyboard C triggers Accept all in this chat; Y / A / N / Esc keep their decisions', async () => {
    const harness = render();
    await act(async () => {
      key('c');
    });
    expect(harness.onAcceptAllInChat).toHaveBeenCalledTimes(1);

    for (const [pressed, expected] of [
      ['y', 'allow'],
      ['a', 'allow_always'],
      ['n', 'deny'],
      ['Escape', 'deny'],
    ] as const) {
      act(() => root.unmount());
      root = createRoot(container);
      const next = render();
      await act(async () => {
        key(pressed);
      });
      expect(next.onDecide, pressed).toHaveBeenCalledWith(expected);
      expect(next.onAcceptAllInChat, pressed).not.toHaveBeenCalled();
    }
  });

  it('keeps the dialog open with an error and re-enables choices when Accept all fails', async () => {
    const { onAcceptAllInChat } = render({
      onAcceptAllInChat: async () => ({ ok: false, message: 'That chat is gone.' }),
    });
    const acceptAll = container.querySelector<HTMLButtonElement>(
      'button[data-decision="accept-all"]',
    );
    await act(async () => {
      acceptAll?.click();
    });
    expect(onAcceptAllInChat).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.permission-error')?.textContent).toContain(
      'That chat is gone.',
    );
    expect(acceptAll?.disabled).toBe(false);
    expect(acceptAll?.classList.contains('is-chosen')).toBe(false);
    expect(container.querySelector<HTMLButtonElement>('button[data-decision="allow"]')?.disabled).toBe(
      false,
    );
  });

  it('omits the extra action (and C) when no Accept-all handler is supplied', async () => {
    const { onDecide, onAcceptAllInChat } = render({ onAcceptAllInChat: null });
    expect(decisionButtons().map((button) => button.dataset.decision)).toEqual([
      'allow',
      'allow_always',
      'deny',
    ]);
    await act(async () => {
      key('c');
    });
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    expect(onDecide).not.toHaveBeenCalled();
  });

  it('ignores typing outside the dialog, IME, held keys and already claimed events', async () => {
    const { onDecide, onAcceptAllInChat } = render();
    const outside = document.createElement('textarea');
    container.appendChild(outside);
    const allow = decisionButtons()[0];
    await act(async () => {
      outside.focus();
      key('y');
      key('c');
      allow.focus();
      outside.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true }));
      for (const extra of [{ isComposing: true }, { keyCode: 229 }, { repeat: true }]) {
        allow.dispatchEvent(new KeyboardEvent('keydown', { key: 'y', bubbles: true, ...extra }));
      }
      const claimed = new KeyboardEvent('keydown', { key: 'c', bubbles: true, cancelable: true });
      claimed.preventDefault();
      allow.dispatchEvent(claimed);
      for (const key of ['Enter', ' ']) {
        const held = new KeyboardEvent('keydown', { key, repeat: true, bubbles: true, cancelable: true });
        allow.dispatchEvent(held);
        expect(held.defaultPrevented).toBe(true);
      }
    });
    expect(onDecide).not.toHaveBeenCalled();
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    await act(async () => key('y'));
    expect(onDecide).toHaveBeenCalledWith('allow');
  });

  it.each(['resolve', 'load', 'file'])('requires a focused decision for an MCP skill %s', async (operation) => {
    const description = 'Review docs.\n<iframe src="https://example.invalid"></iframe> [click](https://example.invalid)';
    const path = 'mcp-skill://' + operation + '/docs/item';
    const target = operation === 'load' ? path.replaceAll('/', '\\') : path;
    const { onDecide, onAcceptAllInChat } = render({
      request: { ...REQUEST, action: 'read', target, description },
      accessMode: 'acceptAll',
    });
    const panel = container.querySelector('[role=alertdialog]');
    expect(document.activeElement).toBe(panel);
    expect(panel?.getAttribute('aria-describedby')).toContain('permission-preview');
    expect(container.querySelector('#permission-title')?.textContent).toContain('MCP skill');
    expect(container.querySelector('#permission-preview')?.textContent).toBe(description);
    expect(container.querySelector('.permission-target')?.textContent).toBe(target);
    expect(container.querySelector('iframe, a, img, script')).toBeNull();
    expect(decisionButtons().map((button) => button.dataset.decision)).toEqual(['allow', 'deny']);
    expect(container.querySelector('[data-testid=permission-chat-access]')).toBeNull();
    expect(container.querySelector('[data-decision=allow] kbd')).toBeNull();
    for (const shortcut of ['y', 'Y', 'a', 'A', 'c', 'C', 'Enter', ' ']) key(shortcut);
    expect(onDecide).not.toHaveBeenCalled();
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    key('Tab');
    expect(document.activeElement).toBe(decisionButtons()[0]);
    key('Tab');
    expect(document.activeElement).toBe(decisionButtons()[1]);
    act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true })); });
    expect(document.activeElement).toBe(decisionButtons()[0]);
    await act(async () => {
      decisionButtons()[0].click();
      decisionButtons()[0].click();
      key('Escape');
    });
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('allow');
  });

  it.each([
    'mcp-skill://', 'mcp-skill://store/docs/item', 'mcp-skill://file/', 'mcp-skill://load//item',
    'mcp-skill://resolve/  ', 'mcp-skill://file/docs/\u202eitem', 'mcp-skill://load/docs/item\n',
  ])('offers only Deny for a malformed MCP skill target %s', async (target) => {
    const { onDecide, onAcceptAllInChat } = render({ request: {
      ...REQUEST, action: 'read', target, description: 'Read a remote skill',
    } });
    expect(decisionButtons()[0].disabled).toBe(true);
    expect(container.querySelector('#permission-desc')?.textContent).toContain('Could not verify');
    key('Tab');
    expect(document.activeElement).toBe(decisionButtons()[1]);
    await act(async () => {
      key('y');
      key('a');
      key('c');
      decisionButtons()[0].click();
      key('Escape');
    });
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
  });

  it.each(['Escape', 'n'])('keeps %s available to deny an incomplete MCP skill request', async (shortcut) => {
    const { onDecide } = render({ request: {
      ...REQUEST, action: 'read', target: 'mcp-skill://load/docs/item', description: '   ',
    } });
    expect(decisionButtons()[0].disabled).toBe(true);
    await act(async () => {
      key('y');
      key(shortcut);
    });
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
  });

  it('requires deliberate approval after showing the complete chat handoff', async () => {
    const description = 'Send to chat B\nModel B\n\nReview line one\n  and line two';
    const { onDecide, onAcceptAllInChat } = render({
      request: { ...REQUEST, action: 'subagent', target: 'session://prompt/other', description },
      accessMode: 'acceptAll',
    });
    expect(document.activeElement).toBe(container.querySelector('[role=alertdialog]'));
    expect(container.querySelector('#permission-preview')?.textContent).toBe(description);
    expect(decisionButtons().map((button) => button.dataset.decision)).toEqual(['allow', 'deny']);
    expect(container.textContent).toContain('Chat handoff');
    expect(container.querySelector('.permission-foot')?.textContent).not.toContain('allow once');
    await act(async () => {
      key('y');
      key('a');
      key('C');
    });
    expect(onDecide).not.toHaveBeenCalled();
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    await act(async () => decisionButtons()[0].click());
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('allow');
  });

  it.each(['allow', 'deny'])('requires a deliberate chat rename decision under Accept all (%s)', async (decision) => {
    const target = '33333333-3333-4333-8333-333333333333';
    const description = 'Workspace /workspace\nRename chat ' + target +
      '\nCurrent title: "Previous name"\nNew title: "<b>Next name</b>"';
    const { onDecide, onAcceptAllInChat } = render({
      request: { ...REQUEST, action: 'subagent', target: 'session://rename/' + target, description },
      accessMode: 'acceptAll',
    });
    const dialog = container.querySelector('[role=alertdialog]');
    const [allow, deny] = decisionButtons();
    expect(document.activeElement).toBe(dialog);
    expect(dialog?.getAttribute('aria-describedby')).toContain('permission-preview');
    expect(container.querySelector('#permission-title')?.textContent).toBe('Review chat rename');
    expect(container.querySelector('#permission-preview')?.textContent).toBe(description);
    expect(container.querySelector('b')).toBeNull();
    expect(container.textContent).toContain('only this title change');
    expect(decisionButtons().map((button) => button.dataset.decision)).toEqual(['allow', 'deny']);
    expect(allow.querySelector('kbd')).toBeNull();
    await act(async () => {
      for (const k of ['Enter', ' ', 'y', 'a', 'C']) key(k);
    });
    expect(onDecide).not.toHaveBeenCalled();
    act(() => { dialog!.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Tab', shiftKey: true, bubbles: true, cancelable: true,
    })); });
    expect(document.activeElement).toBe(deny);
    act(() => key('Tab'));
    expect(document.activeElement).toBe(allow);
    for (const k of ['Enter', ' ']) {
      const repeat = new KeyboardEvent('keydown', { key: k, repeat: true, bubbles: true, cancelable: true });
      allow.dispatchEvent(repeat);
      expect(repeat.defaultPrevented).toBe(true);
    }
    await act(async () => decision === 'allow' ? allow.click() : key('Escape'));
    expect(onDecide).toHaveBeenCalledExactlyOnceWith(decision);
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
  });

  it('leaves a chat rename with no preview deny-only', async () => {
    const { onDecide } = render({
      request: { ...REQUEST, action: 'subagent', target: 'session://rename/id', description: ' ' },
    });
    const [allow, deny] = decisionButtons();
    expect(container.textContent).toContain('Rename details are missing');
    expect(allow.disabled).toBe(true);
    await act(async () => {
      allow.click();
      key('y');
      deny.click();
    });
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
  });

  it.each(incompleteRemovals)('blocks approval of a mismatched removal preview (%s)', async (_, description) => {
    const { onDecide } = render({ request: { ...REQUEST, ...removals[0], description } });
    const [allow, deny] = decisionButtons();
    expect(allow.disabled).toBe(true);
    await act(async () => {
      allow.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      deny.click();
    });
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
  });

  const worktrees = [
    ...removals,
    {
      target: 'session://worktree_list',
      title: 'Review worktree list',
      description: 'Workspace /work/demo\nList managed worktrees in /work/demo\nfeature <review> abcdef clean',
      hints: ['List worktrees', 'commit IDs and status with the agent'],
    },
    {
      target: 'session://worktree_create/review',
      title: 'Review worktree creation',
      description: 'Workspace C:\\work\\demo\nCreate managed worktree review\nRepository C:\\work\\demo' +
        '\nBranch tc/review\nDestination C:\\managed\\review\nCommit ' + 'a'.repeat(40),
      hints: ['Create worktree', 'repository, name, branch, destination and base commit',
        'Your chat stays here', 'No hooks or startup scripts run'],
    },
  ];

  it.each(worktrees)('requires a fresh decision for $target, including under Accept all', async (config) => {
    const { onDecide, onAcceptAllInChat } = render({
      request: { ...REQUEST, action: 'subagent', target: config.target, description: config.description },
      accessMode: 'acceptAll',
    });
    const [allow] = decisionButtons();
    expect(document.activeElement).toBe(container.querySelector('[role=alertdialog]'));
    expect(container.querySelector('#permission-title')?.textContent).toBe(config.title);
    expect(container.querySelector('#permission-preview')?.textContent).toBe(config.description);
    for (const hint of config.hints) expect(container.textContent).toContain(hint);
    expect(decisionButtons().map((button) => button.dataset.decision)).toEqual(['allow', 'deny']);
    expect(allow.querySelector('kbd')).toBeNull();
    await act(async () => {
      for (const k of ['Enter', ' ', 'y', 'a', 'C']) key(k);
      allow.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 }));
    });
    expect(onDecide).not.toHaveBeenCalled();
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    await act(async () => allow.click());
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('allow');
  });

  it.each(worktrees)('requires a preview even for a Windows-style $target', async ({ target }) => {
    const { onDecide } = render({
      request: { ...REQUEST, action: 'subagent', target: target.replaceAll('/', '\\'), description: '\n\t' },
    });
    const [allow] = decisionButtons();
    expect(container.textContent).toContain('Worktree details are missing');
    expect(allow.disabled).toBe(true);
    await act(async () => {
      allow.click();
      key('y');
      key('Escape');
    });
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
  });

  it('asks once before recalling compacted text even in a chat with Accept all', async () => {
    const { onDecide, onAcceptAllInChat } = render({
      accessMode: 'acceptAll',
      request: {
        ...REQUEST, action: 'read', target: 'history://earlier',
        description: 'Share earlier messages from this chat with the model once.',
      },
    });
    expect(decisionButtons().map((button) => button.dataset.decision)).toEqual(['allow', 'deny']);
    expect(container.textContent).toContain('Share earlier messages from this chat with the model once.');
    await act(async () => { key('a'); key('C'); });
    expect(onDecide).not.toHaveBeenCalled();
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    await act(async () => key('Escape'));
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
  });

  it('asks once for deeper history even with Accept all enabled', async () => {
    const { onDecide, onAcceptAllInChat } = render({
      accessMode: 'acceptAll',
      request: {
        ...REQUEST, action: 'read', target: 'history://search/deep',
        description: 'Search older messages in other chats from this workspace once.',
      },
    });
    expect(decisionButtons().map(button => button.dataset.decision)).toEqual(['allow', 'deny']);
    expect(container.textContent).toContain('Search older messages in other chats from this workspace once.');
    await act(async () => { key('a'); key('C'); });
    expect(onDecide).not.toHaveBeenCalled();
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    await act(async () => key('Escape'));
    expect(onDecide).toHaveBeenCalledExactlyOnceWith('deny');
  });

  it('offers only explicit decisions for tool summaries even with Accept all enabled', async () => {
    const { onDecide, onAcceptAllInChat } = render({
      accessMode: 'acceptAll',
      request: {
        ...REQUEST,
        action: 'read',
        target: 'history://calls/33333333-3333-4333-8333-333333333333',
        description: 'Show tool categories once.',
      },
    });
    expect(decisionButtons().map((button) => button.dataset.decision)).toEqual(['allow', 'deny']);
    expect(container.textContent).toContain('Show tool categories once.');
    expect(container.textContent?.toLowerCase()).not.toContain('accept all');
    expect(container.textContent?.toLowerCase()).not.toContain('always');
    await act(async () => {
      key('a');
      key('C');
    });
    expect(onDecide).not.toHaveBeenCalled();
    expect(onAcceptAllInChat).not.toHaveBeenCalled();
    await act(async () => key('y'));
    expect(onDecide).toHaveBeenCalledWith('allow');
  });

  it('still sends allow / allow_always / deny clicks through onDecide', async () => {
    for (const decision of ['allow', 'allow_always', 'deny'] as const) {
      act(() => root.unmount());
      root = createRoot(container);
      const { onDecide, onAcceptAllInChat } = render();
      const button = container.querySelector<HTMLButtonElement>(
        `button[data-decision="${decision}"]`,
      );
      await act(async () => {
        button?.click();
      });
      expect(onDecide).toHaveBeenCalledWith(decision);
      expect(onAcceptAllInChat).not.toHaveBeenCalled();
    }
  });
});
