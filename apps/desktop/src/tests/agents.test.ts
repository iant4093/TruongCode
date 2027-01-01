// T65 — pure helpers for custom primary agents: picker/cycle order, labels,
// model badges, Workbench state hydration of `agent`/`agents`, and keymap
// defaults for `⌘.` / `⇧⌘.`.
import { describe, expect, it } from 'vitest';
import {
  BUILD_AGENT_ID,
  BUILD_AGENT_LABEL,
  agentDisplayName,
  agentAvailable,
  offeredAgents,
  agentModelBadge,
  agentModelIndex,
  agentPickerIds,
  nextAgentId,
} from '../lib/agents';
import {
  KEYMAP_ACTIONS,
  effectiveKeymap,
  resolveKeymapAction,
  shortcutGroups,
  shortcutRowCounts,
} from '../lib/keymap';
import { initialState, stateFromSessionDetail, stateFromSnapshot } from '../lib/workbench';
import type { AgentOption, SessionDetail, WorkspaceSnapshot } from '../contract';
import { model, session, snapshot } from './fixtures';

const AGENTS: AgentOption[] = [
  {
    name: 'coach',
    description: 'Coaches replies',
    scope: 'project',
    mode: 'primary',
    model: null,
    tools: 'Only: read, glob',
  },
  {
    name: 'reviewer',
    description: 'Reviews diffs',
    scope: 'global',
    mode: 'all',
    model: 'claude-sonnet-4-5',
    tools: 'Only: read, glob, grep',
  },
];

