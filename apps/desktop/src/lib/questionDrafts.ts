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
  ) {
    for (const request of this.forms.keys()) {
      if (!pending.includes(request)) this.discard(request);
    }
    for (const request of pending) {
      const form = this.forms.get(request);
      const showing = visible && request === pending[0];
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
