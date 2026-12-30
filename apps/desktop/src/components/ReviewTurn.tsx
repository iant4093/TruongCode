import { useCallback, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { ChevronLeft, ChevronRight, Maximize2, Minimize2 } from 'lucide-react';
import { reviewExpansionShortcut, type EffectiveKeymap } from '../lib/keymap';
import { shortcutTitle } from '../lib/view';
import { canStepReview, reviewFileKeys, stepReviewFile, stepReviewHunk } from '../lib/reviewKeys';
import { hunkPages, type HunkStep } from '../lib/reviewHunks';
import { ReviewHunkButtons } from './ReviewHunks';
import { indexTurn, reviewEdit, type SavedReviewTurn } from '../lib/reviewTurn';
import { getContextMenuRequest } from './ContextMenu';
import { DiffHunkView } from './DiffView';
import { ReviewWrap, type ReviewWrapControl } from './ReviewWrap';
import { ReviewFindBar, ReviewFindButton, useIndexedReviewFind } from './ReviewFindBar';

function Picker({ label, options, value, select, arrows = true }: {
  label: string; options: string[]; value: number; select: (index: number) => void;
  arrows?: boolean;
}) {
  const previous = 'Previous ' + label;
  const next = 'Next ' + label;
  return (
    <div className="review-turn-picker">
      {arrows && options.length > 1 && (
        <button type="button" className="icon-button" aria-label={previous} title={previous}
          onClick={() => select((value + options.length - 1) % options.length)}>
          <ChevronLeft size={14} aria-hidden />
        </button>
      )}
      <select className="review-base-select" aria-label={'Last turn ' + label}
        value={value} title={options[value]} onChange={event => select(event.currentTarget.selectedIndex)}>
        {options.map((option, index) => <option key={index} value={index}>{option}</option>)}
      </select>
      {arrows && options.length > 1 && (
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

function useTurnFind(review: SavedReviewTurn | null, workspace: string, keymap?: EffectiveKeymap) {
  const index = useCallback((turn: SavedReviewTurn) => indexTurn(turn, workspace), [workspace]);
  return useIndexedReviewFind(review, index, keymap);
}

/** Read-only history. Deliberately separate from the live file, patch export
 * and comment surfaces, which each require an actual Review receipt. */
function SavedEdits({ review, workspace, find, keymap, readingKeys, layout }: {
  review: SavedReviewTurn;
  layout: ReviewWrapControl;
  workspace: string;
  find: ReturnType<typeof useTurnFind>;
  keymap?: EffectiveKeymap;
  readingKeys?: boolean;
}) {
  const [choice, choose] = useState<Selection>();
  const current = choice?.review === review ? choice : {
    review, file: 0, edit: 0, page: 0, marked: new Set<number>(),
  };
  const file = review.files[current.file];
  const edit = file.edits[current.edit];
  const entry = useMemo(() => reviewEdit(edit, workspace), [edit, workspace]);
  const page = entry?.pages[current.page];
  const hunks = useMemo(() => hunkPages(entry?.pages ?? []), [entry]);
  const hunk = hunks.indices[current.page] ?? 0;
  const offset = useRef<{ page: typeof page; left: number } | null>(null);
  const body = layout.pane;
  const target = find.position?.row.file;
  const matching = target && current.file === target.file && current.edit === target.edit && current.page === target.page;
  useLayoutEffect(() => { choose(undefined); }, [review]);
  useLayoutEffect(() => {
    const restore = offset.current;
    offset.current = null;
    if (body.current) {
      body.current.scrollTop = 0;
      body.current.scrollLeft = 0;
      const lines = body.current.querySelector<HTMLElement>('.diff-lines');
      if (lines && restore && restore.page === page) lines.scrollLeft = restore.left;
    }
  }, [review, edit, page]);
  useLayoutEffect(() => {
    if (!target || !review.current()) return;
    if (!matching) {
      choose({ review, file: target.file, edit: target.edit, page: target.page, marked: current.marked });
      return;
    }
    body.current?.querySelector('[data-review-current]')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [review, target, matching, find.position]);
  function browse(file: number, edit = 0, page = 0) {
    find.dismiss();
    choose({ ...current, file, edit, page });
  }
  const marked = current.marked.has(current.file);
  const files = review.files.map(({ path }, index) => (current.marked.has(index) ? '✓ ' : '') + path);
  const canCycle = files.length > 1 && !readingKeys && !find.open;
  const stepHunk: HunkStep | null = entry && page && hunks.starts.length > 1 && !readingKeys && !find.open
    ? forward => {
      if (!canStepReview(body.current) || !review.current() || !edit.current()) return false;
      const next = hunks.starts[(hunk + hunks.starts.length + (forward ? 1 : -1)) % hunks.starts.length];
      const left = body.current?.querySelector<HTMLElement>('.diff-lines')?.scrollLeft ?? 0;
      offset.current = { page: entry.pages[next], left };
      browse(current.file, current.edit, next);
      return true;
    } : null;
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
        {page && <ReviewHunkButtons step={stepHunk} count={hunks.starts.length} index={hunk} partial={review.partial} />}
        {page && <ReviewWrap layout={layout} />}
      </div>
      <Picker label="file" options={files} value={current.file} select={index => {
        if (review.files[index]) browse(index);
      }} />
      {edits.length > 1 && <Picker label="edit" options={edits} value={current.edit} select={index => {
        if (file.edits[index]) browse(current.file, index);
      }} />}
      {entry && entry.pages.length > 1 && <Picker label="hunk page" options={entry.pages.map(row => row.label)}
        arrows={hunks.starts.length !== entry.pages.length}
        value={current.page} select={index => {
          if (entry.pages[index]) browse(current.file, current.edit, index);
        }} />}
      <div className="muted">Saved edits since the last prompt.{review.repeated && ' Repeated edits shown separately.'}
        {review.partial && ' Some edits are unavailable.'}</div>
    </div>
    <ReviewFindBar find={find} />
    <div className="review-turn-body" tabIndex={0} role="region" ref={body}
      aria-label={'Recorded changes to ' + file.path} {...(canCycle && reviewFileKeys)}
      onKeyDown={event => {
        if (stepReviewHunk(event, body.current, keymap, stepHunk)) return;
        if (canCycle && review.current()) stepReviewFile(event, body.current, keymap,
          forward => browse((current.file + files.length + (forward ? 1 : -1)) % files.length));
      }}>
      <div className="review-turn-path" aria-live="polite"><bdi className="mono">{file.path}</bdi>
        <span className="muted tabular">
          {edits.length === 1 && edit.kind + ' · '}
          <span className="diff-stat-add">+{edit.additions}</span>{' '}
          <span className="diff-stat-del">−{edit.deletions}</span>
        </span>
      </div>
      {!entry || !edit.current() ? <div role="status">This saved edit is unavailable.</div> :
        page ? <div className="review-diff diff-view" data-review-wrap={layout.wrapped}
          key={[current.file, current.edit, current.page].join('-')}>
          <section className="diff-file">
            <DiffHunkView hunk={page.hunk} numbered={page.numbered}
              marks={matching ? find.position?.marks : undefined} />
          </section>
        </div> : <div className="muted">Empty file</div>}
    </div>
  </>;
}

export function ReviewTurn({ children, review, workspace, expanded, expand, close, keymap, readingKeys, layout }: {
  layout: ReviewWrapControl;
  children: ReactNode;
  review: SavedReviewTurn | null;
  workspace: string;
  expanded: boolean;
  expand: (value: boolean) => void;
  close: () => void;
  keymap?: EffectiveKeymap;
  readingKeys?: boolean;
}) {
  const panel = useRef<HTMLElement>(null);
  const saved = review?.current() ? review : null;
  const find = useTurnFind(readingKeys ? null : saved, workspace, keymap);
  useLayoutEffect(() => {
    if (document.activeElement === document.body && !document.querySelector('[aria-modal="true"],dialog[open]')) {
      panel.current?.querySelector<HTMLElement>('[data-review-source="turn"]')?.focus({ preventScroll: true });
    }
  }, []);
  const widthKey = reviewExpansionShortcut(keymap);
  const title = expanded ? 'Restore review' : 'Expand review';
  return (
    <section ref={panel} className="dock-panel review-panel review-turn" id="dock-panel-review"
      role="tabpanel" aria-labelledby="dock-tab-review" tabIndex={-1} data-dock-panel="review"
      data-review-expanded={expanded} data-quote-ignore onKeyDown={event => {
        if (event.defaultPrevented || !(event.target instanceof HTMLElement) ||
            !event.currentTarget.contains(event.target) || event.target.closest('[inert],[hidden]') ||
            getContextMenuRequest() || document.querySelector('[aria-modal="true"], dialog[open]')) return;
        if (event.nativeEvent.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) {
          event.stopPropagation();
          return;
        }
        if (!readingKeys && find.handleKey(event, !!event.target.closest('.review-turn-controls'))) return;
        if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
        if (event.key === 'Escape') {
          event.stopPropagation();
          event.preventDefault();
          if (!event.repeat) expanded ? expand(false) : close();
        } else if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
      }}>
      <div className="review-toolbar review-sources" data-review-sources data-review-source-current="turn">
        {children}
        <ReviewFindButton find={find} />
        <button type="button" className="icon-button review-action review-expand-action"
          aria-label={title} title={shortcutTitle(title, widthKey?.hint ?? '')} aria-keyshortcuts={widthKey?.aria}
          aria-pressed={expanded} onClick={() => expand(!expanded)}>
          {expanded ? <Minimize2 size={14} aria-hidden /> : <Maximize2 size={14} aria-hidden />}
        </button>
      </div>
      {saved ? <SavedEdits review={saved} workspace={workspace} find={find} keymap={keymap}
        readingKeys={readingKeys} layout={layout} /> :
        <div className="review-empty" role="status">No verified edits are available for the last prompt.</div>}
    </section>
  );
}
