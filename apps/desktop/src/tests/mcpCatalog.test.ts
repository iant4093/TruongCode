import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { mcpCatalogRefresh } from '../lib/mcpCatalog';

describe('MCP catalog refresh', () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });

  it('bounds in-flight reads and lets a slow prompt query coexist with the picker', async () => {
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => { finish = resolve; });
    const prompts = vi.fn(async () => pending);
    const overview = vi.fn(async () => {});
    const refresh = mcpCatalogRefresh(prompts, overview);
    refresh.reconnected();
    for (let i = 0; i < 10; i++) {
      await vi.advanceTimersByTimeAsync(12);
      refresh.changed('prompts');
    }
    await vi.advanceTimersByTimeAsync(100);
    expect(prompts).toHaveBeenCalledTimes(1);
    expect(overview).toHaveBeenCalledTimes(2);
    finish();
    await vi.advanceTimersByTimeAsync(100);
    expect(prompts).toHaveBeenCalledTimes(2);
    expect(overview).toHaveBeenCalledTimes(2);
    refresh.dispose();
  });

  it('drops queued notifications and in-flight follow-ups on an owner change', async () => {
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => { finish = resolve; });
    const prompts = vi.fn(async () => pending);
    const overview = vi.fn(async () => {});
    const refresh = mcpCatalogRefresh(prompts, overview);
    refresh.reconnected();
    await vi.advanceTimersByTimeAsync(80);
    refresh.changed('prompts');
    refresh.dispose();
    finish();
    refresh.changed('tools');
    await vi.advanceTimersByTimeAsync(100);
    expect(prompts).toHaveBeenCalledTimes(1);
    expect(overview).not.toHaveBeenCalled();
  });
});
