// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { effectiveKeymap } from '../lib/keymap';
import { KeyboardTabLoad, type TabDestination } from '../lib/tabNavigation';

const order = [
  { id: 'a', sessionId: 'chat' },
  { id: 'b', sessionId: 'second' },
  { id: 'a-copy', sessionId: 'chat' },
];
const resolve = (id: string): TabDestination | undefined => {
  const tab = order.find((row) => row.id === id);
  return tab && { ...tab, workspace: '/work/demo', createdAt: 10 };
};

describe('keyboard navigation snapshots', () => {
  let load: KeyboardTabLoad;
  beforeEach(() => {
    load = new KeyboardTabLoad(resolve('b')!, effectiveKeymap({}, false), false);
    load.pick(order, { step: 1 }, resolve);
  });
  afterEach(() => load.cancel());

  it('wraps both directions by view, drops redundant follow-ups, and ignores empty slots', () => {
    expect(load.followUp(order, resolve)).toEqual(resolve('a-copy'));
    load.pick(order, { step: 1 }, resolve);
    expect(load.followUp(order, resolve)).toEqual(resolve('a'));
    load.pick(order, { step: -1 }, resolve);
    load.pick(order, { index: 8 }, resolve);
    expect(load.followUp(order, resolve)).toEqual(resolve('a-copy'));
    load.pick(order, { step: -1 }, resolve);
    expect(load.hasFollowUp).toBe(false);
    expect(load.followUp(order, resolve)).toBeUndefined();
  });

  it('rejects a missing, reparented, moved or replaced chat and changed view order', () => {
    const target = resolve('a-copy')!;
    for (const stale of [
      undefined, { ...target, sessionId: 'other' }, { ...target, createdAt: 20 },
      { ...target, workspace: '/other/demo' }, { ...target, id: 'a' },
    ]) {
      expect(load.followUp(order, () => stale)).toBeUndefined();
    }
    expect(load.followUp(order.slice(0, 2), resolve)).toBeUndefined();
    expect(load.followUp([...order].reverse(), resolve)).toBeUndefined();
    expect(load.followUp([...order, { id: 'added', sessionId: 'third' }], resolve)).toBeUndefined();
  });

  it('does not resume a sequence interrupted by another workspace or reorder', () => {
    load.pick(order, { step: 1 }, (id) => ({ ...resolve(id)!, workspace: '/other/demo' }));
    expect(load.current).toBe(false);
    load.pick(order, { index: 0 }, resolve);
    expect(load.hasFollowUp).toBe(false);
    load = new KeyboardTabLoad(resolve('b')!, effectiveKeymap({}, false), false);
    load.pick(order, { step: 1 }, resolve);
    load.pick([...order].reverse(), { step: 1 }, resolve);
    expect(load.current).toBe(false);
    expect(load.hasFollowUp).toBe(false);
  });
});
