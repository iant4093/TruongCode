// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { invoke } from '@tauri-apps/api/core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { listOpenInEditors, openInTerminal, type OpenInEditor } from '../contract';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { FilesPanel } from '../components/FilesPanel';
import { QuickOpen } from '../components/QuickOpen';
import {
  defaultOpenInEditor,
  editorIdFromMenuId,
  offeredEditors,
  openInButtonLabel,
  openInMenuSections,
  quickOpenMenuSections,
  terminalMenuSections,
} from '../lib/openIn';

vi.mock('@tauri-apps/api/core', async (original) => ({
  ...await original<typeof import('@tauri-apps/api/core')>(),
  invoke: vi.fn(),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const vscode = { id: 'vscode', label: 'VS Code', available: true };
const terminal = { id: 'pwsh', label: 'PowerShell 7', available: true };
const choices = [
  terminal,
  { id: 'windows-terminal', label: 'Windows Terminal', available: false },
  vscode,
  { id: 'shell', label: 'Unknown', available: true },
];
const row = { path: 'docs; code/go.cmd', dir: 'docs; code', name: 'go.cmd' };

it('never offers a terminal or unknown application as the default editor', () => {
  expect(offeredEditors(choices)).toEqual([vscode]);
  expect(defaultOpenInEditor([terminal])).toBe('system');
  expect(openInButtonLabel([terminal, vscode])).toBe('Open in VS Code');
  expect(editorIdFromMenuId('terminal:pwsh')).toBeNull();
  expect(editorIdFromMenuId('editor:pwsh')).toBeNull();
  expect(terminalMenuSections([vscode])).toEqual([]);
  const options = { editors: choices, defaultEditorId: 'vscode', revealLabel: 'Reveal' };
  for (const sections of [openInMenuSections(options), quickOpenMenuSections(options)]) {
    const group = sections.find((section) => section.id === 'terminals');
    expect(group?.items.map((item) => item.id)).toEqual(['terminal:pwsh']);
  }
});

it('only sends an installed-terminal id, relative path and originating workspace over IPC', async () => {
  await listOpenInEditors(true);
  expect(invoke).toHaveBeenCalledWith('open_in_editors', { includeTerminals: true });
  await listOpenInEditors();
  expect(invoke).toHaveBeenCalledWith('open_in_editors');
  await openInTerminal(row.path, 'pwsh', 'C:/First');
  expect(invoke).toHaveBeenCalledWith('open_in_terminal', {
    path: row.path, terminal: 'pwsh', expectedWorkspace: 'C:/First',
  });
});

describe('external terminal actions', () => {
  let root: Root;
  let host: HTMLDivElement;
  const open = vi.fn();
  beforeEach(() => {
    vi.useFakeTimers();
    open.mockClear();
    Element.prototype.scrollIntoView = vi.fn();
    host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === 'list_workspace_tree') return { files: [row], limit: 2000, truncated: false };
      if (command === 'search_workspace_files') return [row];
      throw new Error('unexpected command ' + command);
    });
  });
  afterEach(() => {
    act(() => { hideContextMenu(); root.unmount(); });
    host.remove();
    vi.useRealTimers();
    vi.mocked(invoke).mockReset();
  });
  function option() {
    const item = getContextMenuRequest()?.sections.flatMap((s) => s.items)
      .find((item) => item.id === 'terminal:pwsh');
    expect(item?.label).toBe('PowerShell 7');
    expect(item?.restoreFocusOnSelect).toBe(true);
    return item!;
  }
  function context(selector: string) {
    const target = host.querySelector<HTMLElement>(selector)!;
    act(() => { target.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true })); });
    return option();
  }
  async function tree(workspacePath: string, editors: OpenInEditor[] = choices) {
    await act(async () => root.render(createElement(FilesPanel, {
      open: true, workspacePath, editors, activePath: null, revealLabel: 'Reveal',
      onClose: vi.fn(), onOpenFile: vi.fn(), onOpenInEditor: open, onReveal: vi.fn(),
    })));
  }

  it('offers the project root, ignores a detached menu and hides the action if no terminal was found', async () => {
    await tree('C:/first');
    const button = '[aria-label="Open project in external terminal"]';
    act(() => host.querySelector<HTMLButtonElement>(button)!.click());
    const action = option();
    action.onSelect();
    expect(open).toHaveBeenCalledWith(null, 'pwsh');
    await tree('C:/other', [vscode]);
    expect(host.querySelector(button)).toBeNull();
    action.onSelect();
    expect(open).toHaveBeenCalledTimes(1);
  });

  it('uses the selected tree path for files and folders without changing the default editor', async () => {
    await tree('C:/first');
    const folder = '[data-tree-path="docs; code"]';
    context(folder).onSelect();
    expect(open).toHaveBeenCalledWith(row.dir, 'pwsh');
    act(() => host.querySelector<HTMLElement>(folder)!.click());
    context('[data-tree-path="docs; code/go.cmd"]').onSelect();
    expect(open).toHaveBeenCalledWith(row.path, 'pwsh');
    getContextMenuRequest()?.sections.flatMap((section) => section.items)
      .find((item) => item.id === 'file-open-editor')?.onSelect();
    expect(open).toHaveBeenLastCalledWith(row.path, null);
    expect(open).toHaveBeenCalledTimes(3);
  });

  it('rejects stale Quick Open rows after dismissal', async () => {
    await act(async () => root.render(createElement(QuickOpen, {
      onDismiss: vi.fn(), onChoose: vi.fn(), editors: choices, revealLabel: 'Reveal',
      onOpenInEditor: open, onReveal: vi.fn(),
    })));
    await act(async () => vi.advanceTimersByTimeAsync(1).then(() => undefined));
    const action = context('[data-path="docs; code/go.cmd"]');
    action.onSelect();
    expect(open).toHaveBeenCalledWith(row.path, 'pwsh');
    act(() => root.render(null));
    action.onSelect();
    expect(open).toHaveBeenCalledTimes(1);
  });
});