describe('agent helpers (T65)', () => {
  it('never displays a saved key as proof of a current selectable primary agent', () => {
    for (const agents of [
      [], [AGENTS[1]], [AGENTS[0], AGENTS[0]], [{ ...AGENTS[0], mode: 'subagent' }],
      [{ ...AGENTS[0], name: 'COACH' }], [{ ...AGENTS[0], mode: 'unknown' }],
    ]) {
      expect(agentAvailable('coach', agents)).toBe(false);
      expect(agentDisplayName('coach', agents)).toBe('Unavailable');
      expect(agentAvailable('build', agents)).toBe(true);
      expect(agentDisplayName('build', agents)).toBe('Build');
    }
    expect(agentDisplayName('reviewer', AGENTS)).toBe('reviewer');
    expect(offeredAgents([...AGENTS, AGENTS[0], { ...AGENTS[1], name: 'build' }])).toEqual([AGENTS[1]]);
  });

  it('labels Build and custom agents and orders Build first for picker + cycle', () => {
    expect(BUILD_AGENT_ID).toBe('build');
    expect(BUILD_AGENT_LABEL).toBe('Build');
    expect(agentDisplayName('build')).toBe('Build');
    expect(agentDisplayName('coach')).toBe('coach');
    expect(agentPickerIds(AGENTS)).toEqual(['build', 'coach', 'reviewer']);
    expect(agentPickerIds([])).toEqual(['build']);
  });

  it('cycles Build ↔ custom primaries forward and backward with wrap, and no-ops with none', () => {
    expect(nextAgentId('build', [])).toBeNull();
    expect(nextAgentId('coach', [])).toBeNull();
    expect(nextAgentId('build', AGENTS)).toBe('coach');
    expect(nextAgentId('coach', AGENTS)).toBe('reviewer');
    expect(nextAgentId('reviewer', AGENTS)).toBe('build');
    expect(nextAgentId('build', AGENTS, true)).toBe('reviewer');
    expect(nextAgentId('reviewer', AGENTS, true)).toBe('coach');
    expect(nextAgentId('coach', AGENTS, true)).toBe('build');
    // An unknown current selection starts the cycle at Build's next agent.
    expect(nextAgentId('ghost', AGENTS)).toBe('coach');
    expect(nextAgentId('ghost', AGENTS, true)).toBe('reviewer');
    // A single custom primary toggles Build ↔ it in both directions.
    expect(nextAgentId('build', [AGENTS[0]!])).toBe('coach');
    expect(nextAgentId('coach', [AGENTS[0]!])).toBe('build');
    expect(nextAgentId('build', [AGENTS[0]!], true)).toBe('coach');
  });

  it('shows resolved route and effort badges while respecting literal hash IDs', () => {
    const route = 'anthropic/claude-sonnet-4-5';
    expect(agentModelBadge({ model: route + '#X_HIGH' }, [model()])).toBe('Anthropic / Claude Sonnet 4.5 · XHigh');
    expect(agentModelBadge({ model: route + '#default' }, [model()])).toBe('Anthropic / Claude Sonnet 4.5 · Provider default');
    expect(agentModelBadge({ model: route + '#persistent' }, [model()])).toContain('Unsupported effort');
    const literal = model({ id: route + '#high', release: { name: 'Literal', released: '2025-06-01' } });
    expect(agentModelBadge({ model: literal.id }, [model(), literal])).toBe('Anthropic / Literal');
  });

  it('indexes catalog routes once for repeated gateway labels', () => {
    let reads = 0;
    const models = Array.from({ length: 300 }, (_, i) => ({
      ...model(), get id() { reads++; return 'vendor/route-' + i; },
    }));
    const catalog = agentModelIndex(models);
    for (let i = 0; i < models.length; i++) {
      const agent = { model: 'anthropic/vendor/route-' + i + '#high' };
      expect(agentModelBadge(agent, catalog, 'compact')).toContain('· High');
    }
    expect(reads).toBeLessThan(models.length * 20);
  });

  it('builds model badges: Automatic for null overrides, friendly catalog labels otherwise', () => {
    expect(agentModelBadge(AGENTS[0]!, [model()])).toBe('Automatic');
    expect(agentModelBadge(AGENTS[1]!, [model()])).toBe('Anthropic / Claude Sonnet 4.5');
    // Unknown override ids still render a humanized label (never vanish).
    expect(agentModelBadge({ model: 'mystery-model' }, [model()])).toBe('Mystery Model');
  });

  it('hydrates agent/agents from snapshots and session details, defaulting to Build', () => {
    const full = snapshot({ agent: 'coach', agents: AGENTS });
    const fromSnapshot = stateFromSnapshot(full);
    expect(fromSnapshot.agent).toBe('coach');
    expect(fromSnapshot.agents).toEqual(AGENTS);

    // Older/partial snapshots without the additive fields default cleanly.
    const partial = snapshot() as Partial<WorkspaceSnapshot>;
    delete partial.agent;
    delete partial.agents;
    const bare = stateFromSnapshot(partial as WorkspaceSnapshot);
    expect(bare.agent).toBe('build');
    expect(bare.agents).toEqual([]);

    // Session details replace the selected agent but keep the loaded list.
    const detail: SessionDetail = {
      session: session(),
      messages: [],
      model_id: 'claude-sonnet-4-5',
      mode: 'build',
      agent: 'reviewer',
      reasoning_effort: null,
      reasoning_variants: [],
      busy: false,
      running_session_id: null,
    };
    const loaded = stateFromSessionDetail(fromSnapshot, detail);
    expect(loaded.agent).toBe('reviewer');
    expect(loaded.agents).toEqual(AGENTS);
    // A detail without the field (older host) falls back to Build.
    const older = stateFromSessionDetail(fromSnapshot, { ...detail, agent: undefined });
    expect(older.agent).toBe('build');
    expect(older.agents).toEqual(AGENTS);
    expect(initialState().agent).toBe('build');
    expect(initialState().agents).toEqual([]);
  });
});

