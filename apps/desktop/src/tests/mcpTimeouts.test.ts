import { describe, expect, it } from 'vitest';
import {
  mcpTimeoutSummary,
  readMcpTimeouts,
  timeoutChange,
  timeoutDraft,
} from '../lib/mcpTimeouts';

describe('MCP timeout overrides', () => {
  it('distinguishes untouched values, exact bounds, individual resets and clearing all', () => {
    const original = { startup: 4200, catalog: 4200, execution: 4200 };
    const draft = timeoutDraft(original);
    expect(timeoutChange(draft, original)).toEqual({ invalid: [], timeout: undefined });
    expect(timeoutChange({ ...draft, execution: '04200' }, original).timeout).toBeUndefined();
    expect(timeoutChange({ startup: '1', catalog: '', execution: '43200000' }, original))
      .toEqual({ invalid: [], timeout: { startup: 1, execution: 43_200_000 } });
    expect(timeoutChange(timeoutDraft(), original).timeout).toEqual({});
    expect(timeoutChange(timeoutDraft(), {}).timeout).toBeUndefined();
  });

  it.each(['0', '43200001', '-1', '2.5', '+1', '1e3', '1 2', '   ', '12ms', '0x100', '９', '9'.repeat(80)])(
    'does not submit even a partial change for invalid input %s',
    (catalog) => {
      expect(timeoutChange({ startup: '42', catalog, execution: '52' }, { catalog: 17 }))
        .toEqual({ invalid: ['catalog'], timeout: undefined });
    },
  );

  it('labels only explicit validated values in fixed order, without unknown keys or data', () => {
    expect(mcpTimeoutSummary({ execution: 200, startup: 120 })).toBe('Startup 120 ms · Execution 200 ms');
    expect(mcpTimeoutSummary({})).toBeNull();
    expect(mcpTimeoutSummary(undefined)).toBeNull();
    for (const invalid of [
      null, [], 42, { startup: 0 }, { catalog: 43_200_001 }, { execution: 100.2 },
      { execution: 'private' }, { startup: 50, private: 1 }, { startup: null }, { execution: [] },
    ]) {
      expect(readMcpTimeouts(invalid)).toBeNull();
      expect(mcpTimeoutSummary(invalid)).toBe('Invalid timeout settings');
    }
  });
});
