import type { WorktreeCreation } from '../lib/worktrees';

/** Read-only repository text. Both create forms show the command before
 * the action, never as Markdown or in a tooltip or notification. */
export function WorktreeCreateReview({ review }: { review?: WorktreeCreation }) {
  if (!review) {
    return <p className="worktree-menu-busy-note" role="status">
      Refresh worktrees to verify the base commit and startup script.
    </p>;
  }
  return (
    <div id="worktree-create-review" className="worktree-create-review">
      <details>
        <summary title={review.commit}>Base commit <code>{review.commit.slice(0, 12)}</code></summary>
        <code>{review.commit}</code>
      </details>
      {review.startup.trim() ? (
        <>
          <span>Creating this worktree runs the project’s startup script</span>
          <pre tabIndex={0} dir="ltr" aria-label="Project startup script">{review.startup}</pre>
        </>
      ) : <span className="muted">No startup script</span>}
    </div>
  );
}
