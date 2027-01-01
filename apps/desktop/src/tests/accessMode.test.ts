// T60: per-chat access modes — validation, per-chat storage/default fallback,
// root-chat resolution, and the auto-approval decision matrix over the
// OpenCode permission rules (explicit Deny rules are enforced by the Rust
// engine before `permission_requested`, so they are never a UI decision).
import { describe, expect, it } from 'vitest';
import type { PermissionAction } from '../contract';
import * as accessModeModule from '../lib/accessMode';
import {
  ACCEPT_ALL_IN_CHAT_TOAST,
  ACCESS_MODE_OPTIONS,
  ACCESS_MODE_STORAGE_KEY,
  NEW_CHAT_ACCESS_KEY,
  accessModeChatKey,
  accessModeDescription,
  accessModeLabel,
  adoptNewChatAccessMode,
  defaultAccessMode,
  effectiveAccessMode,
  isAccessMode,
  loadAccessModes,
  parseAccessModes,
  permissionAutoApproved,
  permissionRootFor,
  rootSessionIdFor,
  saveAccessModes,
  setChatAccessMode,
  type AccessMode,
} from '../lib/accessMode';
import type { PreferenceStorage } from '../lib/preferences';

const ALL_ACTIONS: readonly PermissionAction[] = [
  'read',
  'edit',
  'glob',
  'grep',
  'shell',
  'webfetch',
  'subagent',
  'mcp',
  'browser',
];

function memoryStorage(initial: Record<string, string> = {}): PreferenceStorage & {
  data: Map<string, string>;
} {
  const data = new Map(Object.entries(initial));
  return {
    data,
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
  };
}

function session(id: string, parent_id: string | null = null) {
  return { id, parent_id };
}

describe('access mode options + labels', () => {
  it('offers Ask (default), Accept edits and Accept all in order with exact copy', () => {
    expect(ACCESS_MODE_OPTIONS.map((option) => option.value)).toEqual([
      'ask',
      'acceptEdits',
      'acceptAll',
    ]);
    expect(ACCESS_MODE_OPTIONS.map((option) => option.label)).toEqual([
      'Ask',
      'Accept edits',
      'Accept all',
    ]);
    expect(accessModeDescription('ask')).toBe('Prompt before edits, shell and other actions.');
    expect(accessModeDescription('acceptEdits')).toBe(
      'Auto-allow file edits; still ask for shell and other actions.',
    );
    expect(accessModeDescription('acceptAll')).toBe(
      'Auto-allow eligible actions. Paid classifications and one-time requests still ask. Deny rules still apply.',
    );
    for (const mode of ['ask', 'acceptEdits', 'acceptAll'] as const) {
      expect(accessModeLabel(mode)).toBe(
        ACCESS_MODE_OPTIONS.find((option) => option.value === mode)?.label,
      );
      expect(accessModeDescription(mode).length).toBeGreaterThan(0);
    }
  });

  it('validates mode ids and ignores corrupt values', () => {
    expect(isAccessMode('ask')).toBe(true);
    expect(isAccessMode('acceptEdits')).toBe(true);
    expect(isAccessMode('acceptAll')).toBe(true);
    expect(isAccessMode('plan')).toBe(false);
    expect(isAccessMode('allow')).toBe(false);
    expect(isAccessMode('')).toBe(false);
    expect(isAccessMode(null)).toBe(false);
    expect(isAccessMode(1)).toBe(false);
  });
});

