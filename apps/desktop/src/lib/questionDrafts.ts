import type { PendingQuestion } from '../contract';
import type { QuestionDraft } from './questions';

export interface QuestionPage {
  drafts: QuestionDraft[];
  /** The page after the final question is the answer review. */
  index: number;
}

type Owner = { root: string; workspace: string };
type Display = { activeSessionId: string | null; workspacePath: string };

export interface QuestionForm {
  readonly key: number;
  readonly owner: Owner | null;
  readonly workspace: string;
  readonly session: string | null;
  page?: QuestionPage;
  readonly mcpVisible?: boolean;
}

/**
 * Presentation priority never changes the host queue. Keep an in-flight
 * decision visible through its status checks, then prefer the current chat
 * or a worker in its verified tree, with arrival order as the tie-breaker.
 */
export function questionForDisplay(
  pending: readonly PendingQuestion[],
  display: Display,
  resolve: (id: string) => Owner | null,
  busyId: string | null,
  editing?: PendingQuestion | null,
): PendingQuestion | null {
  const busy = busyId && pending.find((request) => request.id === busyId);
  if (busy) return busy;
  if (editing && pending.includes(editing)) return editing;
  if (!pending.length || !display.activeSessionId) return pending[0] ?? null;
  const direct = pending.find((request) => request.session_id === display.activeSessionId);
  if (direct) return direct;
  const owner = resolve(display.activeSessionId);
  if (owner?.workspace === display.workspacePath) {
    const related = pending.find((request) => {
      const source = resolve(request.session_id);
      return source?.root === owner.root && source.workspace === owner.workspace;
    });
    if (related) return related;
  }
  return pending[0];
}

export function ownsQuestionForm(form: QuestionForm, owner: Owner | null, display: Display): boolean {
  if (owner) return owner.root === form.owner?.root && owner.workspace === form.owner.workspace;
  return !form.owner && form.workspace === display.workspacePath && form.session === display.activeSessionId;
}

/**
 * One ephemeral book per App instance, outside the persisted composer drafts.
 * Pending objects are immutable captures of host requests. Even a new object
 * with identical ids and text must not inherit another request's answers.
 */
export class QuestionDrafts {
  private readonly forms = new Map<PendingQuestion, QuestionForm>();
  private revision = 0;
  private launches = new WeakMap<PendingQuestion, string>();
  private conflicts = new WeakSet<PendingQuestion>();

  conflict(request: PendingQuestion) {
    this.conflicts.add(request);
    this.discard(request);
  }

  conflicted(request: PendingQuestion) {
    return this.conflicts.has(request);
  }

  // Interrupt even when an overlay opens and closes between React commits.
  // Replacing the form object also invalidates any old submit callback.
  bindMcp(request: PendingQuestion, launch: string | null, visible: boolean, handoff = false) {
    const form = this.get(request);
    if (!form || !request.mcp) return;
    if (launch && !this.launches.has(request)) this.launches.set(request, launch);
    const mcpVisible = visible && this.currentLaunch(request, launch);
    if (handoff || mcpVisible !== form.mcpVisible) {
      this.forms.set(request, { ...form, key: ++this.revision, mcpVisible });
    }
  }

  currentLaunch(request: PendingQuestion, launch: string | null) {
    return launch !== null && !this.conflicted(request) && this.launches.get(request) === launch;
  }

  /**
   * A hidden running chat can own the question. Bind to its actual workspace
   * and ancestor, not whichever thread happens to be visible. While ancestry
   * is unverified allow editing only on this surface, never recover off-screen.
   */
  sync(
    pending: readonly PendingQuestion[],
    resolve: (id: string) => Owner | null,
    display: Display,
    visible: boolean,
    shown: PendingQuestion | null = pending[0] ?? null,
  ) {
    for (const request of this.forms.keys()) {
      if (!pending.includes(request)) this.discard(request);
    }
    for (const request of pending) {
      const form = this.forms.get(request);
      const showing = visible && request === shown;
      if (!form && !showing) continue;
      const owner = resolve(request.session_id);
      if (form && (owner || showing) && ownsQuestionForm(form, owner, display)) continue;
      this.discard(request);
      if (showing) {
        this.forms.set(request, {
          key: ++this.revision, owner, workspace: display.workspacePath, session: display.activeSessionId,
        });
      }
    }
  }

  get(request: PendingQuestion): QuestionForm | undefined {
    return this.forms.get(request);
  }

  discard(request: PendingQuestion) {
    const form = this.forms.get(request);
    if (form) delete form.page;
    this.forms.delete(request);
  }

  clear() {
    for (const request of this.forms.keys()) this.discard(request);
  }
}
