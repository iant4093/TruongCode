import { describe, expect, it } from 'vitest';
import { createTerminalTab } from '../lib/terminal';
import { otherTerminalProjects, selectedTerminals, type TerminalProject } from '../lib/terminalProjects';

function group(...ids: string[]): TerminalProject<null> {
  return {
    active: 1, split: null, ratio: 0.5,
    entries: ids.map((id, index) => ({
      tab: { ...createTerminalTab(index + 1), status: 'running', id, title: 'private title', cwd: '/private/path' },
      runtime: null,
    })),
  };
}

describe('reviewing terminals in other projects', () => {
  it('projects only local labels and order, hiding active and terminal metadata', () => {
    const plan = otherTerminalProjects(new Map([
      ['/private/active', group('active')],
      ['/private/alpha', group('first', 'second')],
      ['C:\\private\\beta', group('third')],
    ]), '/private/active', new Map([['/private/alpha', 'Design']]));
    expect(plan.rows).toEqual([
      { label: 'Design', slots: [0, 1], ambiguous: false },
      { label: 'beta', slots: [2], ambiguous: false },
    ]);
    expect(selectedTerminals(plan, [2, 0])).toEqual([
      { workspace: '/private/alpha', id: 'first' },
      { workspace: 'C:\\private\\beta', id: 'third' },
    ]);
    for (const slots of [[], [1, 1], [0, 3], [-1], [0.5], [NaN]]) {
      expect(selectedTerminals(plan, slots)).toBeNull();
    }
  });

  it('uses at most one parent for duplicate names and refuses unresolved collisions', () => {
    const plan = otherTerminalProjects(new Map([
      ['/private/first/demo', group('first')],
      ['C:\\private\\next\\Demo', group('second')],
      ['/another/first/demo', group('third')],
      ['/different/other', group('fourth')],
    ]), '/active');
    expect(plan.rows.map(row => row.label)).toEqual(['first / demo', 'next / Demo', 'first / demo', 'other']);
    expect(plan.rows.map(row => row.ambiguous)).toEqual([true, false, true, false]);
    expect(selectedTerminals(plan, [1, 2, 3])).toBeNull();
    expect(selectedTerminals(plan, [1])?.[0].id).toBe('second');
  });

  it('bounds Unicode labels and rejects unsafe or repeated identities', () => {
    const plan = otherTerminalProjects(new Map([
      ['/private/' + '📁'.repeat(90), group('first')],
      ['/private/bad\u202e', group('second')],
      ['/private/one', group('reused')],
      ['/private/two', group('reused')],
    ]), '/active');
    expect(plan.rows[0].label).toBe('📁'.repeat(63) + '…');
    expect(plan.rows[1].ambiguous).toBe(true);
    expect(selectedTerminals(plan, [0, 1])).toBeNull();
    expect(selectedTerminals(plan, [2])).toBeNull();
  });
});