describe('per-chat access-mode map validation + persistence', () => {
  it('keeps valid session entries and drops invalid/corrupt ones independently', () => {
    expect(parseAccessModes(null)).toEqual({});
    expect(parseAccessModes('nope')).toEqual({});
    expect(parseAccessModes([])).toEqual({});
    expect(
      parseAccessModes({
        'session-a': 'acceptAll',
        ' session-b ': 'acceptEdits',
        'session-c': 'ask',
        'session-bad': 'plan',
        'session-null': null,
        '': 'ask',
        '   ': 'acceptAll',
        '__proto__': 'acceptAll',
        constructor: 'acceptAll',
        prototype: 'acceptAll',
        'session-num': 2,
      }),
    ).toEqual({
      'session-a': 'acceptAll',
      'session-b': 'acceptEdits',
      'session-c': 'ask',
    });
  });

  it('round-trips a per-chat map under its own storage key', () => {
    const storage = memoryStorage();
    const map = { 'session-a': 'acceptAll', new: 'acceptEdits' } as const;
    expect(saveAccessModes(map, storage)).toBe(true);
    expect(storage.data.has(ACCESS_MODE_STORAGE_KEY)).toBe(true);
    expect(ACCESS_MODE_STORAGE_KEY).not.toBe('truongcode.ui.preferences.v1');
    expect(loadAccessModes(storage)).toEqual(map);
  });

  it('returns an empty map for missing/corrupt JSON and never throws on storage failure', () => {
    expect(loadAccessModes(memoryStorage())).toEqual({});
    expect(loadAccessModes(memoryStorage({ [ACCESS_MODE_STORAGE_KEY]: '{not json' }))).toEqual({});
    expect(loadAccessModes(memoryStorage({ [ACCESS_MODE_STORAGE_KEY]: '[]' }))).toEqual({});
    expect(loadAccessModes(null)).toEqual({});
    const broken: PreferenceStorage = {
      getItem: () => {
        throw new Error('denied');
      },
      setItem: () => {
        throw new Error('quota');
      },
    };
    expect(loadAccessModes(broken)).toEqual({});
    expect(saveAccessModes({}, broken)).toBe(false);
    expect(saveAccessModes({}, null)).toBe(false);
  });

  it('sets one chat immutably and is a no-op when unchanged', () => {
    const initial: Record<string, AccessMode> = {};
    const one = setChatAccessMode(initial, 'session-a', 'acceptAll');
    expect(one).not.toBe(initial);
    expect(one).toEqual({ 'session-a': 'acceptAll' });
    expect(initial).toEqual({});
    expect(setChatAccessMode(one, 'session-a', 'acceptAll')).toBe(one);
    expect(setChatAccessMode(one, 'session-a', 'ask')).toEqual({ 'session-a': 'ask' });
    // `null` targets the new-thread bucket.
    expect(setChatAccessMode(one, null, 'acceptEdits')).toEqual({
      'session-a': 'acceptAll',
      [NEW_CHAT_ACCESS_KEY]: 'acceptEdits',
    });
    expect(accessModeChatKey(null)).toBe(NEW_CHAT_ACCESS_KEY);
    expect(accessModeChatKey('session-a')).toBe('session-a');
  });
});

describe('default + fallback semantics', () => {
  it('defaults to Ask unless the legacy global auto-accept preference is on', () => {
    expect(defaultAccessMode(false)).toBe('ask');
    expect(defaultAccessMode(true)).toBe('acceptAll');
  });

  it('effective mode = explicit per-chat override ?? (global auto-accept ? Accept all : Ask)', () => {
    const modes: Record<string, AccessMode> = { a: 'acceptAll', b: 'acceptEdits', c: 'ask' };
    expect(effectiveAccessMode(modes, 'a', false)).toBe('acceptAll');
    expect(effectiveAccessMode(modes, 'b', false)).toBe('acceptEdits');
    // An explicit Ask wins over the global fallback, and global OFF does not
    // downgrade an explicit Accept all (changing global never edits chats).
    expect(effectiveAccessMode(modes, 'c', true)).toBe('ask');
    expect(effectiveAccessMode(modes, 'a', true)).toBe('acceptAll');
    // No explicit choice -> legacy fallback.
    expect(effectiveAccessMode(modes, 'other', false)).toBe('ask');
    expect(effectiveAccessMode(modes, 'other', true)).toBe('acceptAll');
    // New-thread bucket uses the same rules.
    expect(effectiveAccessMode({ new: 'acceptAll' }, null, false)).toBe('acceptAll');
    expect(effectiveAccessMode({}, null, true)).toBe('acceptAll');
    expect(effectiveAccessMode({}, null, false)).toBe('ask');
  });

  it('per-chat isolation: one chat Accept all never leaks to a sibling chat', () => {
    const modes = setChatAccessMode({}, 'chat-a', 'acceptAll');
    expect(effectiveAccessMode(modes, 'chat-a', false)).toBe('acceptAll');
    expect(effectiveAccessMode(modes, 'chat-b', false)).toBe('ask');
    expect(effectiveAccessMode(modes, 'chat-b', true)).toBe('acceptAll'); // fallback only
  });

  it('adopts a new-thread choice onto the created session without leaking or overwriting', () => {
    const moved = adoptNewChatAccessMode({ new: 'acceptAll', other: 'ask' }, 'fresh');
    expect(moved.moved).toBe(true);
    expect(moved.modes).toEqual({ fresh: 'acceptAll', other: 'ask' });
    expect(moved.modes[NEW_CHAT_ACCESS_KEY]).toBeUndefined();

    const none: Record<string, AccessMode> = { other: 'acceptAll' };
    expect(adoptNewChatAccessMode(none, 'fresh')).toEqual({ modes: none, moved: false });

    // An existing explicit per-chat choice is never overwritten; the pending
    // new-thread bucket is simply dropped.
    const overwrite = adoptNewChatAccessMode({ new: 'acceptEdits', fresh: 'ask' }, 'fresh');
    expect(overwrite).toEqual({ modes: { fresh: 'ask' }, moved: false });
  });
});

