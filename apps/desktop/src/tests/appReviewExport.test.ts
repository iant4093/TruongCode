// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { App } from '../App';
import { assistantMessage, SESSION_ID, SESSION_ID_2, snapshot, textPart, userMessage } from './fixtures';

const host = vi.hoisted(() => ({ invoke: vi.fn(), save: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ save: host.save }));

it('binds native Review from the shell through retry and Save, never painting an unconfirmed or foreign result', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('innerWidth', 1280);
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  const scroll = Element.prototype.scrollIntoView;
  Element.prototype.scrollIntoView = vi.fn();
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  const reviewTicket = '10000000-1000-4000-9000-000000000001';
  const saveTicket = '10000000-1000-4000-9000-000000000002';
  const workspace = 'C:/work/project';
  const destination = 'C:/out/report.patch';
  const reviews: unknown[] = [];
  const exports: unknown[] = [];
  host.save.mockResolvedValue(destination);
  host.invoke.mockImplementation(async (name: string, args?: unknown) => {
    switch (name) {
      case 'bootstrap': return snapshot({ workspace_path: workspace, messages: [
        userMessage('prompt', 'Review changes'), assistantMessage('reply', [textPart('Done.')]),
      ] });
      case 'get_home_overview': return { workspace_path: workspace, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'prune_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      case 'review_changes':
        reviews.push(args);
        return {
          session_id: reviews.length === 1 ? SESSION_ID_2 : SESSION_ID,
          source: 'session', ignore_whitespace: false, review_ticket: reviews.length === 2 ? null : reviewTicket,
          baseline: { snapshot_id: 'snap', created_at: 1, snapshots: 1 },
          totals: { files: 1, additions: 1, deletions: 1, truncated: false },
          files: [{ path: 'src/a.txt', status: 'modified', additions: 1, deletions: 1, truncated: false,
            binary: false, diff: '--- a/src/a.txt\n+++ b/src/a.txt\n@@ -1 +1 @@\n-old\n+approved text\n' }],
        };
      case 'prepare_review_export': exports.push([name, args]); return saveTicket;
      case 'export_reviewed_patch':
        exports.push([name, args]);
        return { path: destination, bytes: 12, files: 1, skipped: 0, binary: 0, truncated: 0 };
      default: throw new Error('Unexpected request ' + name);
    }
  });
  const click = async (selector: string) => {
    const button = container.querySelector<HTMLButtonElement>(selector);
    expect(button?.disabled, selector).toBe(false);
    await act(async () => { button?.click(); });
    await act(async () => vi.dynamicImportSettled());
  };
  try {
    localStorage.clear();
    await act(async () => root.render(createElement(App)));
    expect(reviews).toEqual([]);
    await click('[data-dock-trigger="review"]');
    for (const problem of ['different review', 'Refresh Review']) {
      expect(container.querySelector('.review-state-error')?.textContent).toContain(problem);
      expect(container.querySelector('[data-review-diff], .review-open-file, [data-review-anchor]')).toBeNull();
      expect(container.textContent).not.toContain('approved text');
      await click('.review-state-error button');
    }
    const expected = { source: 'session', base: null, sessionId: SESSION_ID, ignoreWhitespace: false, expectedWorkspace: workspace };
    expect(reviews).toEqual([expected, expected, expected]);
    expect(container.querySelector('[data-review-diff]')?.textContent).toContain('approved text');
    await click('[data-testid="review-export-file-patch"]');
    expect(host.save).toHaveBeenCalledTimes(1);
    expect(exports).toEqual([
      ['prepare_review_export', { reviewTicket, scope: { kind: 'file', path: 'src/a.txt' } }],
      ['export_reviewed_patch', { saveTicket, path: destination }],
    ]);
    expect(host.invoke.mock.calls.some(([key]) => ['export_review_patch', 'send_prompt', 'read_workspace_file'].includes(key))).toBe(false);
  } finally {
    act(() => root.unmount());
    container.remove();
    localStorage.clear();
    Element.prototype.scrollIntoView = scroll;
    vi.unstubAllGlobals();
  }
});
