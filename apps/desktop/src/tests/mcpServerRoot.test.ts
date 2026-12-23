// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { McpServerModal } from '../components/McpServerModal';
import { pickMcpDirectory, type McpServerInput, type McpServerSetting } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';
import { mcpFormFromServer, mcpServerInputFromForm, validateMcpServerForm } from '../lib/settings';

vi.mock('../contract', async (importOriginal) => ({
  ...await importOriginal<typeof import('../contract')>(),
  pickMcpDirectory: vi.fn(),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe('the local MCP launch directory', () => {
  let host: HTMLDivElement;
  let root: Root;
  const save = vi.fn(async (_input: McpServerInput) => null);
  function render() {
    act(() => {
      root.render(createElement(McpServerModal, {
        server: null, existing: [], onSave: save, onCancel: vi.fn(),
      }));
    });
  }
  function field(selector: string) { return host.querySelector<HTMLInputElement>(selector)!; }
  function fill(selector: string, value: string) {
    act(() => setFieldValue(field(selector), value, value.length));
  }
  function toggle() { return host.querySelector<HTMLButtonElement>('[aria-label="Share as MCP root"]')!; }
  function basic() {
    render();
    fill('#mcp-name', 'example');
    fill('#mcp-command', 'server');
  }
  async function submit() {
    await act(async () => { host.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })); });
  }

  beforeEach(() => {
    vi.resetAllMocks();
    save.mockResolvedValue(null);
    host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
  });
  afterEach(() => { act(() => root.unmount()); host.remove(); });

  it('browses without opting in, then submits the specific shared location', async () => {
    basic();
    expect(toggle().disabled).toBe(true);
    vi.mocked(pickMcpDirectory).mockResolvedValue('C:\\User files\\work');
    await act(async () => { field('.mcp-directory button').click(); });
    expect(field('#mcp-directory').value).toBe('C:\\User files\\work');
    expect(toggle().getAttribute('aria-checked')).toBe('false');
    expect(toggle().getAttribute('aria-describedby')).toBe('mcp-root-hint');
    act(() => toggle().click());
    await submit();
    expect(save.mock.calls[0][0]).toMatchObject({ cwd: 'C:\\User files\\work', shareCwd: true });
  });

  it('rejects unknown directory scope, focuses the error and drops consent on edits', async () => {
    basic();
    fill('#mcp-directory', 'relative');
    act(() => toggle().click());
    await submit();
    expect(save).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(field('#mcp-directory'));
    expect(host.querySelector('#mcp-directory-error')?.textContent).toContain('absolute');
    for (const [selector, value] of [['#mcp-directory','/absolute'],['#mcp-command','other'],['#mcp-args','--new']]) {
      fill(selector, value);
      expect(toggle().getAttribute('aria-checked')).toBe('false');
      act(() => toggle().click());
      expect(toggle().getAttribute('aria-checked')).toBe('true');
    }
    act(() => field('input[name="mcp-transport"][value="http"]').click());
    expect(toggle()).toBeNull();
    expect(host.querySelector('#mcp-directory')).toBeNull();
    fill('#mcp-url','https://example.invalid');
    await submit();
    expect(save).toHaveBeenCalledOnce();
    expect(save.mock.calls[0][0]).not.toHaveProperty('cwd');
    expect(save.mock.calls[0][0]).not.toHaveProperty('shareCwd');
  });

  it('ignores a late directory choice when the local command has changed', async () => {
    basic();
    let resolve!: (value: string) => void;
    vi.mocked(pickMcpDirectory).mockReturnValue(new Promise((done) => { resolve = done; }));
    act(() => field('.mcp-directory button').click());
    fill('#mcp-command', 'another');
    await act(async () => resolve('/other-directory'));
    expect(field('#mcp-directory').value).toBe('');
    expect(toggle().disabled).toBe(true);
  });

  it('distinguishes removing an existing root and omitting fields on new servers', () => {
    const form = mcpFormFromServer(null);
    expect(mcpServerInputFromForm(form)).not.toHaveProperty('cwd');
    const local = { name: 'example', command: 'server', args: [], enabled: true, transport: 'stdio',
      cwd: '/existing', share_cwd: true, env_keys: [], header_keys: [], url: '', summary: 'server',
      connected: false, tool_count: 0, prompt_count: 0, resource_count: 0, resource_template_count: 0,
      has_instructions: false, auth: 'none', auth_message: null,
      oauth: { enabled: true, configured: false, client_id: null, has_client_secret: false,
        scope: null, redirect_uri: null, auth_server_metadata_url: null },
    } satisfies McpServerSetting;
    const shared = mcpFormFromServer(local);
    expect(mcpServerInputFromForm(shared)).toMatchObject({ cwd: '/existing', shareCwd: true });
    const clear = { ...shared, cwd: '', shareCwd: false };
    expect(mcpServerInputFromForm(clear)).toMatchObject({ cwd: '', shareCwd: false });
    for (const cwd of ['relative', '//network/path', 'C:relative', '', '/folder ', '/x\n', '/x'.repeat(2048)]) {
      expect(validateMcpServerForm({ ...shared, cwd }, []).cwd).toBeTruthy();
    }
  });
});
