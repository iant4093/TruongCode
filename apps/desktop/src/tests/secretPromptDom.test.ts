// @vitest-environment jsdom
// T111 DOM tests for the masked write-only request_secret modal: metadata-only
// header (mono name, optional reason, requested scope), Project/Global radio
// with the requested default, password input + Show/Hide, exact helper line,
// inline validation + host errors with retry, single save payload, skip/cancel
// keys (Esc / Ctrl+C / ⌘Enter), focus trap, queue promotion with a fresh empty
// value, and no secret value in the DOM text, localStorage or console.
import { act, createElement, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SecretRequestModal, type SecretRequestModalProps } from '../components/SecretRequestModal';
import type { EnvSecretScope, PendingSecretRequest } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOW = 1_800_000_000_000;
const SECRET_VALUE = 'super-secret-dom-value-9f3a7c1e';

function pending(overrides: Partial<PendingSecretRequest> = {}): PendingSecretRequest {
  return {
    id: '11111111-1111-4111-8111-111111111111',
    session_id: '22222222-2222-4222-8222-222222222222',
    call_id: 'call-secret-dom',
    name: 'DEPLOY_TOKEN',
    reason: 'needed for the deploy script',
    scope: 'project',
    created_at: NOW,
    ...overrides,
  };
}

interface Harness {
  root: Root;
  container: HTMLDivElement;
  onSubmit: ReturnType<typeof vi.fn>;
  onSkip: ReturnType<typeof vi.fn>;
  onCancelTurn: ReturnType<typeof vi.fn>;
  onClearError: ReturnType<typeof vi.fn>;
  rerender: (overrides?: Partial<SecretRequestModalProps>) => void;
  props: SecretRequestModalProps;
}

const harnesses: Harness[] = [];
let consoleSpies: ReturnType<typeof vi.spyOn>[] = [];

function renderModal(overrides: Partial<SecretRequestModalProps> = {}): Harness {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  const onSubmit = vi.fn(
    overrides.onSubmit ??
      ((_value: string, _scope: EnvSecretScope) => Promise.resolve(true)),
  );
  const onSkip = vi.fn(overrides.onSkip ?? (() => undefined));
  const onCancelTurn = vi.fn(overrides.onCancelTurn ?? (() => undefined));
  const onClearError = vi.fn(overrides.onClearError ?? (() => undefined));
  const props: SecretRequestModalProps = {
    pending: pending(),
    pendingCount: 1,
    busy: false,
    error: null,
    onSubmit,
    onSkip,
    onCancelTurn,
    onClearError,
    isMac: true,
    ...overrides,
  };
  const render = (next?: Partial<SecretRequestModalProps>) => {
    Object.assign(props, next);
    act(() => {
      root.render(createElement(SecretRequestModal, { ...props }));
    });
  };
  render();
  const harness: Harness = {
    root,
    container,
    onSubmit,
    onSkip,
    onCancelTurn,
    onClearError,
    rerender: render,
    props,
  };
  harnesses.push(harness);
  return harness;
}

beforeEach(() => {
  document.body.innerHTML = '';
  localStorage.clear();
  consoleSpies = [
    vi.spyOn(console, 'log').mockImplementation(() => undefined),
    vi.spyOn(console, 'error').mockImplementation(() => undefined),
    vi.spyOn(console, 'warn').mockImplementation(() => undefined),
  ];
});

afterEach(() => {
  for (const harness of harnesses.splice(0)) {
    act(() => harness.root.unmount());
    harness.container.remove();
  }
  for (const spy of consoleSpies) spy.mockRestore();
  consoleSpies = [];
  document.body.innerHTML = '';
  localStorage.clear();
  vi.restoreAllMocks();
});

async function flush(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

function keydown(init: KeyboardEventInit): void {
  act(() => {
    window.dispatchEvent(
      new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init }),
    );
  });
}

function dialog(container: HTMLElement): HTMLElement {
  const element = container.querySelector<HTMLElement>('[data-secret-prompt]');
  if (!element) throw new Error('secret prompt dialog not found');
  return element;
}

