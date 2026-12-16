// T90: hidden background-shell auto-resume semantics in the frontend reducer
// and the `setAutoResume` contract wrapper.
//
// The host starts a background-resume turn without any local send, so the
// frontend learns about it from the synthetic notice (`steer_injected`). The
// helper below marks that known, non-displayed top-level session running so
// the sidebar/Inbox/tabs show Working and `turn_finished` uses the normal
// hidden-finish path (unread mark + toast + hidden resync) instead of being
// mistaken for a stray child/unknown-session event.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { setAutoResume } from '../contract';
import { backgroundTurnNotice } from '../lib/backgroundSessions';
import {
  applyAgentEvent,
  markHiddenAutoResumeRunning,
  runningSessionIdsOf,
  stateFromSnapshot,
  type WorkbenchState,
} from '../lib/workbench';
import {
  CHILD_SESSION_ID,
  SESSION_ID,
  SESSION_ID_2,
  snapshot,
  session,
} from './fixtures';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const UNKNOWN_SESSION_ID = '99999999-9999-4999-8999-999999999999';
const NOTICE_MSG_ID = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
const NOTICE = [
  '<background-result shell_id="sh_1a2b3c4d" status="exited" exit_code="0">',
  'Background shell sh_1a2b3c4d finished with exit code 0 after 1.0 s.',
  'AUTO_DONE',
  '</background-result>',
].join('\n');

function boardViewingSecond(): WorkbenchState {
  return stateFromSnapshot(
    snapshot({
      busy: false,
      running_session_id: null,
      running_session_ids: [],
      session: session({ id: SESSION_ID_2, title: 'Viewed thread' }),
      sessions: [
        session({ id: SESSION_ID, title: 'Background thread' }),
        session({ id: SESSION_ID_2, title: 'Viewed thread' }),
        session({ id: CHILD_SESSION_ID, title: 'Child', parent_id: SESSION_ID }),
      ],
      messages: [],
    }),
    undefined,
    { fresh: true },
  );
}

function autoNoticeEvent(sessionId: string) {
  return {
    type: 'steer_injected' as const,
    session_id: sessionId,
    message_id: NOTICE_MSG_ID,
    text: NOTICE,
  };
}

describe('hidden background auto-resume (T90)', () => {
  it('marks the known hidden session running on the notice, keeps the display untouched, then finishes hidden', () => {
    const before = boardViewingSecond();
    expect(before.activeSessionId).toBe(SESSION_ID_2);
    expect(before.busy).toBe(false);
    expect(runningSessionIdsOf(before)).toEqual([]);

    const marked = markHiddenAutoResumeRunning(before, autoNoticeEvent(SESSION_ID));
    // Working indicator input: the hidden session is now in the running set
    // (Sidebar / Inbox / tabs read `runningSessionIdsOf(board)`).
    expect(runningSessionIdsOf(marked)).toEqual([SESSION_ID]);
    expect(marked.runningSessionId).toBe(SESSION_ID);
    // Never steal the displayed session or mark it busy: the transcript the
    // user is looking at stays byte-for-byte the same board.
    expect(marked.activeSessionId).toBe(SESSION_ID_2);
    expect(marked.busy).toBe(false);
    expect(marked.turns).toBe(before.turns);
    expect(marked.sessions).toBe(before.sessions);

    // When the hidden auto turn finishes, the existing background-finish path
    // settles the running set without touching the displayed transcript.
    const finished = applyAgentEvent(marked, {
      type: 'turn_finished',
      session_id: SESSION_ID,
      steps: 1,
      reason: 'completed',
    });
    expect(runningSessionIdsOf(finished)).toEqual([]);
    expect(finished.runningSessionId).toBeNull();
    expect(finished.busy).toBe(false);
    expect(finished.activeSessionId).toBe(SESSION_ID_2);
    expect(finished.turns).toBe(before.turns);
    expect(finished.sessions).toBe(before.sessions);

    // The hidden finish is classified as unread + success toast (existing
    // finished-hidden behavior; auto turns get no special-casing).
    const notice = backgroundTurnNotice('completed', 'Background thread');
    expect(notice.unread).toBe(true);
    expect(notice.kind).toBe('success');
    expect(notice.text).toContain('Background thread');
  });

  it('only reacts to the synthetic notice of a known hidden top-level session', () => {
    const base = boardViewingSecond();
    // Displayed session: handled by the visible-transcript path, not here.
    expect(markHiddenAutoResumeRunning(base, autoNoticeEvent(SESSION_ID_2))).toBe(base);
    // Subagent child: its events must never create a Working indicator/toast.
    expect(markHiddenAutoResumeRunning(base, autoNoticeEvent(CHILD_SESSION_ID))).toBe(base);
    // Unknown / other-workspace session: not in this board's top-level list.
    expect(markHiddenAutoResumeRunning(base, autoNoticeEvent(UNKNOWN_SESSION_ID))).toBe(base);
    // Only the synthetic user-message event is a wake-up signal.
    expect(
      markHiddenAutoResumeRunning(base, {
        type: 'session_updated',
        session_id: SESSION_ID,
        updated_at: 1,
      }),
    ).toBe(base);
    expect(
      markHiddenAutoResumeRunning(base, {
        type: 'text_delta',
        session_id: SESSION_ID,
        message_id: NOTICE_MSG_ID,
        delta: 'AUTO',
      }),
    ).toBe(base);

    // An already-running hidden session (normal T70 steer / hidden queue
    // drain) is left exactly as-is — no duplicate running entry, no reorder.
    const alreadyRunning = markHiddenAutoResumeRunning(base, autoNoticeEvent(SESSION_ID));
    expect(markHiddenAutoResumeRunning(alreadyRunning, autoNoticeEvent(SESSION_ID))).toBe(
      alreadyRunning,
    );
    expect(runningSessionIdsOf(alreadyRunning)).toEqual([SESSION_ID]);

    // A second hidden session's notice appends to the set without disturbing
    // the first; the displayed session remains untouched.
    const third = session({ id: '44444444-4444-4444-8444-444444444444', title: 'Third thread' });
    const withThird = { ...base, sessions: [...base.sessions, third] };
    const two = markHiddenAutoResumeRunning(
      { ...alreadyRunning, sessions: withThird.sessions },
      autoNoticeEvent(third.id),
    );
    expect(runningSessionIdsOf(two)).toEqual([SESSION_ID, third.id]);
    expect(two.activeSessionId).toBe(SESSION_ID_2);
    expect(two.busy).toBe(false);
  });
});

describe('setAutoResume contract wrapper (T90)', () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
  });

  it('invokes set_auto_resume with the enabled flag and returns the refreshed overview', async () => {
    vi.mocked(invoke).mockResolvedValue({ auto_resume: false });
    const result = await setAutoResume(false);
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('set_auto_resume', { enabled: false });
    expect(result).toEqual({ auto_resume: false });

    vi.mocked(invoke).mockResolvedValue({ auto_resume: true });
    const enabled = await setAutoResume(true);
    expect(invoke).toHaveBeenLastCalledWith('set_auto_resume', { enabled: true });
    expect(enabled).toEqual({ auto_resume: true });
  });
});
