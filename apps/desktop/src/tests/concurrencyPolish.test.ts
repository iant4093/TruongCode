// @vitest-environment jsdom
// T78: pure helpers + contract wire shapes for background Stop/Steer and the
// concurrency lifecycle policy (same-workspace rewind gate, stop pending state,
// tab titles). Component DOM coverage lives in sessionMenuDom/sidebarDom/
// inboxDom/concurrencyPolishDom.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import {
  cancelTurn,
  steerPrompt,
  steerSessionPrompt,
  stopSessionTurn,
} from '../contract';
import {
  STOP_ALREADY_FINISHED_ALERT,
  STOP_IDLE_ERROR,
  isSessionStopping,
  isStopAlreadyFinished,
  reconcileStoppingSessions,
  stopControlLabel,
  stopTurnFailureMessage,
  withStoppingSession,
  withoutStoppingSession,
} from '../lib/sessionStop';
import { sameWorkspaceRunningIdsFor } from '../lib/backgroundSessions';
import { tabTitleAttribute } from '../lib/tabs';
import {
  REWIND_BUSY_MESSAGE,
  REWIND_WORKSPACE_BUSY_MESSAGE,
  rewindBlocked,
} from '../lib/messageHistory';

beforeEach(() => {
  vi.mocked(invoke).mockReset();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('sessionStop — targeted Stop pending/race helpers (T78)', () => {
  it('treats only the clean idle errors as an already-finished race', () => {
    expect(isStopAlreadyFinished(STOP_IDLE_ERROR)).toBe(true);
    expect(isStopAlreadyFinished('No turn is running.')).toBe(true);
    expect(isStopAlreadyFinished('  No turn is running in this session.  ')).toBe(true);
    expect(isStopAlreadyFinished('the TruongCode runtime has been shut down')).toBe(false);
    expect(isStopAlreadyFinished('invalid session id `x`')).toBe(false);
    expect(isStopAlreadyFinished('')).toBe(false);
    expect(STOP_ALREADY_FINISHED_ALERT).toContain('already finished');
  });

  it('adds/removes/reconciles stopping markers by running set', () => {
    expect(withStoppingSession([], 'a')).toEqual(['a']);
    expect(withStoppingSession(['a'], 'a')).toEqual(['a']);
    expect(withoutStoppingSession(['a', 'b'], 'a')).toEqual(['b']);
    expect(withoutStoppingSession(['a'], 'x')).toEqual(['a']);
    // A finished session loses its marker; a still-running one keeps it.
    expect(reconcileStoppingSessions(['a', 'b'], ['b', 'c'])).toEqual(['b']);
    expect(reconcileStoppingSessions(['a'], ['a'])).toEqual(['a']);
    expect(reconcileStoppingSessions(['a'], [])).toEqual([]);
    expect(reconcileStoppingSessions([], ['a'])).toEqual([]);
  });

  it('shows pending only for a running session and flips the control copy', () => {
    expect(isSessionStopping('a', ['a', 'b'], ['a'])).toBe(true);
    expect(isSessionStopping('a', ['a'], [])).toBe(false);
    // Stale marker for a session no longer running is ignored.
    expect(isSessionStopping('a', [], ['a'])).toBe(false);
    expect(stopControlLabel(true)).toBe('Stopping…');
    expect(stopControlLabel(false)).toBe('Stop turn');
    expect(stopTurnFailureMessage('boom')).toBe('Could not stop the turn: boom');
    expect(stopTurnFailureMessage('  ')).toBe('Could not stop the turn.');
  });
});

describe('tab titles — Stopping… while a targeted Stop is pending (T78)', () => {
  const base = { title: 'Thread', busy: true, unread: false, pinned: false };
  it('replaces Turn running with Stopping… only while pending', () => {
    expect(tabTitleAttribute(base)).toBe('Thread · Turn running');
    expect(tabTitleAttribute({ ...base, stopping: true })).toBe('Thread · Stopping…');
    expect(
      tabTitleAttribute({ ...base, busy: false, stopping: true, unread: true }),
    ).toBe('Thread · Unread');
  });
});

describe('sameWorkspaceRunningIdsFor — rewind/undo workspace gate (T78)', () => {
  it('blocks for displayed/board and same-workspace overview/hidden turns only', () => {
    const hidden = new Map<string, { workspacePath: string }>([
      ['hidden-same', { workspacePath: '/work/one/' }],
      ['hidden-other', { workspacePath: '/work/two' }],
    ]);
    const options = {
      workspacePath: '/work/one',
      boardSessionIds: ['board-a'],
      activeSessionId: 'board-a',
      overviewSessions: [
        { id: 'overview-same', workspace_path: '/work/one' },
        { id: 'overview-other', workspace_path: '/work/two' },
      ],
      hidden,
    };
    expect(
      sameWorkspaceRunningIdsFor({
        ...options,
        runningSessionIds: ['board-a', 'overview-same', 'hidden-same'],
      }),
    ).toEqual(['board-a', 'overview-same', 'hidden-same']);
    // A turn known to run in another workspace does not block the rewind here.
    expect(
      sameWorkspaceRunningIdsFor({
        ...options,
        runningSessionIds: ['overview-other', 'hidden-other'],
      }),
    ).toEqual([]);
    // Unknown workspace ids are treated conservatively (the host is the source
    // of truth and refuses with the workspace-busy message when it disagrees).
    expect(
      sameWorkspaceRunningIdsFor({ ...options, runningSessionIds: ['mystery'] }),
    ).toEqual(['mystery']);
    expect(sameWorkspaceRunningIdsFor({ ...options, runningSessionIds: [] })).toEqual([]);
  });

  it('mirrors the host workspace-busy copy and keeps rewindBlocked semantics', () => {
    expect(REWIND_WORKSPACE_BUSY_MESSAGE).toBe(
      'A turn is running in this workspace. Stop it first, then rewind.',
    );
    expect(REWIND_BUSY_MESSAGE).toBe('Turn is running. Stop it first, then rewind.');
    expect(
      rewindBlocked({
        busy: false,
        cancelling: false,
        resyncing: false,
        pendingSession: false,
        permissionPending: false,
      }),
    ).toBe(false);
  });
});

describe('targeted Stop/Steer contract wire shapes (T78)', () => {
  it('stop_session_turn sends camelCase sessionId and resolves the signalled boolean', async () => {
    vi.mocked(invoke).mockResolvedValue(true);
    await expect(stopSessionTurn('session-bg')).resolves.toBe(true);
    expect(invoke).toHaveBeenCalledWith('stop_session_turn', { sessionId: 'session-bg' });
    vi.mocked(invoke).mockRejectedValue('No turn is running in this session.');
    await expect(stopSessionTurn('idle')).rejects.toBe('No turn is running in this session.');
  });

  it('steer_session_prompt sends { sessionId, prompt } and returns the receipt', async () => {
    const receipt = { session_id: 'bg', message_id: 'm-1' };
    vi.mocked(invoke).mockResolvedValue(receipt);
    await expect(steerSessionPrompt('bg', 'steer the hidden turn')).resolves.toEqual(receipt);
    expect(invoke).toHaveBeenCalledWith('steer_session_prompt', {
      sessionId: 'bg',
      prompt: 'steer the hidden turn',
    });
  });

  it('legacy cancel_turn / steer_prompt payloads are unchanged when sessionId is omitted', async () => {
    vi.mocked(invoke).mockResolvedValue(true);
    await cancelTurn();
    expect(invoke).toHaveBeenCalledWith('cancel_turn');
    await cancelTurn('bg');
    expect(invoke).toHaveBeenLastCalledWith('cancel_turn', { sessionId: 'bg' });
    vi.mocked(invoke).mockResolvedValue({ session_id: 's', message_id: 'm' });
    await steerPrompt('front steer');
    expect(invoke).toHaveBeenLastCalledWith('steer_prompt', { prompt: 'front steer' });
    await steerPrompt('back steer', 'bg');
    expect(invoke).toHaveBeenLastCalledWith('steer_prompt', {
      prompt: 'back steer',
      sessionId: 'bg',
    });
  });
});
