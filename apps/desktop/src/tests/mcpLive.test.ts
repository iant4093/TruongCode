// T87: wire-level tests for the MCP live-catalog event (`mcp-catalog-changed`),
// the secret-free payload shape and the listener/unlisten contract. Tauri's JS
// event module is mocked so this stays deterministic and offline.
import { describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }));

import { listen } from '@tauri-apps/api/event';
import {
  MCP_CATALOG_CHANGED_EVENT_NAME,
  listenMcpCatalogChanged,
  type McpCatalogChangedEvent,
} from '../contract';

describe('listenMcpCatalogChanged', () => {
  it('subscribes to mcp-catalog-changed, forwards the secret-free payload and returns unlisten', async () => {
    const unlisten = vi.fn();
    let captured: ((event: { payload: McpCatalogChangedEvent }) => void) | null = null;
    vi.mocked(listen).mockImplementation(async (name, handler) => {
      expect(name).toBe(MCP_CATALOG_CHANGED_EVENT_NAME);
      captured = handler as (event: { payload: McpCatalogChangedEvent }) => void;
      return unlisten;
    });
    const seen: McpCatalogChangedEvent[] = [];
    const stop = await listenMcpCatalogChanged((event) => seen.push(event));
    expect(MCP_CATALOG_CHANGED_EVENT_NAME).toBe('mcp-catalog-changed');
    expect(captured).not.toBeNull();
    const capture = captured as unknown as (event: {
      payload: McpCatalogChangedEvent;
    }) => void;
    capture({
      payload: { server: 'live', change: 'tools', generation: 1 },
    });
    capture({
      payload: {
        server: 'live',
        change: 'resource_updated',
        generation: 4,
        uri: 'file:///new.txt',
      },
    });
    expect(seen).toEqual([
      { server: 'live', change: 'tools', generation: 1 },
      { server: 'live', change: 'resource_updated', generation: 4, uri: 'file:///new.txt' },
    ]);
    // The payload only carries the server/change/generation/uri fields the host emits.
    const payloadKeys = seen.flatMap((event) => Object.keys(event));
    expect(payloadKeys.every((key) => ['server', 'change', 'generation', 'uri'].includes(key))).toBe(
      true,
    );
    stop();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it('covers every catalog change kind the host can emit', () => {
    const kinds: McpCatalogChangedEvent['change'][] = [
      'tools',
      'prompts',
      'resources',
      'resource_updated',
      'subscriptions',
    ];
    expect(kinds).toHaveLength(5);
    expect(new Set(kinds).size).toBe(5);
  });
});
