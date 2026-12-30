// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { App } from '../App';
import { defaultPreferences, savePreferences } from '../lib/preferences';
import { saveProjectName } from '../lib/projectNames';
import { session, SESSION_ID_2, snapshot } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));

it('keeps a PDF-only draft with its chat through navigation without reading it again', async () => {
  const first = session(), other = session({ id: SESSION_ID_2, title: 'Other chat' });
  const data = snapshot({ session: first, sessions: [first, other] });
  savePreferences({ ...defaultPreferences(), interfaceLayout: 'inbox' });
  saveProjectName(data.workspace_path, undefined, 'Night shift');
  invoke.mockImplementation(async (name, args) => {
    switch (name) {
      case 'bootstrap': return data;
      case 'load_session': return { ...data, session: args.sessionId === first.id ? first : other };
      case 'get_home_overview': return { workspace_path: data.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'pending_questions': case 'pending_secret_requests': case 'list_projects': case 'list_empty_sessions':
        return [];
      default: throw new Error('Unexpected request ' + name);
    }
  });
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const scroll = Element.prototype.scrollIntoView;
  const row = (key: string) => host.querySelector<HTMLButtonElement>('[data-testid="inbox-' + key + '"]')!;
  const name = 'private-notes.pdf', body = '%PDF-1.4\n%%EOF';
  const reads = vi.fn();
  try {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
    vi.stubGlobal('FileReader', class {
      result = '';
      onload?: () => void;
      readAsDataURL(file: File) {
        reads(file.name);
        this.result = 'data:application/pdf;base64,' + btoa(body);
        queueMicrotask(() => this.onload?.());
      }
    });
    Element.prototype.scrollIntoView = vi.fn();
    await act(async () => root.render(createElement(App)));
    await act(async () => {
      const paste = new Event('paste', { bubbles: true, cancelable: true });
      const files = [new File([body], name, { type: 'application/pdf' })];
      Object.defineProperty(paste, 'clipboardData', { value: { files, types: ['Files'] } });
      host.querySelector('.composer-input')!.dispatchEvent(paste);
    });
    const draft = () => row('draft-row-' + first.id);
    expect(draft().title).toContain(first.title + ' · 1 file — Draft · Night shift');
    expect(draft().title).not.toContain('image');
    await act(async () => row('row-' + other.id).click());
    expect(draft().title).toContain(first.title + ' · 1 file — Draft · Night shift');
    expect(draft().hasAttribute('aria-current')).toBe(false);
    expect(host.innerHTML).not.toContain(name);
    expect(host.innerHTML).not.toContain(btoa(body));
    await act(async () => draft().click());
    expect(draft().getAttribute('aria-current')).toBe('true');
    expect(host.querySelector('[aria-label="Restore unsent attachments"]')).not.toBeNull();
    expect(reads.mock.calls).toEqual([[name]]);
    expect(invoke.mock.calls.filter(([cmd]) => cmd === 'load_session').map(([, args]) => args.sessionId))
      .toEqual([other.id, first.id]);
    expect(invoke.mock.calls.some(([cmd]) => /^(send_|queue_|steer_|read_workspace_file)/.test(cmd))).toBe(false);
  } finally {
    act(() => root.unmount());
    host.remove();
    localStorage.clear();
    Element.prototype.scrollIntoView = scroll;
    vi.unstubAllGlobals();
  }
});