function valueInput(container: HTMLElement): HTMLInputElement {
  const input = container.querySelector<HTMLInputElement>('input.secret-prompt-input');
  if (!input) throw new Error('secret value input not found');
  return input;
}

function button(container: HTMLElement, selector: string): HTMLButtonElement {
  const found = container.querySelector<HTMLButtonElement>(selector);
  if (!found) throw new Error(`button ${selector} not found`);
  return found;
}

function typeSecret(container: HTMLElement, value: string): void {
  const input = valueInput(container);
  act(() => {
    setFieldValue(input, value, value.length);
  });
}

function assertNoSecretLeak(
  container: HTMLElement,
  value: string,
  label: string,
  options: { allowInputValue?: boolean } = {},
): void {
  // Visible text never carries the value (it lives only in the password
  // input's live value while the user is typing).
  expect(container.textContent ?? '', `${label}: textContent`).not.toContain(value);
  // Once the modal has cleared its field, even the serialized DOM (jsdom
  // reflects the live input value as an attribute) must not contain it.
  if (options.allowInputValue !== true) {
    expect(container.innerHTML, `${label}: innerHTML`).not.toContain(value);
  }
  expect(JSON.stringify(localStorage), `${label}: localStorage`).not.toContain(value);
  for (const spy of consoleSpies) {
    const calls = JSON.stringify(spy.mock.calls);
    expect(calls, `${label}: console`).not.toContain(value);
  }
}

describe('SecretRequestModal — metadata, masking, scope and accessibility', () => {
  it('shows the mono secret name, reason, requested scope, helper line and masked empty input', () => {
    const harness = renderModal();
    const { container } = harness;
    const panel = dialog(container);
    expect(panel.getAttribute('role')).toBe('dialog');
    expect(panel.getAttribute('aria-modal')).toBe('true');
    expect(panel.getAttribute('aria-labelledby')).toBeTruthy();
    expect(panel.getAttribute('aria-describedby')).toBeTruthy();
    expect(container.querySelector('h3')?.textContent).toBe('Secret required — DEPLOY_TOKEN');
    const name = container.querySelector('[data-secret-prompt-name]');
    expect(name?.textContent).toBe('DEPLOY_TOKEN');
    expect(name?.className).toContain('mono');
    expect(container.querySelector('[data-secret-prompt-reason]')?.textContent).toBe(
      'needed for the deploy script',
    );
    expect(container.textContent).toContain('Requested: Project');

    // Scope is a radio group defaulting to the model-requested scope.
    const radios = Array.from(
      container.querySelectorAll<HTMLInputElement>('input[type="radio"]'),
    );
    expect(radios.map((radio) => radio.value)).toEqual(['project', 'global']);
    expect(radios[0].checked).toBe(true);
    expect(radios[1].checked).toBe(false);
    expect(
      container.querySelector('[role="radiogroup"]')?.getAttribute('aria-labelledby'),
    ).toBeTruthy();
    expect(container.querySelector('.secret-prompt-scope')?.textContent).toContain(
      'Overrides a global secret with the same name',
    );

    // Password input: empty, never prefilled, new-password, labelled, described.
    const input = valueInput(container);
    expect(input.type).toBe('password');
    expect(input.value).toBe('');
    expect(input.getAttribute('autocomplete')).toBe('new-password');
    expect(input.getAttribute('autocapitalize')).toBe('off');
    expect(input.getAttribute('spellcheck')).toBe('false');
    expect(input.getAttribute('aria-invalid')).toBe('false');
    const label = container.querySelector<HTMLLabelElement>(
      `label[for="${input.id}"]`,
    );
    expect(label?.textContent).toContain('Secret value');
    expect(input.getAttribute('aria-describedby')).toContain('helper');
    expect(document.activeElement).toBe(input);

    // Exact write-only helper copy + actions + shortcut hint.
    expect(container.textContent).toContain(
      'Saved to the local secret store. The model only sees that it was set.',
    );
    expect(button(container, '.secret-prompt-save').textContent).toContain('Save secret');
    expect(button(container, '.secret-prompt-skip').textContent).toContain('Skip');
    expect(button(container, '.secret-prompt-cancel').textContent).toContain('Cancel turn');
    expect(container.querySelector('[data-secret-keys-hint]')?.textContent).toContain('⌘Enter');
    expect(container.querySelector('.secret-prompt-note')?.textContent).toContain('Skip tells the agent');
    expect(container.querySelector('.secret-prompt-queue')).toBeNull();
    // No secret value anywhere (nothing typed yet).
    assertNoSecretLeak(container, SECRET_VALUE, 'initial render');
  });

  it('uses platform hints, shows the queue badge and omits an absent reason', () => {
    const harness = renderModal({
      pending: pending({ reason: undefined, scope: 'global' }),
      pendingCount: 2,
      isMac: false,
    });
    const { container } = harness;
    expect(container.querySelector('[data-secret-prompt-reason]')).toBeNull();
    expect(container.querySelector('[data-secret-prompt-queue]')?.textContent).toContain('2 pending');
    expect(container.querySelector('[data-secret-keys-hint]')?.textContent).toContain('Ctrl+Enter');
    expect(container.textContent).toContain('Requested: Global');
    const radios = Array.from(container.querySelectorAll<HTMLInputElement>('input[type="radio"]'));
    expect(radios[0].checked).toBe(false);
    expect(radios[1].checked).toBe(true);
  });

  it('toggles Show/Hide while typing and restores the masked input', () => {
    const harness = renderModal();
    const { container } = harness;
    const input = valueInput(container);
    typeSecret(container, SECRET_VALUE);
    expect(input.value).toBe(SECRET_VALUE);
    expect(input.type).toBe('password');
    expect(container.textContent).not.toContain(SECRET_VALUE);

    const reveal = button(container, '.secret-prompt-reveal');
    expect(reveal.getAttribute('aria-label')).toBe('Show secret value');
    expect(reveal.getAttribute('aria-pressed')).toBe('false');
    act(() => {
      reveal.click();
    });
    expect(input.type).toBe('text');
    expect(reveal.getAttribute('aria-label')).toBe('Hide secret value');
    expect(reveal.getAttribute('aria-pressed')).toBe('true');
    expect(reveal.textContent).toContain('Hide');
    // The raw value is only ever in the input value, never in the text tree.
    expect(container.textContent).not.toContain(SECRET_VALUE);

    act(() => {
      reveal.click();
    });
    expect(input.type).toBe('password');
    expect(reveal.getAttribute('aria-label')).toBe('Show secret value');
    expect(input.value).toBe(SECRET_VALUE);
  });
});

