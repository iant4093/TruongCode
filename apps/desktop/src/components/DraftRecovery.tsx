import { useState } from 'react';

/** Never preview unassigned text in a project until the user chooses it. */
export function DraftRecovery({ workspace, queued, hasText, onRestore }: {
  workspace: string;
  queued: number;
  hasText: boolean;
  onRestore: () => void;
}) {
  const [review, setReview] = useState(false);
  return (
    <section className="draft-recovery" aria-label="Recover an older draft">
      {review ? (
        <>
          <div>
            <strong>Recover {hasText ? 'draft text' : ''}{hasText && queued ? ' and ' : ''}
              {queued ? `${queued} queued message${queued === 1 ? '' : 's'}` : ''} here?</strong>
            <p><bdi>{workspace}</bdi></p>
            <p>Nothing will be sent. Previous permissions and model settings stay behind.</p>
          </div>
          <button className="button" type="button" onClick={() => setReview(false)}>Cancel</button>
          <button className="button primary" type="button" onClick={onRestore}>Recover here</button>
        </>
      ) : (
        <>
          <span>An older draft has no project.</span>
          <button className="button" type="button" onClick={() => setReview(true)}>Review recovery</button>
        </>
      )}
    </section>
  );
}
