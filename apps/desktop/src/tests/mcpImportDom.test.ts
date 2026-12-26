// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { McpPanel } from '../components/SettingsPanels';
import { applyOpencodeMcpImport, type McpImportPreview, type SettingsOverview } from '../contract';

const host = vi.hoisted(() => ({ invoke: vi.fn(), open: vi.fn(), preview: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: host.open }));

const path = '/work/opencode.jsonc';
const reviewId = '983f1481-16da-48a1-a691-4a231e562c77';
const preview: McpImportPreview = {
  review_id: reviewId, path, file_name: 'opencode.jsonc', notices: [],
  servers: ['one', 'two', 'bad'].map((name) => ({
    name, kind: 'local', enabled: false, summary: 'example', env_keys: [], header_keys: [],
    importable: name !== 'bad', replaces_existing: false, notices: [],
  })),
};
const overview: SettingsOverview = {
  config_path: 'global.toml', title_model: null, subagent_model: null, general_model: null,
  auto_resume: true, websearch_provider: 'auto', tavily_key_set: false, exa_key_set: false,
  custom_agents: [], custom_agent_notices: [], custom_agent_rows: [], custom_commands: [],
  custom_command_notices: [], custom_skill_rows: [], custom_skill_notices: [], permissions: [], mcp_servers: [],
};

let container: HTMLDivElement;
let root: Root;
function render(workspacePath: string) {
  const unused = vi.fn(async () => null);
  act(() => root.render(createElement(McpPanel, {
    key: workspacePath, workspacePath, sessionId: null,
    phase: 'ready', busy: false, locked: false, overview, loading: false, error: null,
    onRetry: vi.fn(), onUpsertServer: unused, onDeleteServer: unused, onSetServerEnabled: unused,
    onStartMcpOAuth: unused, onSignOutMcp: unused, onRetryMcpAuth: unused,
    onApplyImport: async (id, names) => {
      await applyOpencodeMcpImport(id, names);
      return null;
    },
  })));
}
const pick = () => act(async () => container.querySelector<HTMLButtonElement>('.mcp-import-server')!.click());
const button = (text: string) => Array.from(container.querySelectorAll('button'))
  .find((node) => node.textContent === text)!;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  host.open.mockResolvedValue(path);
  host.preview.mockResolvedValue(preview);
  host.invoke.mockImplementation(async (command) => {
    if (command === 'preview_opencode_mcp_import') return host.preview();
    if (command === 'apply_opencode_mcp_import') return { imported: ['two'], replaced: [] };
    if (command !== 'cancel_opencode_mcp_import') throw new Error('Unexpected command');
  });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  render('/work');
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

it('applies only checked rows using the issued identity without passing another file path', async () => {
  await pick();
  expect(host.invoke.mock.calls).toEqual([
    ['preview_opencode_mcp_import', { path, workspacePath: '/work', sessionId: null }],
  ]);
  expect(container.querySelector<HTMLInputElement>('[aria-label="Import bad"]')!.disabled).toBe(true);
  act(() => container.querySelector<HTMLInputElement>('[aria-label="Import one"]')!.click());
  await act(async () => button('Import 1 server').click());
  expect(host.invoke.mock.calls.slice(1)).toEqual([
    ['apply_opencode_mcp_import', { reviewId, names: ['two'] }],
  ]);
  expect(container.querySelector('[role="dialog"]')).toBeNull();
});

it('releases only the displayed review on cancel or leaving the workspace', async () => {
  await pick();
  await act(async () => button('Cancel').click());
  const next = '0ea630ea-a280-49df-a186-b2a68b96fb3e';
  host.preview.mockResolvedValueOnce({ ...preview, review_id: next });
  await pick();
  render('/other');
  expect(host.invoke.mock.calls.filter(([name]) => name !== 'preview_opencode_mcp_import')).toEqual([
    ['cancel_opencode_mcp_import', { reviewId }],
    ['cancel_opencode_mcp_import', { reviewId: next }],
  ]);
});

it('leaves a canceled picker alone and restores focus after dismissing a review with Escape', async () => {
  host.open.mockResolvedValueOnce(null);
  await pick();
  expect(host.invoke).not.toHaveBeenCalled();
  const trigger = container.querySelector<HTMLButtonElement>('.mcp-import-server')!;
  expect(trigger.disabled).toBe(false);
  await pick();
  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Escape', bubbles: true, cancelable: true,
    }));
  });
  expect(document.activeElement).toBe(trigger);
  expect(host.invoke.mock.calls.slice(1)).toEqual([['cancel_opencode_mcp_import', { reviewId }]]);
});

it('ignores a late picker and revokes a late preview without opening either on a new owner', async () => {
  let finishPicker!: (path: string) => void;
  host.open.mockReturnValueOnce(new Promise<string>((resolve) => { finishPicker = resolve; }));
  await pick();
  render('/other');
  await act(async () => finishPicker(path));
  expect(host.invoke).not.toHaveBeenCalled();
  let finishReview!: (data: McpImportPreview) => void;
  host.preview.mockReturnValueOnce(new Promise<McpImportPreview>((resolve) => { finishReview = resolve; }));
  await pick();
  render('/next');
  await act(async () => finishReview(preview));
  expect(host.invoke.mock.calls).toEqual([
    ['preview_opencode_mcp_import', { path, workspacePath: '/other', sessionId: null }],
    ['cancel_opencode_mcp_import', { reviewId }],
  ]);
  expect(container.querySelector('[role="dialog"]')).toBeNull();
});