describe('root chat resolution (permissions allowed for a session subtree)', () => {
  const sessions = [
    session('root'),
    session('child', 'root'),
    session('grandchild', 'child'),
    session('other-root'),
    session('other-child', 'other-root'),
    session('orphan', 'missing-parent'),
  ];

  it('walks parent_id links to the top-level chat', () => {
    expect(rootSessionIdFor(sessions, 'root')).toBe('root');
    expect(rootSessionIdFor(sessions, 'child')).toBe('root');
    expect(rootSessionIdFor(sessions, 'grandchild')).toBe('root');
    expect(rootSessionIdFor(sessions, 'other-child')).toBe('other-root');
  });

  it('handles unknown ids, missing parents and cycles without looping', () => {
    expect(rootSessionIdFor(sessions, 'not-listed')).toBe('not-listed');
    expect(rootSessionIdFor(sessions, 'orphan')).toBe('orphan');
    const cyclic = [session('a', 'b'), session('b', 'a')];
    expect(['a', 'b']).toContain(rootSessionIdFor(cyclic, 'a'));
    expect(rootSessionIdFor([], 'solo')).toBe('solo');
  });

  it('subagent child requests inherit the ROOT chat access mode', () => {
    const modes: Record<string, AccessMode> = { root: 'acceptAll', 'other-root': 'ask' };
    const requestAccess = (sessionId: string) =>
      effectiveAccessMode(modes, rootSessionIdFor(sessions, sessionId), false);
    expect(requestAccess('child')).toBe('acceptAll');
    expect(requestAccess('grandchild')).toBe('acceptAll');
    expect(requestAccess('other-child')).toBe('ask');
  });

  it('requires one complete live owner for automatic permission decisions', () => {
    expect(permissionRootFor(sessions, 'grandchild', 'root', [])).toBe('root');
    expect(permissionRootFor(sessions, 'grandchild', null, ['root'])).toBe('root');
    expect(permissionRootFor(sessions, 'grandchild', null, ['child'])).toBe('root');
    expect(permissionRootFor(sessions, 'child', 'other-root', [])).toBeNull();
    expect(permissionRootFor(sessions, 'child', null, [])).toBeNull();
    expect(permissionRootFor(sessions, 'orphan', null, ['orphan'])).toBeNull();
    expect(permissionRootFor(sessions, 'unknown', 'unknown', ['unknown'])).toBeNull();
    const ambiguous = [...sessions, session('child', 'other-root')];
    expect(permissionRootFor(ambiguous, 'grandchild', 'root', ['other-root'])).toBeNull();
    expect(permissionRootFor([session('a', 'b'), session('b', 'a')], 'a', null, ['a'])).toBeNull();
    expect(permissionRootFor([session('new')], 'new', null, ['new'])).toBeNull();
  });
});

