// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { McpServerModal } from '../components/McpServerModal';
import { McpImportModal } from '../components/McpImportModal';
import type { McpServerInput, McpServerSetting, McpTimeouts } from '../contract';
import { setFieldValue } from '../lib/fieldEdit';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const local: McpServerSetting = {
  name: 'local', transport: 'stdio', summary: 'demo', command: 'demo', args: [], url: '',
  enabled: false, env_keys: ['PRIVATE'], header_keys: [], share_cwd: true, cwd: '/trusted',
  connected: false, tool_count: 0, prompt_count: 0, resource_count: 0,
  resource_template_count: 0, has_instructions: false, auth: 'none', auth_message: null,
  oauth: { enabled: false, configured: false, client_id: '', has_client_secret: false,
    scope: '', redirect_uri: null, auth_server_metadata_url: null },
  timeout: { startup: 1250 },
};

const remote: McpServerSetting = {
  ...local, name: 'remote', transport: 'http', command: '', url: 'https://mcp.example.test',
  share_cwd: false, cwd: undefined, header_keys: ['Authorization'], env_keys: [],
  oauth: { ...local.oauth, enabled: true, configured: true, has_client_secret: true },
  timeout: { startup: 123, execution: 123, catalog: 123 },
};

describe('MCP server timeouts in Settings', () => {
  let host: HTMLElement;
  let root: Root;
  const save = vi.fn(async (_input: McpServerInput): Promise<string | null> => 'Save failed.');
  const render = (
    server: McpServerSetting | null,
    timeoutDefaults: McpTimeouts | null | undefined,
    disabled = false,
  ) => act(() => {
    root.render(createElement(McpServerModal, {
      server, timeoutDefaults, disabled, onSave: save, onCancel: vi.fn(),
      existing: server ? [server] : [],
    }));
  });
  const advanced = () => host.querySelector<HTMLButtonElement>('.mcp-timeouts button')!;
  const field = (id: string) => host.querySelector<HTMLInputElement>('#mcp-' + id)!;
  const type = (id: string, value: string) =>
    act(() => { setFieldValue(field(id), value, value.length); });
  const submit = async () => {
    await act(async () => {
      host.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    });
  };
  beforeEach(() => {
    save.mockClear();
    host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
  });
  afterEach(() => {
    act(() => root.unmount());
    host.remove();
  });

  it('keeps server overrides collapsed and distinct from defaults until changed', async () => {
    render(local, { catalog: 7000 });
    expect(advanced().getAttribute('aria-expanded')).toBe('false');
    expect(field('timeout-catalog').disabled).toBe(true);
    act(() => advanced().click());
    expect(field('timeout-startup').value).toBe('1250');
    expect(field('timeout-catalog').value).toBe('');
    expect(field('timeout-catalog').placeholder).toBe('7000');
    expect(field('timeout-execution').placeholder).toBe('Built-in');
    type('timeout-startup', '01250');
    await submit();
    expect(save.mock.calls[0]?.[0]).not.toHaveProperty('timeout');
    type('timeout-catalog', '43200000');
    await submit();
    expect(save.mock.calls[1]?.[0]).toMatchObject({
      timeout: { startup: 1250, catalog: 43_200_000 },
      env: [{ key: 'PRIVATE', value: '' }], shareCwd: true, cwd: '/trusted',
    });
    expect(field('timeout-catalog').value).toBe('43200000');
    expect(host.textContent).toContain('Save failed.');
  });

  it('keeps write-only HTTP credentials blank and only submits a full reset deliberately', async () => {
    render(remote, {});
    act(() => advanced().click());
    for (const phase of ['startup', 'catalog', 'execution']) {
      expect(field('timeout-' + phase).value).toBe('123');
      type('timeout-' + phase, '');
    }
    await submit();
    const input = save.mock.calls[0]?.[0];
    expect(input?.timeout).toEqual({});
    expect(input?.headers).toEqual([{ key: 'Authorization', value: '' }]);
    expect(input?.oauth?.clientSecret).toBe('');
  });

  it('reopens collapsed invalid fields, focuses the first error and retains other edits', async () => {
    render(null, {});
    type('name', 'created');
    type('command', 'demo');
    act(() => advanced().click());
    type('timeout-startup', '1');
    type('timeout-catalog', '1e3');
    type('timeout-execution', '0');
    act(() => advanced().click());
    await submit();
    expect(save).not.toHaveBeenCalled();
    expect(advanced().getAttribute('aria-expanded')).toBe('true');
    expect(document.activeElement).toBe(field('timeout-catalog'));
    expect(field('timeout-catalog').getAttribute('aria-describedby')).toContain('mcp-timeout-catalog-error');
    expect(field('timeout-execution').getAttribute('aria-invalid')).toBe('true');
    type('timeout-catalog', '');
    await submit();
    expect(document.activeElement).toBe(field('timeout-execution'));
    type('timeout-execution', '10000');
    await submit();
    expect(save).toHaveBeenCalledTimes(1);
    expect(save.mock.calls[0]?.[0]).toMatchObject({
      name: 'created', command: 'demo', timeout: { startup: 1, execution: 10000 },
    });
  });

  it('keeps older hosts working without sent, displayed or inferred overrides', async () => {
    render({ ...local, timeout: undefined }, undefined);
    expect(advanced()).toBeNull();
    await submit();
    expect(save).toHaveBeenCalledOnce();
    expect(save.mock.calls[0]?.[0]).not.toHaveProperty('timeout');
  });

  it('prevents stale or malformed settings and busy forms from changing the server', async () => {
    render(remote, {});
    act(() => advanced().click());
    type('timeout-catalog', '200');
    render(remote, {}, true);
    expect(field('timeout-catalog').disabled).toBe(true);
    await submit();
    render(remote, { execution: 42 });
    await submit();
    render({ ...remote, timeout: { catalog: 2000 } }, {});
    await submit();
    expect(host.textContent).toContain('Timeout settings changed');
    render({ ...remote, timeout: null }, {});
    await submit();
    render(remote, undefined);
    await submit();
    render(remote, { startup: 'private-unknown' } as unknown as McpTimeouts);
    await submit();
    expect(host.innerHTML).not.toContain('private-unknown');
    expect(save).not.toHaveBeenCalled();
  });

  it('shows a fixed repair hint for an invalid saved timeout and leaves it untouched', async () => {
    render({ ...local, timeout: null }, {});
    expect(host.textContent).toContain('Check the timeouts in your global MCP configuration');
    expect(host.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
    await submit();
    expect(save).not.toHaveBeenCalled();
  });

  it('displays validated import overrides and submits only reviewed names', async () => {
    const onImport = vi.fn(async () => null);
    act(() => root.render(createElement(McpImportModal, {
      preview: { review_id: 'test-review', file_name: 'opencode.json', path: '/work/opencode.json', notices: [], servers: [{
        enabled: false, env_keys: [], header_keys: [], importable: true, replaces_existing: true,
        notices: [], name: 'demo', kind: 'local', summary: 'tools', timeout: { catalog: 1500 },
      }] },
      onImport, onCancel: vi.fn(),
    })));
    expect(host.querySelector('[data-import-server="demo"]')?.textContent).toContain('Catalog 1500 ms');
    expect(onImport).not.toHaveBeenCalled();
    await act(async () => host.querySelector<HTMLButtonElement>('.mcp-import-actions .button-primary')!.click());
    expect(onImport).toHaveBeenCalledWith(['demo']);
  });
});
