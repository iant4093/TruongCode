import { useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { ChevronLeft, ChevronRight, Maximize2, Minimize2 } from 'lucide-react';
import { reviewEdit, type SavedReviewTurn } from '../lib/reviewTurn';
import { DiffHunkView } from './DiffView';

function Picker({ label, options, value, select }: {
  label: string; options: string[]; value: number; select: (index: number) => void;
}) {
  const previous = 'Previous ' + label;
  const next = 'Next ' + label;
  return (
    <div className="review-turn-picker">
      {options.length > 1 && (
        <button type="button" className="icon-button" aria-label={previous} title={previous}
          onClick={() => select((value + options.length - 1) % options.length)}>
          <ChevronLeft size={14} aria-hidden />
        </button>
      )}
      <select className="review-base-select" aria-label={'Last turn ' + label}
        value={value} title={options[value]} onChange={event => select(event.currentTarget.selectedIndex)}>
        {options.map((option, index) => <option key={index} value={index}>{option}</option>)}
      </select>
      {options.length > 1 && (
        <button type="button" className="icon-button" aria-label={next} title={next}
          onClick={() => select((value + 1) % options.length)}>
          <ChevronRight size={14} aria-hidden />
        </button>
      )}
    </div>
  );
}

interface Selection {
  review: SavedReviewTurn;
  file: number;
  edit: number;
  page: number;
  marked: Set<number>;
}

/** Read-only history. Deliberately separate from the live file, patch export
 * and comment surfaces, which each require an actual Review receipt. */
function SavedEdits({ review, workspace }: { review: SavedReviewTurn; workspace: string }) {
  const [choice, choose] = useState<Selection>();
  const current = choice?.review === review ? choice : {
    review, file: 0, edit: 0, page: 0, marked: new Set<number>(),
  };
  const file = review.files[current.file];
  const edit = file.edits[current.edit];
  const entry = useMemo(() => reviewEdit(edit, workspace), [edit, workspace]);
  const page = entry?.pages[current.page];
  const body = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => { choose(undefined); }, [review]);
  useLayoutEffect(() => {
    if (body.current) {
      body.current.scrollTop = 0;
      body.current.scrollLeft = 0;
    }
  }, [review, edit, page]);
  const marked = current.marked.has(current.file);
  const files = review.files.map(({ path }, index) => (current.marked.has(index) ? '✓ ' : '') + path);
  const edits = file.edits.map((row, index) =>
    'Edit ' + (file.edits.length - index) + ' of ' + file.edits.length + (index === 0 ? ' · latest' : '') +
    ' · ' + row.kind);

  return <>
    <div className="review-turn-controls">
      <div className="review-turn-progress">
        <label title="Mark this file for this review only">
          <input type="checkbox" aria-label="Mark file reviewed" checked={marked}
            onChange={() => {
              const updated = new Set(current.marked);
              if (marked) updated.delete(current.file);
              else updated.add(current.file);
              choose({ ...current, marked: updated });
            }} />
          Reviewed
        </label>
        <span role="status" className="muted tabular">{current.marked.size} of {files.length} reviewed</span>
      </div>
      <Picker label="file" options={files} value={current.file} select={index => {
        if (review.files[index]) choose({ ...current, file: index, edit: 0, page: 0 });
      }} />
      {edits.length > 1 && <Picker label="edit" options={edits} value={current.edit} select={index => {
        if (file.edits[index]) choose({ ...current, edit: index, page: 0 });
      }} />}
      {entry && entry.pages.length > 1 && <Picker label="hunk page" options={entry.pages.map(row => row.label)}
        value={current.page} select={index => {
          if (entry.pages[index]) choose({ ...current, page: index });
        }} />}
      <div className="muted">Saved edits since the last prompt.{review.repeated && ' Repeated edits shown separately.'}
        {review.partial && ' Some edits are unavailable.'}</div>
    </div>
    <div className="review-turn-body" tabIndex={0} role="region" ref={body}
      aria-label={'Recorded changes to ' + file.path}>
      <div className="review-turn-path" aria-live="polite"><bdi className="mono">{file.path}</bdi>
        <span className="muted tabular">
          {edits.length === 1 && edit.kind + ' · '}
          <span className="diff-stat-add">+{edit.additions}</span>{' '}
          <span className="diff-stat-del">−{edit.deletions}</span>
        </span>
      </div>
      {!entry || !edit.current() ? <div role="status">This saved edit is unavailable.</div> :
        page ? <div className="diff-view" key={[current.file, current.edit, current.page].join('-')}>
          <section className="diff-file">
            <DiffHunkView hunk={page.hunk} numbered={page.numbered} />
          </section>
        </div> : <div className="muted">Empty file</div>}
    </div>
  </>;
}

export function ReviewTurn({ children, review, workspace, expanded, expand, close }: {
  children: ReactNode;
  review: SavedReviewTurn | null;
  workspace: string;
  expanded: boolean;
  expand: (value: boolean) => void;
  close: () => void;
}) {
  const panel = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    if (document.activeElement === document.body && !document.querySelector('[aria-modal="true"],dialog[open]')) {
      panel.current?.querySelector<HTMLElement>('[data-review-source="turn"]')?.focus({ preventScroll: true });
    }
  }, []);
  const title = expanded ? 'Restore review' : 'Expand review';
  return (
    <section ref={panel} className="dock-panel review-panel review-turn" id="dock-panel-review"
      role="tabpanel" aria-labelledby="dock-tab-review" tabIndex={-1} data-dock-panel="review"
      data-review-expanded={expanded} data-quote-ignore onKeyDown={event => {
        if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
            event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
        if (event.key === 'Escape') {
          event.stopPropagation();
          event.preventDefault();
          if (!event.repeat) expanded ? expand(false) : close();
        } else if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
      }}>
      <div className="review-toolbar review-sources" data-review-sources data-review-source-current="turn">
        {children}
        <button type="button" className="icon-button review-action review-expand-action"
          aria-label={title} title={title} aria-pressed={expanded} onClick={() => expand(!expanded)}>
          {expanded ? <Minimize2 size={14} aria-hidden /> : <Maximize2 size={14} aria-hidden />}
        </button>
      </div>
      {review ? <SavedEdits review={review} workspace={workspace} /> :
        <div className="review-empty" role="status">No verified edits are available for the last prompt.</div>}
    </section>
  );
}