describe('auto-approval decision matrix (mode × action)', () => {
  it('Ask never auto-approves any action', () => {
    for (const action of ALL_ACTIONS) {
      expect(permissionAutoApproved('ask', { action, target: 'src/lib.rs' }), action).toBe(false);
    }
  });

  it('Accept edits auto-approves only the canonical edit action (write/edit/apply_patch)', () => {
    for (const action of ALL_ACTIONS) {
      expect(permissionAutoApproved('acceptEdits', { action, target: 'src/lib.rs' }), action).toBe(action === 'edit');
    }
    // Shell/read/webfetch/subagent/mcp/browser still prompt.
    for (const action of ['shell', 'read', 'webfetch', 'subagent', 'mcp', 'browser'] as const) {
      expect(permissionAutoApproved('acceptEdits', { action, target: 'src/lib.rs' }), action).toBe(false);
    }
  });

  it('keeps chat handoffs out of every bulk approval without changing ordinary delegation', () => {
    for (const target of [
      'session://create', 'session://prompt/id', 'session://interrupt/id', 'session://rename/id',
      'session://worktree_list', 'session://worktree_create/task', 'session://worktree_remove/task', 'session://move/id/task',
    ]) {
      for (const mode of ['ask', 'acceptEdits', 'acceptAll'] as const) {
        expect(permissionAutoApproved(mode, { action: 'subagent', target })).toBe(false);
        expect(permissionAutoApproved(mode, { action: 'subagent', target: target.replaceAll('/', '\\') })).toBe(false);
      }
    }
    expect(permissionAutoApproved('acceptAll', { action: 'subagent', target: 'general' })).toBe(true);
  });

  it('always asks for an MCP skill read even in direct, inherited and legacy Accept all', () => {
    for (const operation of ['resolve/docs/item', 'load/docs/item', 'file/docs/item/guide.txt', 'other', '']) {
      const target = 'mcp-skill://' + operation;
      for (const path of [target, target.replaceAll('/', '\\'), target.replace('/', '\\')]) {
        const request = { action: 'read', target: path } as const;
        expect(accessModeModule.requiresOneTimeConsent(request)).toBe(true);
        for (const mode of [
          effectiveAccessMode({}, 'root', true), effectiveAccessMode({ root: 'acceptAll' }, 'root', false),
          'ask', 'acceptEdits', 'acceptAll',
        ] as const) {
          expect(permissionAutoApproved(mode, request)).toBe(false);
        }
      }
    }
    for (const target of ['mcp-skill.md', 'mcp-skills://load/x', 'src/mcp-skill://file/x', 'mcp-skill:/load/x']) {
      expect(permissionAutoApproved('acceptAll', { action: 'read', target })).toBe(true);
    }
    expect(permissionAutoApproved('acceptAll', { action: 'mcp', target: 'mcp-skill://load/docs/item' })).toBe(true);
  });

  it('requires a fresh decision for a deeper workspace search', () => {
    for (const mode of [
      effectiveAccessMode({}, 'root', true), effectiveAccessMode({ root: 'acceptAll' }, 'root', false),
      'ask', 'acceptEdits', 'acceptAll',
    ] as const) {
      for (const target of ['history://search/deep', 'history://search/deep'.replaceAll('/', '\\')]) {
        expect(permissionAutoApproved(mode, { action: 'read', target })).toBe(false);
      }
    }
    expect(permissionAutoApproved('acceptAll', { action: 'read', target: 'history://search' })).toBe(true);
  });

  it('keeps tool summaries out of direct, inherited and legacy Accept all', () => {
    const target = 'history://calls/22222222-2222-4222-8222-222222222222';
    for (const mode of [
      effectiveAccessMode({}, 'root', true),
      effectiveAccessMode({ root: 'acceptAll' }, 'root', false),
      'ask',
      'acceptEdits',
    ] as const) {
      expect(permissionAutoApproved(mode, { action: 'read', target })).toBe(false);
      expect(permissionAutoApproved(mode, { action: 'read', target: target.replaceAll('/', '\\') })).toBe(false);
    }
    for (const ordinary of ['history://search', 'history://subagents/search', 'history://22222222-2222-4222-8222-222222222222']) {
      expect(permissionAutoApproved('acceptAll', { action: 'read', target: ordinary })).toBe(true);
    }
  });

  it('Accept all auto-approves each ordinary action (only allow-once)', () => {
    for (const action of ALL_ACTIONS) {
      expect(permissionAutoApproved('acceptAll', { action, target: 'src/lib.rs' }), action).toBe(true);
    }
  });

  it('keeps only the one-time Accept-all-in-chat toast; the per-action auto-accept toast copy is gone (T74)', () => {
    expect(ACCEPT_ALL_IN_CHAT_TOAST).toBe('Allowed once — Accept all is now on for this chat.');
    // T74: auto-accepted actions are silent. Only the user-chosen modal action
    // keeps a one-time toast, and no action-aware `Auto-accepted …` copy exists.
    expect(Object.keys(accessModeModule)).not.toContain('autoAcceptedPermissionToast');
  });
});

it('keeps compacted chat text out of every automatic approval mode', () => {
  const earlier = 'history://earlier';
  for (const mode of ['ask', 'acceptEdits', 'acceptAll'] as const) {
    for (const target of [earlier, earlier.replaceAll('/', '\\')]) {
      expect(permissionAutoApproved(mode, { action: 'read', target })).toBe(false);
    }
  }
  expect(permissionAutoApproved('acceptAll', { action: 'read', target: 'history://earlier-file' })).toBe(true);
});