describe('SecretRequestModal — validation, save, skip and cancel', () => {
  it('validates empty / whitespace / NUL values inline before any IPC and clears the error on edit', () => {
    const harness = renderModal();
    const { container, onSubmit } = harness;
    const input = valueInput(container);

    act(() => {
      button(container, '.secret-prompt-save').click();
    });
    expect(onSubmit).not.toHaveBeenCalled();
    let error = container.querySelector('.secret-prompt-field-error');
    expect(error?.textContent).toBe('Enter a secret value.');
    expect(error?.getAttribute('role')).toBe('alert');
    expect(input.getAttribute('aria-invalid')).toBe('true');
    expect(input.getAttribute('aria-describedby')).toContain(error?.id ?? 'missing');
    expect(document.activeElement).toBe(input);

    typeSecret(container, '   ');
    expect(container.querySelector('.secret-prompt-field-error')).toBeNull();
    expect(input.getAttribute('aria-invalid')).toBe('false');
    act(() => {
      button(container, '.secret-prompt-save').click();
    });
    expect(onSubmit).not.toHaveBeenCalled();
    error = container.querySelector('.secret-prompt-field-error');
    expect(error?.textContent).toBe('The value cannot be only whitespace.');

    typeSecret(container, 'has\0nul');
    act(() => {
      button(container, '.secret-prompt-save').click();
    });
    expect(onSubmit).not.toHaveBeenCalled();
    expect(container.querySelector('.secret-prompt-field-error')?.textContent).toBe(
      'The value cannot contain a NUL character.',
    );
    expect(harness.onClearError).toHaveBeenCalled();
    assertNoSecretLeak(container, 'has\0nul', 'validation', { allowInputValue: true });
    // The visible text tree never contains it (it is only the field value).
    expect(container.textContent ?? '').not.toContain('has');
  });

  it('saves once with the typed value + chosen scope on ⌘Enter, shows Saving…, clears the value on success', async () => {
    let accept!: (value: boolean) => void;
    const submitted = new Promise<boolean>((resolve) => {
      accept = resolve;
    });
    const onSubmit = vi.fn((_value: string, _scope: EnvSecretScope) => submitted);
    const harness = renderModal({ onSubmit });
    const { container } = harness;
    const input = valueInput(container);
    typeSecret(container, SECRET_VALUE);

    // Switch the save scope to Global before saving.
    const radios = Array.from(container.querySelectorAll<HTMLInputElement>('input[type="radio"]'));
    act(() => {
      radios[1].click();
    });
    expect(radios[1].checked).toBe(true);
    expect(radios[0].checked).toBe(false);

    // ⌘Enter saves once; repeated chords/clicks while in flight are ignored.
    keydown({ key: 'Enter', metaKey: true });
    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onSubmit).toHaveBeenCalledWith(SECRET_VALUE, 'global');
    expect(container.querySelector('.secret-prompt-save')?.textContent).toContain('Saving…');
    expect(button(container, '.secret-prompt-save').disabled).toBe(true);
    expect(button(container, '.secret-prompt-skip').disabled).toBe(true);
    // While saving the typed value is still in the password field (for retry),
    // but nowhere in the text tree / storage / console.
    expect(input.value).toBe(SECRET_VALUE);
    assertNoSecretLeak(container, SECRET_VALUE, 'while saving', { allowInputValue: true });
    keydown({ key: 'Enter', metaKey: true });
    act(() => {
      button(container, '.secret-prompt-save').click();
    });
    expect(onSubmit).toHaveBeenCalledTimes(1);

    await act(async () => {
      accept(true);
      await submitted;
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    // Success clears the write-only value from the field/state immediately.
    expect(input.value).toBe('');
    expect(container.querySelector('.secret-prompt-save')?.textContent).toContain('Save secret');
    assertNoSecretLeak(container, SECRET_VALUE, 'after save');
    expect(JSON.stringify(localStorage)).toBe('{}');
  });

  it('shows a host error inline, keeps the value for retry, and a second save sends the same value again', async () => {
    const onSubmit = vi
      .fn()
      .mockResolvedValueOnce(false)
      .mockResolvedValueOnce(true);
    const harness = renderModal({ onSubmit });
    const { container } = harness;
    typeSecret(container, SECRET_VALUE);

    act(() => {
      button(container, '.secret-prompt-save').click();
    });
    await flush();
    expect(onSubmit).toHaveBeenCalledTimes(1);
    const input = valueInput(container);
    expect(input.value).toBe(SECRET_VALUE);

    // Parent surfaces the clean host error; the value stays for the retry.
    harness.rerender({
      error: 'invalid value for secret `DEPLOY_TOKEN`: value must not be empty',
    });
    const hostError = container.querySelector('[data-secret-prompt-error]');
    expect(hostError?.getAttribute('role')).toBe('alert');
    expect(hostError?.textContent).toContain('value must not be empty');
    expect(container.textContent).not.toContain(SECRET_VALUE);
    expect(input.value).toBe(SECRET_VALUE);
    expect(document.activeElement).toBe(input);
    expect(input.getAttribute('aria-invalid')).toBe('true');

    // Editing clears the parent error through onClearError (the parent then
    // rerenders with `error: null`).
    typeSecret(container, `${SECRET_VALUE}-2`);
    expect(harness.onClearError).toHaveBeenCalled();
    harness.rerender({ error: null });
    expect(container.querySelector('[data-secret-prompt-error]')).toBeNull();

    // Retry with Ctrl+Enter on non-mac / meta on mac both work.
    keydown({ key: 'Enter', ctrlKey: true });
    await flush();
    expect(onSubmit).toHaveBeenCalledTimes(2);
    expect(onSubmit).toHaveBeenLastCalledWith(`${SECRET_VALUE}-2`, 'project');
    expect(container.querySelector('[data-secret-prompt-error]')).toBeNull();
    expect(valueInput(container).value).toBe('');
    assertNoSecretLeak(container, SECRET_VALUE, 'after retry');
  });

  it('skips on Esc or the Skip button without calling onSubmit, clearing the typed value', () => {
    const harness = renderModal();
    const { container, onSkip, onSubmit } = harness;
    typeSecret(container, SECRET_VALUE);
    keydown({ key: 'Escape' });
    expect(onSkip).toHaveBeenCalledTimes(1);
    expect(onSubmit).not.toHaveBeenCalled();
    expect(valueInput(container).value).toBe('');
    // Repeated Esc is ignored once the parent marks the request busy.
    harness.rerender({ busy: true });
    keydown({ key: 'Escape' });
    expect(onSkip).toHaveBeenCalledTimes(1);
    expect(button(container, '.secret-prompt-skip').disabled).toBe(true);
    harness.rerender({ busy: false, error: null });
    typeSecret(container, 'second-draft-value');
    act(() => {
      button(container, '.secret-prompt-skip').click();
    });
    expect(onSkip).toHaveBeenCalledTimes(2);
    expect(valueInput(container).value).toBe('');
    assertNoSecretLeak(container, 'second-draft-value', 'after skip');
  });

  it('cancels the turn on Ctrl+C or Cancel turn, but leaves Cmd+C alone', () => {
    const harness = renderModal();
    const { container, onCancelTurn, onSkip, onSubmit } = harness;
    typeSecret(container, SECRET_VALUE);

    // Cmd+C is the macOS copy chord: never cancels the turn.
    keydown({ key: 'c', metaKey: true });
    expect(onCancelTurn).not.toHaveBeenCalled();

    keydown({ key: 'c', ctrlKey: true });
    expect(onCancelTurn).toHaveBeenCalledTimes(1);
    expect(onSkip).not.toHaveBeenCalled();
    expect(onSubmit).not.toHaveBeenCalled();
    expect(valueInput(container).value).toBe('');
    assertNoSecretLeak(container, SECRET_VALUE, 'after Ctrl+C');

    typeSecret(container, 'cancel-button-draft');
    act(() => {
      button(container, '.secret-prompt-cancel').click();
    });
    expect(onCancelTurn).toHaveBeenCalledTimes(2);
    expect(valueInput(container).value).toBe('');
    assertNoSecretLeak(container, 'cancel-button-draft', 'after Cancel turn');
  });
});

describe('SecretRequestModal — focus trap and queued requests', () => {
  it.each(['ready', 'new focus', 'new dialog', 'detached'])(
    'returns focus only to an eligible draft after the inert frame commits (%s)', async mode => {
      const frame = document.createElement('div');
      const draft = document.createElement('textarea');
      const next = document.createElement('button');
      frame.append(draft);
      document.body.append(frame, next);
      draft.focus();
      const h = renderModal();
      frame.setAttribute('inert', '');
      const restore = vi.spyOn(draft, 'focus');
      act(() => h.root.render(null));
      expect(restore).not.toHaveBeenCalled();
      frame.removeAttribute('inert');
      if (mode === 'new focus') next.focus();
      if (mode === 'new dialog') next.setAttribute('aria-modal', 'true');
      if (mode === 'detached') draft.remove();
      await Promise.resolve();
      expect(restore).toHaveBeenCalledTimes(mode === 'ready' ? 1 : 0);
      expect(document.activeElement).toBe(mode === 'ready' ? draft : mode === 'new focus' ? next : document.body);
    },
  );

  it('keeps native edits local only on the enabled focused field', () => {
    const h = renderModal();
    const field = valueInput(h.container);
    const bubbled = vi.fn();
    function reachesWindow(key: string, init: KeyboardEventInit) {
      bubbled.mockClear();
      const event = new KeyboardEvent('keydown', { key, ...init, bubbles: true, cancelable: true });
      act(() => { field.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(false);
      return bubbled.mock.calls.length !== 0;
    }
    window.addEventListener('keydown', bubbled);
    try {
      for (const mod of [{ ctrlKey: true }, { metaKey: true }]) {
        expect(reachesWindow('v', mod)).toBe(false);
        expect(reachesWindow('V', { ...mod, shiftKey: true })).toBe(false);
        expect(reachesWindow('z', mod)).toBe(false);
        expect(reachesWindow('Z', { ...mod, shiftKey: true })).toBe(false);
        expect(reachesWindow('x', mod)).toBe(true);
        expect(reachesWindow('v', { ...mod, altKey: true })).toBe(true);
        expect(reachesWindow('v', { ...mod, isComposing: true })).toBe(true);
        expect(reachesWindow('v', { ...mod, keyCode: 229 })).toBe(true);
      }
      expect(reachesWindow('y', { ctrlKey: true })).toBe(false);
      expect(reachesWindow('y', { metaKey: true })).toBe(true);
      expect(reachesWindow('v', { ctrlKey: true, metaKey: true })).toBe(true);
      button(h.container, '.secret-prompt-skip').focus();
      expect(reachesWindow('v', { ctrlKey: true })).toBe(true);
      h.rerender({ busy: true });
      expect(reachesWindow('v', { ctrlKey: true })).toBe(true);
      expect(field.value).toBe('');
      expect(h.onSubmit).not.toHaveBeenCalled();
      expect(h.onSkip).not.toHaveBeenCalled();
      expect(h.onCancelTurn).not.toHaveBeenCalled();
    } finally {
      window.removeEventListener('keydown', bubbled);
    }
  });

  it.each(['project', 'global'] as const)('cycles only the enabled controls and selected %s scope', scope => {
    const h = renderModal({ pending: pending({ scope }) });
    const field = valueInput(h.container);
    const reveal = button(h.container, '.secret-prompt-reveal');
    const radio = h.container.querySelector<HTMLInputElement>('input[type="radio"]:checked')!;
    const save = button(h.container, '.secret-prompt-save');
    const skip = button(h.container, '.secret-prompt-skip');
    const cancel = button(h.container, '.secret-prompt-cancel');
    expect(radio.value).toBe(scope);
    expect(document.activeElement).toBe(field);
    function tab(expected: HTMLElement, shiftKey = false) {
      keydown({ key: 'Tab', shiftKey });
      expect(document.activeElement).toBe(expected);
    }
    for (const item of [reveal, radio, save, skip, cancel, field]) tab(item);
    for (const item of [cancel, skip, save, radio, reveal, field]) tab(item, true);
    h.rerender({ canCancel: false });
    tab(skip, true);
    tab(field);
    reveal.hidden = true;
    tab(radio);
    expect(radio.checked).toBe(true);
    expect(field.value).toBe('');
    expect(h.onSubmit).not.toHaveBeenCalled();
    expect(h.onSkip).not.toHaveBeenCalled();
    expect(h.onCancelTurn).not.toHaveBeenCalled();
  });

  it('keeps dialog Tab scoped during composition, system shortcuts and status checks', () => {
    const h = renderModal();
    const field = valueInput(h.container);
    for (const init of [{ isComposing: true }, { keyCode: 229 }, { ctrlKey: true }, { metaKey: true }, { altKey: true }]) {
      const event = new KeyboardEvent('keydown', { ...init, key: 'Tab', shiftKey: true, bubbles: true, cancelable: true });
      act(() => { field.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(false);
      expect(document.activeElement).toBe(field);
    }
    const check = vi.fn();
    h.rerender({ busy: true, progress: { phase: 'checking', check } });
    keydown({ key: 'Tab' });
    expect(document.activeElement).toBe(dialog(h.container));
    h.rerender({ progress: { phase: 'unknown', check } });
    keydown({ key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(button(h.container, '.secret-prompt-check'));
    expect(check).not.toHaveBeenCalled();
  });

  it('traps Tab / Shift+Tab inside the dialog and restores focus on close', () => {
    const previous = document.createElement('button');
    previous.textContent = 'composer';
    document.body.appendChild(previous);
    previous.focus();
    const harness = renderModal();
    const { container } = harness;
    const input = valueInput(container);
    expect(document.activeElement).toBe(input);
    const panel = dialog(container);
    const focusable = Array.from(
      panel.querySelectorAll<HTMLElement>(
        'input:not([disabled]), button:not([disabled]), [href]',
      ),
    );
    const last = focusable[focusable.length - 1];
    expect(last.className).toContain('secret-prompt-cancel');

    act(() => {
      last.focus();
    });
    keydown({ key: 'Tab' });
    expect(document.activeElement).toBe(focusable[0]);

    // Shift+Tab from the first focusable wraps to the last.
    keydown({ key: 'Tab', shiftKey: true });
    expect(document.activeElement).toBe(last);

    // Focus outside the panel is pulled back in on Tab.
    act(() => {
      previous.focus();
    });
    keydown({ key: 'Tab' });
    expect(document.activeElement).toBe(focusable[0]);

    // Closing restores the previously focused element.
    act(() => harness.root.unmount());
    harnesses.splice(harnesses.indexOf(harness), 1);
    container.remove();
    expect(document.activeElement).toBe(previous);
    previous.remove();
  });

  it('promotes a second queued request with an empty password field and no old value left anywhere', async () => {
    const first = pending();
    const second = pending({
      id: '33333333-3333-4333-8333-333333333333',
      call_id: 'call-secret-second',
      name: 'SECOND_TOKEN',
      reason: 'needed after the first',
      scope: 'global',
      created_at: NOW + 1,
    });
    const calls: Array<{ id: string; value: string; scope: EnvSecretScope }> = [];
    function QueueHarness() {
      const [current, setCurrent] = useState<PendingSecretRequest | null>(first);
      if (current === null) return null;
      return createElement(SecretRequestModal, {
        key: current.id,
        pending: current,
        pendingCount: 2,
        busy: false,
        error: null,
        isMac: true,
        onSubmit: async (value: string, scope: EnvSecretScope) => {
          calls.push({ id: current.id, value, scope });
          setCurrent(current.id === first.id ? second : null);
          return true;
        },
        onSkip: () => undefined,
        onCancelTurn: () => undefined,
      });
    }
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);
    act(() => {
      root.render(createElement(QueueHarness));
    });
    try {
      expect(container.querySelector('[data-secret-prompt-name]')?.textContent).toBe('DEPLOY_TOKEN');
      typeSecret(container, SECRET_VALUE);
      expect(valueInput(container).value).toBe(SECRET_VALUE);
      act(() => {
        button(container, '.secret-prompt-save').click();
      });
      await flush();
      // First saved; the queued second request is now shown.
      expect(calls).toEqual([
        { id: first.id, value: SECRET_VALUE, scope: 'project' },
      ]);
      expect(container.querySelector('[data-secret-prompt-name]')?.textContent).toBe('SECOND_TOKEN');
      expect(container.querySelector('[data-secret-prompt-reason]')?.textContent).toBe(
        'needed after the first',
      );
      const radios = Array.from(
        container.querySelectorAll<HTMLInputElement>('input[type="radio"]'),
      );
      expect(radios[1].checked).toBe(true);
      // Fresh modal: empty password field, old value gone from DOM/state.
      const input = valueInput(container);
      expect(input.value).toBe('');
      expect(input.type).toBe('password');
      assertNoSecretLeak(container, SECRET_VALUE, 'second queued request');
      // Save the second one with the global scope.
      typeSecret(container, 'second-secret-value');
      act(() => {
        button(container, '.secret-prompt-save').click();
      });
      await flush();
      expect(calls[1]).toEqual({
        id: second.id,
        value: 'second-secret-value',
        scope: 'global',
      });
      expect(container.querySelector('[data-secret-prompt]')).toBeNull();
      expect(container.textContent).not.toContain('second-secret-value');
    } finally {
      act(() => root.unmount());
      container.remove();
    }
  });
});
