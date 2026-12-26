import type { UiPreferences } from './preferences';
import type { SessionUiState } from './sessionState';
import type { SidebarActivity, WaitingOwners } from './tabActivity';
import { notificationToggle } from './notifications';

type Counts = { foreground: number; away: number };
const quiet: Counts = { foreground: 0, away: 0 };

// Only the existing ownership-checked, generic activity marks are eligible.
// A private credential prompt shares Inbox's "question" marker but is not
// an OS notification. Its request key never contributes to either count.
export function taskbarCounts(
  prefs: Pick<UiPreferences, 'notifyAgent' | 'notifyErrors' | 'notifyPermissions' | 'notifyQuestions'>,
  ui: Pick<SessionUiState, 'hidden' | 'muted' | 'archived'>,
  deleting: readonly string[] | undefined,
  displayed: string | null,
  running: ReadonlySet<string>,
  marks?: ReadonlyMap<string, SidebarActivity>,
  owners?: WaitingOwners,
  sources: readonly { key: string; sessionId: string }[] = [],
): Counts {
  if (!marks?.size && !owners?.size) return quiet;
  const ids = new Set<string>();
  const excluded = new Set([...ui.hidden, ...ui.archived, ...ui.muted, ...(deleting ?? [])]);
  for (const { key, sessionId } of sources) {
    const root = owners?.get(key)?.sessionId;
    const kind = key.startsWith('p:') ? 'permissions' : key.startsWith('q:') ? 'questions' : null;
    if (kind && root && running.has(root) && !excluded.has(sessionId) && !excluded.has(root) &&
        notificationToggle(prefs, kind)) ids.add(root);
  }
  for (const [id, activity] of marks ?? []) {
    if (!running.has(id) && !excluded.has(id) && notificationToggle(prefs, activity === 'failed' ? 'errors' : 'agent')) {
      ids.add(id);
    }
  }
  return {
    foreground: Math.min(99, ids.size - (displayed && ids.has(displayed) ? 1 : 0)),
    away: Math.min(99, ids.size),
  };
}

// Coalesce focus, visibility and owner changes during an IPC round trip.
// Keep only the latest counts. Clearing an old request must win over a
// delayed response, including during teardown.
export class TaskbarAttention {
  private counts = quiet;
  private foreground = true;
  private pending = false;
  private last = 0;

  constructor(private readonly publish: (count: number) => Promise<void>) {}

  set(counts: Counts = quiet, foreground = this.foreground) {
    this.counts = counts;
    this.focus(foreground);
  }

  focus(foreground: boolean) {
    this.foreground = foreground;
    if (this.pending) return;
    const count = foreground ? this.counts.foreground : this.counts.away;
    if (count === this.last) return;
    this.pending = true;
    this.last = count;
    void this.publish(count).catch(() => {
      // The taskbar may be unavailable. Retry only on another change.
    }).finally(() => {
      this.pending = false;
      this.focus(this.foreground);
    });
  }
}
