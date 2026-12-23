// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, onTestFinished, vi } from 'vitest';
import { App } from '../App';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import { openInEditor, revealInFileManager } from '../contract';
import { assistantMessage, snapshot, textPart, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));

it('passes the literal file name or an explicit project root and never retries a stale editor request', async () => {
  invoke.mockReset().mockRejectedValue(new Error('The project changed.'));
  const path = ' spaced file.md ';
  const expectedWorkspace = '/work/demo';
  await expect(openInEditor(path, 'zed', expectedWorkspace)).rejects.toThrow('project changed');
  await expect(revealInFileManager(path, expectedWorkspace)).rejects.toThrow('project changed');
  await expect(revealInFileManager(null, expectedWorkspace)).rejects.toThrow('project changed');
  expect(invoke.mock.calls).toEqual([
    ['open_in_editor', { path, editor: 'zed', expectedWorkspace }],
    ['reveal_in_file_manager', { path, expectedWorkspace }],
    ['reveal_in_file_manager', { path: null, expectedWorkspace }],
  ]);
});

it.each(['C:/Local/First', '/work/first'])('binds visible editor and reveal actions to %s, then rejects both after close', async expectedWorkspace => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('matchMedia', () => ({
    matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn(),
  }));
  const scroll = Element.prototype.scrollIntoView;
  Element.prototype.scrollIntoView = vi.fn();
  localStorage.clear();
  const path = 'src/sample.txt';
  const session = snapshot({ workspace_path: expectedWorkspace, messages: [
    userMessage('ask', 'Source?'),
    assistantMessage('answer', [textPart('[Source](src/sample.txt)')]),
  ] });
  invoke.mockReset().mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return session;
      case 'open_in_editors': return [
        { id: 'system', label: 'System default', available: true },
        { id: 'zed', label: 'Zed', available: true },
      ];
      case 'open_in_editor': case 'reveal_in_file_manager': return null;
      case 'read_workspace_file': return {
        path, name: 'sample.txt', dir: 'src', extension: 'txt', language: null,
        size: 3, mtime_ms: 41, binary: false, truncated: false, content: 'one',
      };
      case 'workspace_file_stat': return { mtime_ms: 41, size: 3 };
      case 'get_home_overview': return { workspace_path: expectedWorkspace, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions': case 'list_projects':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected command ' + name);
    }
  });
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  onTestFinished(() => {
    act(() => { hideContextMenu(); root.unmount(); });
    host.remove();
    Element.prototype.scrollIntoView = scroll;
    localStorage.clear();
    vi.unstubAllGlobals();
  });
  await act(async () => root.render(createElement(App)));
  const press = async (selector: string) => {
    const button = host.querySelector<HTMLElement>(selector);
    expect(button, selector).not.toBeNull();
    await act(async () => button!.click());
  };
  await press('.md-body .md-reply-link');
  await act(async () => { await vi.dynamicImportSettled(); });
  await press('[data-open-in-editor]');
  await press('[data-open-in-menu]');
  const actions = () => getContextMenuRequest()!.sections.flatMap(group => group.items);
  const reveal = actions().find(item => item.id === 'reveal')!;
  await act(async () => { hideContextMenu(); await reveal.onSelect(); });
  const calls = () => invoke.mock.calls.filter(([name]) => ['open_in_editor', 'reveal_in_file_manager'].includes(name));
  expect(calls()).toEqual([
    ['open_in_editor', { path, editor: 'zed', expectedWorkspace }],
    ['reveal_in_file_manager', { path, expectedWorkspace }],
  ]);
  await press('[data-open-in-menu]');
  const stale = actions().filter(item => item.id === 'editor:zed' || item.id === 'reveal');
  expect(stale).toHaveLength(2);
  act(() => hideContextMenu());
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  expect(host.querySelector('.file-viewer-layer')).toBeNull();
  for (const item of stale) await act(async () => { await item.onSelect(); });
  expect(calls()).toHaveLength(2);
});