describe('agent cycle keymap actions (T65)', () => {
  it('registers cycleAgent / reverseCycleAgent with OpenCode defaults in the Models group', () => {
    const ids = KEYMAP_ACTIONS.map((action) => action.id);
    expect(ids).toContain('cycleAgent');
    expect(ids).toContain('reverseCycleAgent');
    const cycle = KEYMAP_ACTIONS.find((action) => action.id === 'cycleAgent');
    const reverse = KEYMAP_ACTIONS.find((action) => action.id === 'reverseCycleAgent');
    expect(cycle?.group).toBe('models');
    expect(cycle?.defaults).toEqual({ mac: ['Mod+.'], other: ['Mod+.'] });
    expect(reverse?.group).toBe('models');
    expect(reverse?.defaults).toEqual({ mac: ['Mod+Shift+.'], other: ['Mod+Shift+.'] });
    // Editable composer controls stay separate from the agent rows in Models.
    const groups = shortcutGroups(true);
    const sessionFind = groups.flatMap(group => group.rows.flatMap(row =>
      row.kind === 'action' && (row.action.id === 'findNext' || row.action.id === 'findPrevious')
        ? [[group.id, row.action.id]] : []));
    expect(sessionFind).toEqual([['general', 'findNext'], ['general', 'findPrevious']]);
    const dock = groups.flatMap(group => group.rows.flatMap(row =>
      row.kind === 'action' && (row.action.id === 'toggleDock' || row.action.id === 'expandReview')
        ? [[group.id, row.action.id, row.action.defaults]] : []));
    expect(dock).toEqual([
      ['general', 'toggleDock', { mac: [], other: [] }],
      ['general', 'expandReview', { mac: [], other: [] }],
    ]);
    const layouts = groups.flatMap(group => group.rows.flatMap(row =>
      row.kind === 'action' && ['panelChatOnly', 'panelSplit', 'panelFull', 'panelOverlay'].includes(row.action.id)
        ? [[group.id, row.action.id, row.action.defaults]] : []));
    expect(layouts).toEqual([
      ['general', 'panelChatOnly', { mac: [], other: [] }],
      ['general', 'panelSplit', { mac: [], other: [] }],
      ['general', 'panelFull', { mac: [], other: [] }],
      ['general', 'panelOverlay', { mac: [], other: [] }],
    ]);
    expect(shortcutRowCounts(groups)).toEqual({
      editable: 66 + sessionFind.length + dock.length + layouts.length, fixed: 12,
    });
    const models = groups.find((group) => group.id === 'models');
    const actions = (models?.rows ?? [])
      .filter((row) => row.kind === 'action')
      .map((row) => (row.kind === 'action' ? row.action.id : ''));
    expect(actions).toEqual(
      expect.arrayContaining(['cycleAgent', 'reverseCycleAgent', 'pickModel', 'cycleVariant']),
    );
    const cycleRow = (models?.rows ?? []).find(
      (row) => row.kind === 'action' && row.action.id === 'cycleAgent',
    );
    expect(cycleRow?.kind === 'action' ? cycleRow.keys : []).toEqual(['⌘.']);
    const reverseRow = (models?.rows ?? []).find(
      (row) => row.kind === 'action' && row.action.id === 'reverseCycleAgent',
    );
    expect(reverseRow?.kind === 'action' ? reverseRow.keys : []).toEqual(['⇧⌘.']);
  });

  it('resolves Mod+. and Mod+Shift+. to the agent cycle actions and stays rebindable', () => {
    const mac = effectiveKeymap({}, true);
    const event = (key: string, shift = false) =>
      ({
        key: shift ? '>' : key,
        code: 'Period',
        metaKey: true,
        ctrlKey: false,
        altKey: false,
        shiftKey: shift,
      }) as const;
    expect(resolveKeymapAction(event('.'), mac, true)).toBe('cycleAgent');
    expect(resolveKeymapAction(event('.', true), mac, true)).toBe('reverseCycleAgent');
    const other = effectiveKeymap({}, false);
    expect(
      resolveKeymapAction({ ...event('.'), metaKey: false, ctrlKey: true } as never, other, false),
    ).toBe('cycleAgent');
    expect(
      resolveKeymapAction(
        { ...event('.', true), metaKey: false, ctrlKey: true } as never,
        other,
        false,
      ),
    ).toBe('reverseCycleAgent');

    // Rebinding works like any other editable action; the old chords die.
    const rebound = effectiveKeymap({ cycleAgent: ['Mod+Alt+.'], reverseCycleAgent: [] }, true);
    expect(resolveKeymapAction(event('.'), rebound, true)).toBeNull();
    expect(
      resolveKeymapAction(
        { key: '.', code: 'Period', metaKey: true, ctrlKey: false, altKey: true, shiftKey: false },
        rebound,
        true,
      ),
    ).toBe('cycleAgent');
    expect(resolveKeymapAction(event('.', true), rebound, true)).toBeNull();
  });
});
