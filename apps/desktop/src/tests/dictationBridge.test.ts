import { describe, expect, it, vi } from 'vitest';
import { beginDictation, endDictation, type DictationEvent } from '../contract';

const host = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: host.invoke,
  Channel: class {
    constructor(public onmessage: (event: DictationEvent) => void) {}
  },
}));

describe('native dictation bridge', () => {
  it('sends only the workspace and a private reply channel, then addresses the same ticket', async () => {
    const receive = vi.fn();
    host.invoke.mockResolvedValueOnce('ticket');
    const id = await beginDictation('/src/project', receive);
    const [name, input] = host.invoke.mock.calls[0]!;
    expect(name).toBe('begin_dictation');
    expect(Object.keys(input).sort()).toEqual(['events', 'expectedWorkspace']);
    expect(input.expectedWorkspace).toBe('/src/project');
    input.events.onmessage({ type: 'ready' });
    await endDictation(id, false);
    input.events.onmessage({ type: 'finished', text: 'Review the parser' });
    expect(receive.mock.calls).toEqual([[{ type: 'ready' }], [{ type: 'finished', text: 'Review the parser' }]]);
    expect(host.invoke).toHaveBeenNthCalledWith(2, 'end_dictation', { id: 'ticket', cancel: false });
    await endDictation(id, true);
    expect(host.invoke).toHaveBeenNthCalledWith(3, 'end_dictation', { id: 'ticket', cancel: true });
  });
});
