import { WrapText } from 'lucide-react';
import { hasCodeSelection, type useReviewLayout } from '../lib/reviewLayoutView';

export type ReviewWrapControl = Pick<ReturnType<typeof useReviewLayout>, 'pane' | 'wrapped' | 'toggleWrap' | 'split'>;

export function ReviewWrap({ layout }: { layout: ReviewWrapControl }) {
  const { pane, wrapped, split, toggleWrap } = layout;
  return (
    <button type="button" className="icon-button review-diff-action review-wrap"
      aria-label="Wrap diff lines" aria-pressed={wrapped}
      aria-disabled={split || undefined}
      aria-description={split ? 'Side-by-side diffs always wrap long lines.' : undefined}
      title={split ? 'Side-by-side diffs always wrap long lines'
        : wrapped ? 'Keep each diff line on one row' : 'Wrap long diff lines'}
      onMouseDown={event => {
        // Keep the selection, Find query or comment caret through reflow.
        const editor = document.activeElement;
        if (event.button === 0 && (split || hasCodeSelection(pane.current) ||
            editor?.closest('.review-find-bar') || (editor instanceof HTMLTextAreaElement && pane.current?.contains(editor)))) {
          event.preventDefault();
        }
      }}
      onClick={toggleWrap}>
      <WrapText size={14} strokeWidth={1.9} aria-hidden="true" />
    </button>
  );
}
