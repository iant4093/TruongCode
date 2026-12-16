// @vitest-environment jsdom
// T107 DOM tests: Settings → Secrets list (Global + Project sections, masked
// values, Updated labels, empty/loading/error/retry/locked) and the Add /
// Rotate / Delete dialogs. Values are write-only: the payload goes only to
// `set_env_secret`, the list never carries one, rotate never prefills, and no
// saved value remains in the DOM, localStorage or console output.
import { act, createElement } from 'react';
import type { ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { listEnvSecrets, removeEnvSecret, setEnvSecret } from '../contract';
import type { EnvSecretDto, EnvSecretInput, EnvSecretsOverview } from '../contract';
import { SecretsPanel } from '../components/SecretsPanel';
import { setFieldValue } from '../lib/fieldEdit';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return {
    ...actual,
    listEnvSecrets: vi.fn(),
    setEnvSecret: vi.fn(),
    removeEnvSecret: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOW = 1_797_000_000_000;
const WORKSPACE = '/work/TruongCode';
const listMock = vi.mocked(listEnvSecrets);
const setMock = vi.mocked(setEnvSecret);
const removeMock = vi.mocked(removeEnvSecret);

function row(
  overrides: Partial<EnvSecretDto> & Pick<EnvSecretDto, 'name' | 'scope'>,
): EnvSecretDto {
  return { updated_at: NOW - 4 * 60_000, ...overrides };
}

function overview(overrides: Partial<EnvSecretsOverview> = {}): EnvSecretsOverview {
  return {
    workspace_path: WORKSPACE,
    workspace_name: 'TruongCode',
    global: [row({ name: 'ELEVENLABS_API_KEY', scope: 'global' })],
    project: [row({ name: 'DEPLOY_TOKEN', scope: 'project', updated_at: NOW - 1_000 })],
    max_per_scope: 100,
    ...overrides,
  };
}

function errorsByText(scope: ParentNode): string[] {
  return Array.from(scope.querySelectorAll('.commands-field-error')).map(
    (element) => element.textContent ?? '',
  );
}

function buttonByText(scope: ParentNode, text: string): HTMLButtonElement {
  const found = Array.from(scope.querySelectorAll('button')).find((candidate) =>
    candidate.textContent?.includes(text),
  ) as HTMLButtonElement | undefined;
  expect(found, `button containing ${text}`).toBeDefined();
  return found as HTMLButtonElement;
}

function buttonByAria(scope: ParentNode, label: string): HTMLButtonElement {
  const found = scope.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
  expect(found, `button[aria-label="${label}"]`).not.toBeNull();
  return found as HTMLButtonElement;
}

function input(scope: ParentNode, id: string): HTMLInputElement {
  const element = scope.querySelector<HTMLInputElement>(`#${id}`);
  expect(element, `#${id} should exist`).not.toBeNull();
  return element as HTMLInputElement;
}

async function flush(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

describe('SecretsPanel — list (T107)', () => {
  let container: HTMLDivElement;
  let root: Root;
  let consoleSpies: Array<ReturnType<typeof vi.spyOn>>;

  beforeEach(() => {
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
    localStorage.clear();
    vi.spyOn(Date, 'now').mockReturnValue(NOW);
    listMock.mockReset();
    setMock.mockReset();
    removeMock.mockReset();
    listMock.mockResolvedValue(overview());
    consoleSpies = [
      vi.spyOn(console, 'log').mockImplementation(() => {}),
      vi.spyOn(console, 'warn').mockImplementation(() => {}),
      vi.spyOn(console, 'error').mockImplementation(() => {}),
    ];
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    vi.restoreAllMocks();
  });

  async function renderPanel(props: Partial<ComponentProps<typeof SecretsPanel>> = {}) {
    await act(async () => {
      root.render(createElement(SecretsPanel, { phase: 'ready', locked: false, ...props }));
    });
    await flush();
  }

  it('lists Global and Project sections with masked values, badges, Updated labels and actions', async () => {
    // Shared global name to prove the "Overrides global" badge.
    listMock.mockResolvedValueOnce(
      overview({
        global: [
          row({ name: 'ELEVENLABS_API_KEY', scope: 'global', updated_at: NOW - 5 * 60_000 }),
          row({ name: 'SHARED_KEY', scope: 'global', updated_at: NOW - 60_000 }),
        ],
        project: [
          row({ name: 'DEPLOY_TOKEN', scope: 'project', updated_at: NOW - 1_000 }),
          row({ name: 'SHARED_KEY', scope: 'project', updated_at: NOW - 3 * 86_400_000 }),
        ],
      }),
    );
    await renderPanel();

    const globalSection = container.querySelector('[data-secret-section="global"]') as HTMLElement;
    const projectSection = container.querySelector('[data-secret-section="project"]') as HTMLElement;
    expect(globalSection).not.toBeNull();
    expect(projectSection).not.toBeNull();
    expect(globalSection.querySelector('h3')?.textContent).toBe('Global');
    expect(projectSection.querySelector('h3')?.textContent).toBe('Project');
    // Project section names the active workspace basename.
    expect(projectSection.querySelector('.secrets-workspace')?.textContent).toBe('TruongCode');
    expect(projectSection.querySelector('.secrets-workspace')?.getAttribute('title')).toBe(
      WORKSPACE,
    );

    const globalRows = Array.from(
      globalSection.querySelectorAll<HTMLLIElement>('li.secrets-row'),
    );
    expect(globalRows.map((element) => element.dataset.secretName)).toEqual([
      'ELEVENLABS_API_KEY',
      'SHARED_KEY',
    ]);
    expect(globalRows[0]?.dataset.secretScope).toBe('global');
    expect(globalRows[0]?.querySelector('.secrets-name')?.textContent).toBe('ELEVENLABS_API_KEY');
    expect(globalRows[0]?.querySelector('.secrets-name')?.classList.contains('mono')).toBe(true);
    expect(Array.from(globalRows[0]?.querySelectorAll('.badge') ?? []).map((b) => b.textContent)).toEqual([
      'Global',
    ]);
    // Masked dots only — no value exists anywhere in the metadata.
    expect(globalRows[0]?.querySelector('.secrets-mask')?.textContent).toBe('••••••••');
    expect(globalRows[0]?.querySelector('.secrets-write-only')?.textContent).toBe('write-only');
    expect(globalRows[0]?.querySelector('.secrets-updated')?.textContent).toBe('Updated 5m ago');
    expect(globalRows[1]?.querySelector('.secrets-updated')?.textContent).toBe('Updated 1m ago');
    // No input prefilled with any value in the list view.
    expect(container.querySelectorAll('input')).toHaveLength(0);
    // The footnote points at the optional websearch keys while making clear
    // that keyless search works without them.
    const footnote = container.querySelector('.secrets-footnote')?.textContent ?? '';
    expect(footnote).toContain('TAVILY_API_KEY');
    expect(footnote).toContain('EXA_API_KEY');
    expect(footnote).toContain('keyless web search works without them');

    const projectRows = Array.from(
      projectSection.querySelectorAll<HTMLLIElement>('li.secrets-row'),
    );
    expect(projectRows.map((element) => element.dataset.secretName)).toEqual([
      'DEPLOY_TOKEN',
      'SHARED_KEY',
    ]);
    expect(projectRows[0]?.querySelector('.secrets-updated')?.textContent).toBe('Updated just now');
    expect(projectRows[0]?.querySelector('.secrets-name')?.textContent).toBe('DEPLOY_TOKEN');
    expect(
      Array.from(projectRows[0]?.querySelectorAll('.badge') ?? []).map((b) => b.textContent),
    ).toEqual(['Project']);
    // SHARED_KEY (project) shadows the global SHARED_KEY → badge.
    expect(
      Array.from(projectRows[1]?.querySelectorAll('.badge') ?? []).map((b) => b.textContent),
    ).toEqual(['Project', 'Overrides global']);
    expect(projectRows[0]?.querySelector('.secrets-updated')?.textContent).not.toContain(
      'Overrides',
    );
    expect(globalRows[1]?.querySelector('.badge')?.textContent).toBe('Global');

    // Actions exist per row with name-specific aria labels.
    expect(buttonByAria(globalSection, 'Rotate ELEVENLABS_API_KEY').disabled).toBe(false);
    expect(buttonByAria(globalSection, 'Delete ELEVENLABS_API_KEY').disabled).toBe(false);
    expect(buttonByAria(projectSection, 'Rotate DEPLOY_TOKEN').disabled).toBe(false);
    expect(buttonByAria(projectSection, 'Delete DEPLOY_TOKEN').disabled).toBe(false);
    expect(buttonByText(container, 'Add secret').disabled).toBe(false);
    expect(container.querySelector('.secrets-count')?.textContent).toContain('4 secrets');
    expect(container.querySelector('.mcp-toolbar-copy')?.textContent).toContain(
      '2 project · 2 global',
    );
  });

  it('shows per-scope empty states and opens add with the section scope selected', async () => {
    listMock.mockResolvedValueOnce(overview({ global: [], project: [] }));
    await renderPanel();
    expect(container.querySelector('[data-secret-empty="global"]')?.textContent).toContain(
      'No global secrets yet',
    );
    expect(container.querySelector('[data-secret-empty="project"]')?.textContent).toContain(
      'No project secrets yet',
    );
    expect(container.textContent).toContain('0 secrets');
    expect(container.querySelectorAll('li.secrets-row')).toHaveLength(0);

    // Global empty-state CTA opens the editor defaulted to Global.
    const globalEmpty = container.querySelector(
      '[data-secret-empty="global"] .secrets-empty-add',
    ) as HTMLButtonElement;
    await act(async () => globalEmpty.click());
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    expect(container.querySelector('#secret-dialog-title')?.textContent).toBe('Add secret');
    expect(input(container, 'secret-scope-global').checked).toBe(true);
    expect(input(container, 'secret-scope-project').checked).toBe(false);
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }),
      );
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();

    // Project empty-state CTA defaults to Project.
    const projectEmpty = container.querySelector(
      '[data-secret-empty="project"] .secrets-empty-add',
    ) as HTMLButtonElement;
    await act(async () => projectEmpty.click());
    expect(input(container, 'secret-scope-project').checked).toBe(true);
  });

  it('shows loading, a clean error with Retry, and recovers', async () => {
    let rejectFirst: (reason: unknown) => void = () => {};
    listMock.mockReset();
    listMock.mockReturnValueOnce(
      new Promise<EnvSecretsOverview>((_resolve, reject) => {
        rejectFirst = reject;
      }),
    );
    await act(async () => {
      root.render(createElement(SecretsPanel, { phase: 'ready', locked: false }));
    });
    expect(container.querySelector('.settings-loading')?.textContent).toContain('Loading secrets…');

    await act(async () => {
      rejectFirst(new Error('env secret store `/x/secrets.json` is unreadable or corrupt'));
    });
    await flush();
    const banner = container.querySelector('.settings-error-row');
    expect(banner?.textContent).toContain('Could not load secrets:');
    expect(banner?.textContent).toContain('unreadable or corrupt');
    // No list rendered while the first load failed.
    expect(container.querySelectorAll('li.secrets-row')).toHaveLength(0);

    listMock.mockResolvedValueOnce(overview());
    const retry = Array.from(container.querySelectorAll('button')).find(
      (candidate) => candidate.textContent === 'Retry',
    ) as HTMLButtonElement;
    expect(retry).toBeDefined();
    await act(async () => retry.click());
    await flush();
    expect(container.querySelector('.settings-error-row')).toBeNull();
    expect(container.querySelectorAll('li.secrets-row')).toHaveLength(2);
    expect(listMock).toHaveBeenCalledTimes(2);
  });

  it('locks add/rotate/delete while an update is installing', async () => {
    await renderPanel({ locked: true });
    expect(buttonByText(container, 'Add secret').disabled).toBe(true);
    expect(buttonByAria(container, 'Rotate DEPLOY_TOKEN').disabled).toBe(true);
    expect(buttonByAria(container, 'Delete DEPLOY_TOKEN').disabled).toBe(true);
    expect(container.textContent).toContain('Update installing — locked.');
    await act(async () => buttonByText(container, 'Add secret').click());
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  it('shows the unavailable card until the runtime is ready', async () => {
    await renderPanel({ phase: 'setup' });
    expect(container.textContent).toContain('Finish setup to manage env secrets.');
    expect(listMock).not.toHaveBeenCalled();
  });

  it('never puts secret values in the DOM, localStorage or console when adding and rotating', async () => {
    const SECRET = 'super-secret-value-777';
    const ROTATED = 'rotated-secret-value-888';
    listMock.mockResolvedValue(overview());
    await renderPanel();

    // --- Add -------------------------------------------------------------
    await act(async () => buttonByText(container, 'Add secret').click());
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    expect(dialog).not.toBeNull();
    expect(input(container, 'secret-value').type).toBe('password');
    expect(input(container, 'secret-value').autocomplete).toBe('new-password');
    expect(input(container, 'secret-value').value).toBe('');
    expect(container.querySelector('.secrets-helper')?.textContent).toBe(
      'Injected into shell commands as $NAME. Values are write-only and never shown again.',
    );
    await act(async () => {
      setFieldValue(input(container, 'secret-name'), 'NEW_API_KEY', 'NEW_API_KEY'.length);
      setFieldValue(input(container, 'secret-value'), SECRET, SECRET.length);
    });
    expect(container.querySelector('.secrets-helper')?.textContent).toBe(
      'Injected into shell commands as $NEW_API_KEY. Values are write-only and never shown again.',
    );
    // Show/hide toggles the input type but never drops the typed value.
    await act(async () => buttonByText(dialog, 'Show').click());
    expect(input(container, 'secret-value').type).toBe('text');
    expect(input(container, 'secret-value').value).toBe(SECRET);
    expect(buttonByText(dialog, 'Hide').getAttribute('aria-pressed')).toBe('true');
    await act(async () => buttonByText(dialog, 'Hide').click());
    expect(input(container, 'secret-value').type).toBe('password');

    const afterAdd = overview({
      project: [
        ...overview().project,
        row({ name: 'NEW_API_KEY', scope: 'project', updated_at: NOW }),
      ],
    });
    setMock.mockResolvedValueOnce(afterAdd);
    await act(async () => (dialog.querySelector('.secrets-save') as HTMLButtonElement).click());
    await flush();

    expect(setMock).toHaveBeenCalledTimes(1);
    const sent = setMock.mock.calls[0]?.[0] as EnvSecretInput;
    expect(sent).toEqual({
      name: 'NEW_API_KEY',
      value: SECRET,
      scope: 'project',
      workspace_path: WORKSPACE,
    });
    // Only the explicit set payload ever receives the value; the list call does not.
    expect(JSON.stringify(listMock.mock.calls)).not.toContain(SECRET);
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(container.querySelector('li.secrets-row[data-secret-name="NEW_API_KEY"]')).not.toBeNull();
    expect(container.querySelector('li.secrets-row[data-secret-name="NEW_API_KEY"] .secrets-mask')?.textContent).toBe('••••••••');
    // Nothing left in the DOM, body or storage after the save.
    expect(container.innerHTML).not.toContain(SECRET);
    expect(document.body.innerHTML).not.toContain(SECRET);
    expect(JSON.stringify({ ...localStorage })).not.toContain(SECRET);
    expect(JSON.stringify({ ...sessionStorage })).not.toContain(SECRET);
    expect(container.querySelectorAll('input')).toHaveLength(0);

    // --- Rotate ----------------------------------------------------------
    await act(async () => buttonByAria(container, 'Rotate DEPLOY_TOKEN').click());
    const rotateDialog = container.querySelector('[role="dialog"]') as HTMLElement;
    expect(container.querySelector('#secret-dialog-title')?.textContent).toBe('Rotate DEPLOY_TOKEN');
    // Name and scope are locked, value is never prefilled.
    expect(input(container, 'secret-name').readOnly).toBe(true);
    expect(input(container, 'secret-name').value).toBe('DEPLOY_TOKEN');
    expect(input(container, 'secret-scope-project').checked).toBe(true);
    expect(input(container, 'secret-scope-project').disabled).toBe(true);
    expect(input(container, 'secret-scope-global').disabled).toBe(true);
    expect(input(container, 'secret-value').value).toBe('');
    // Empty rotate value is rejected inline without calling the host.
    await act(async () => (rotateDialog.querySelector('.secrets-save') as HTMLButtonElement).click());
    await flush();
    expect(errorsByText(container).join(' ')).toContain('Enter a new value to rotate this secret.');
    expect(setMock).toHaveBeenCalledTimes(1);

    await act(async () => {
      setFieldValue(input(container, 'secret-value'), ROTATED, ROTATED.length);
    });
    setMock.mockResolvedValueOnce(
      overview({
        project: [row({ name: 'DEPLOY_TOKEN', scope: 'project', updated_at: NOW })],
      }),
    );
    await act(async () => (rotateDialog.querySelector('.secrets-save') as HTMLButtonElement).click());
    await flush();
    expect(setMock).toHaveBeenCalledTimes(2);
    expect(setMock.mock.calls[1]?.[0]).toEqual({
      name: 'DEPLOY_TOKEN',
      value: ROTATED,
      scope: 'project',
      workspace_path: WORKSPACE,
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(container.innerHTML).not.toContain(ROTATED);
    expect(document.body.innerHTML).not.toContain(ROTATED);
    expect(JSON.stringify({ ...localStorage })).not.toContain(SECRET);
    expect(JSON.stringify({ ...localStorage })).not.toContain(ROTATED);
    expect(container.querySelectorAll('input')).toHaveLength(0);
    // The list still shows metadata only.
    expect(container.querySelector('li.secrets-row[data-secret-name="DEPLOY_TOKEN"]')).not.toBeNull();

    // No console call ever received the write-only values.
    for (const spy of consoleSpies) {
      const serialized = JSON.stringify(spy.mock.calls);
      expect(serialized).not.toContain(SECRET);
      expect(serialized).not.toContain(ROTATED);
    }
  });

  it('keeps a host save error inline, supports Ctrl+Enter, Esc and the focus trap', async () => {
    await renderPanel();
    await act(async () => buttonByText(container, 'Add secret').click());
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    const form = container.querySelector('form.secrets-form') as HTMLFormElement;
    await act(async () => {
      setFieldValue(input(container, 'secret-name'), 'NEW_API_KEY', 'NEW_API_KEY'.length);
      setFieldValue(input(container, 'secret-value'), 'host-error-secret', 'host-error-secret'.length);
    });
    setMock.mockRejectedValueOnce(
      new Error('the project secret scope already holds the maximum of 100 secrets; remove one before adding another'),
    );
    await act(async () => {
      form.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true, cancelable: true }),
      );
    });
    await flush();
    expect(setMock).toHaveBeenCalledTimes(1);
    const banner = container.querySelector('.commands-form-error');
    expect(banner?.textContent).toContain('already holds the maximum of 100 secrets');
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    // The form stays editable for a retry: the typed value is still there
    // until it is saved or the dialog is closed (never prefilled from the host).
    expect(input(container, 'secret-value').value).toBe('host-error-secret');

    // Focus trap: Shift+Tab from the close button wraps to the save button;
    // Tab from the save button wraps back to the close button.
    const closeButton = dialog.querySelector<HTMLButtonElement>('button.commands-dialog-close') as HTMLButtonElement;
    const saveButton = dialog.querySelector<HTMLButtonElement>('button.commands-save') as HTMLButtonElement;
    closeButton.focus();
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true }),
      );
    });
    expect(document.activeElement).toBe(saveButton);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
    });
    expect(document.activeElement).toBe(closeButton);

    // Esc cancels and clears the value from the DOM.
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(container.innerHTML).not.toContain('host-error-secret');
    expect(document.body.innerHTML).not.toContain('host-error-secret');
  });

  it('validates name and value inline before calling the host', async () => {
    await renderPanel();
    await act(async () => buttonByText(container, 'Add secret').click());
    const dialog = container.querySelector('[role="dialog"]') as HTMLElement;
    const save = dialog.querySelector('.secrets-save') as HTMLButtonElement;

    // Invalid name + empty value: both errors, no IPC.
    await act(async () => save.click());
    await flush();
    expect(errorsByText(container)).toEqual(
      expect.arrayContaining([
        expect.stringContaining('Enter a name for the secret.'),
        expect.stringContaining('Enter a secret value.'),
      ]),
    );
    expect(setMock).not.toHaveBeenCalled();

    // Lowercase / dashes → format error.
    await act(async () => {
      setFieldValue(input(container, 'secret-name'), 'deploy-token', 'deploy-token'.length);
      setFieldValue(input(container, 'secret-value'), 'valid-value-123', 'valid-value-123'.length);
    });
    await act(async () => save.click());
    await flush();
    expect(errorsByText(container).join(' ')).toContain('Use uppercase letters, digits and underscores');
    expect(setMock).not.toHaveBeenCalled();

    // Reserved name → reserved error with a suggestion, even with a valid value.
    await act(async () => {
      setFieldValue(input(container, 'secret-name'), 'PATH', 'PATH'.length);
    });
    await act(async () => save.click());
    await flush();
    expect(errorsByText(container).join(' ')).toContain('PATH is reserved');
    expect(errorsByText(container).join(' ')).toContain('APP_API_KEY');
    expect(setMock).not.toHaveBeenCalled();

    // Whitespace-only value.
    await act(async () => {
      setFieldValue(input(container, 'secret-name'), 'GOOD_NAME', 'GOOD_NAME'.length);
      setFieldValue(input(container, 'secret-value'), '   ', 3);
    });
    await act(async () => save.click());
    await flush();
    expect(errorsByText(container).join(' ')).toContain('only whitespace');
    expect(setMock).not.toHaveBeenCalled();

    // Oversized value (>16 KiB).
    await act(async () => {
      setFieldValue(input(container, 'secret-value'), 'x'.repeat(16 * 1024 + 1), 16 * 1024 + 1);
    });
    await act(async () => save.click());
    await flush();
    expect(errorsByText(container).join(' ')).toContain('too large');
    expect(setMock).not.toHaveBeenCalled();
    expect(dialog.querySelector('.commands-form-error')).toBeNull();

    // Fixing the value clears the error and lets the host call through.
    await act(async () => {
      setFieldValue(input(container, 'secret-value'), 'final-value-123', 'final-value-123'.length);
    });
    setMock.mockResolvedValueOnce(
      overview({
        project: [
          ...overview().project,
          row({ name: 'GOOD_NAME', scope: 'project', updated_at: NOW }),
        ],
      }),
    );
    await act(async () => save.click());
    await flush();
    expect(setMock).toHaveBeenCalledTimes(1);
    expect(container.querySelector('[role="dialog"]')).toBeNull();
  });

  it('confirms delete in an alertdialog, cancels on Esc, and removes on confirm', async () => {
    await renderPanel();
    await act(async () => buttonByAria(container, 'Delete DEPLOY_TOKEN').click());
    let alert = container.querySelector('[role="alertdialog"]') as HTMLElement;
    expect(alert).not.toBeNull();
    expect(alert.querySelector('#secret-delete-title')?.textContent).toBe(
      'Delete secret DEPLOY_TOKEN?',
    );
    expect(alert.textContent).toContain('$DEPLOY_TOKEN');
    expect(alert.textContent).toContain('project secret');
    expect(alert.textContent).toContain('cannot be undone');
    // Cancel is focused first; Esc closes without removing.
    const cancel = Array.from(alert.querySelectorAll('button')).find(
      (candidate) => candidate.textContent === 'Cancel',
    ) as HTMLButtonElement;
    expect(document.activeElement).toBe(cancel);
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(removeMock).not.toHaveBeenCalled();

    // Reopen and confirm: the payload names the secret, scope and active workspace guard.
    await act(async () => buttonByAria(container, 'Delete DEPLOY_TOKEN').click());
    alert = container.querySelector('[role="alertdialog"]') as HTMLElement;
    const remaining = overview({ project: [] });
    removeMock.mockResolvedValueOnce(remaining);
    const confirm = alert.querySelector('.secrets-delete-confirm') as HTMLButtonElement;
    expect(confirm.textContent).toBe('Delete secret');
    await act(async () => confirm.click());
    await flush();
    expect(removeMock).toHaveBeenCalledTimes(1);
    expect(removeMock).toHaveBeenCalledWith('DEPLOY_TOKEN', 'project', WORKSPACE);
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(container.querySelector('li.secrets-row[data-secret-name="DEPLOY_TOKEN"]')).toBeNull();
    expect(container.querySelector('[data-secret-empty="project"]')?.textContent).toContain(
      'No project secrets yet',
    );
    expect(container.querySelector('li.secrets-row[data-secret-name="ELEVENLABS_API_KEY"]')).not.toBeNull();
  });

  it('keeps a host delete error inline in the alertdialog and allows retry', async () => {
    await renderPanel();
    await act(async () => buttonByAria(container, 'Delete ELEVENLABS_API_KEY').click());
    const alert = container.querySelector('[role="alertdialog"]') as HTMLElement;
    removeMock.mockRejectedValueOnce(new Error('env secret store is corrupt; it was not modified'));
    const confirm = alert.querySelector('.secrets-delete-confirm') as HTMLButtonElement;
    await act(async () => confirm.click());
    await flush();
    expect(alert.querySelector('.delete-inline-error')?.textContent).toContain(
      'env secret store is corrupt',
    );
    expect(container.querySelector('[role="alertdialog"]')).not.toBeNull();
    expect(confirm.disabled).toBe(false);

    // Retry succeeds and closes the dialog.
    removeMock.mockResolvedValueOnce(overview({ global: [] }));
    await act(async () => confirm.click());
    await flush();
    expect(removeMock).toHaveBeenCalledTimes(2);
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(container.querySelector('[data-secret-empty="global"]')).not.toBeNull();
  });

  it('shows a rotate-in-place hint for an existing name and a cap note at 100', async () => {
    listMock.mockResolvedValueOnce(
      overview({
        global: Array.from({ length: 100 }, (_, index) =>
          row({ name: `GLOBAL_${index}`, scope: 'global' }),
        ),
        project: [row({ name: 'DEPLOY_TOKEN', scope: 'project' })],
      }),
    );
    await renderPanel();
    await act(async () => buttonByText(container, 'Add secret').click());
    // Rotating hint: same name as existing project secret in the same scope.
    await act(async () => {
      setFieldValue(input(container, 'secret-name'), 'DEPLOY_TOKEN', 'DEPLOY_TOKEN'.length);
    });
    expect(container.querySelector('.secrets-rotate-note')?.textContent).toContain(
      'This will rotate the existing project secret',
    );
    // Cap note: switching to Global with a fresh name at 100/100.
    await act(async () => {
      setFieldValue(input(container, 'secret-name'), 'BRAND_NEW_KEY', 'BRAND_NEW_KEY'.length);
      input(container, 'secret-scope-global').click();
    });
    expect(container.querySelector('.secrets-cap-note')?.textContent).toContain(
      'already holds 100 secrets',
    );
    // The editor still opens and lets the user try; the host is authoritative
    // and returns the clean TooMany error inline.
    setMock.mockRejectedValueOnce(
      new Error('the global secret scope already holds the maximum of 100 secrets; remove one before adding another'),
    );
    await act(async () => {
      setFieldValue(input(container, 'secret-value'), 'cap-value-secret', 'cap-value-secret'.length);
    });
    await act(async () => (container.querySelector('.secrets-save') as HTMLButtonElement).click());
    await flush();
    expect(container.querySelector('.commands-form-error')?.textContent).toContain(
      'already holds the maximum of 100 secrets',
    );
  });
});
