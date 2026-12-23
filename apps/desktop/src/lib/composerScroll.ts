interface Position {
  top: number;
  start: number;
  end: number;
  direction: HTMLTextAreaElement['selectionDirection'];
}

export interface ComposerViewport {
  take: (field: HTMLTextAreaElement) => Position | undefined;
  /** False if the active draft has no position that can survive a tab switch. */
  remember: (field: HTMLTextAreaElement) => boolean;
}

const MAX_POSITIONS = 64;

function identity(workspace: string, session: string | null) {
  return session === null ? 'draft:' + workspace : 'session:' + session;
}

/** Per window. Sample only when leaving the editor. The cache contains no
 * prompt text, and a transient command or history preview can't replace the
 * position of a saved draft. */
export class ComposerScroll {
  private readonly saved = new Map<string, {
    workspace: string;
    created?: number;
    length: number;
    position: Position;
  }>();

  constructor(private readonly draft: (workspace: string, session: string | null) => string) {}

  forget(workspace: string, session: string | null) {
    if (this.saved.size) this.saved.delete(identity(workspace, session));
  }

  viewport(workspace: string, session: string | null, created?: number): ComposerViewport {
    const key = identity(workspace, session);
    const matches = (field: HTMLTextAreaElement) =>
      !!workspace && !!field.value && field.value === this.draft(workspace, session);
    return {
      take: (field) => {
        if (field.dataset.historyRecall) return;
        const row = this.saved.get(key);
        this.saved.delete(key);
        if (row && row.workspace === workspace && row.created === created &&
            row.length === field.value.length && matches(field)) return row.position;
      },
      remember: (field) => {
        // Even an identical recalled prompt can have a different caret.
        // A tab switch during recall must leave the parked position intact.
        if (field.dataset.historyRecall) return false;
        this.saved.delete(key);
        if (field.dataset.composing || !matches(field)) return false;
        const top = field.scrollTop;
        this.saved.set(key, {
          workspace, created, length: field.value.length,
          position: {
            top: Number.isFinite(top) ? Math.max(0, top) : 0,
            start: field.selectionStart, end: field.selectionEnd, direction: field.selectionDirection,
          },
        });
        if (this.saved.size > MAX_POSITIONS) this.saved.delete(this.saved.keys().next().value!);
        return true;
      },
    };
  }
}
