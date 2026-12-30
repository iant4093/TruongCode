import { useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { ArrowLeft, ChevronLeft, ChevronRight, FolderSearch, Maximize2, Minimize2 } from 'lucide-react';
import { reviewUntrackedFolder, type SessionReview } from '../contract';
import { reviewExpansionShortcut, type EffectiveKeymap } from '../lib/keymap';
import { shortcutTitle } from '../lib/view';
import { reviewFileKeys, stepReviewFile, stepReviewHunk } from '../lib/reviewKeys';
import type { HunkStep } from '../lib/reviewHunks';
import { ReviewHunks } from './ReviewHunks';
import { watchReviewFiles, type ReviewFileWatch } from '../lib/reviewCommentQuotes';
import { unavailableUntracked, untrackedPath } from '../lib/reviewUntracked';
import { isTauri } from '../lib/tauri';
import { getContextMenuRequest } from './ContextMenu';
import { DiffView } from './DiffView';
import { ReviewWrap, type ReviewWrapControl } from './ReviewWrap';
import { ReviewFindBar, ReviewFindButton, useReviewFind } from './ReviewFindBar';

function blocked() {
  return document.hidden || !!getContextMenuRequest() || !!document.querySelector('[aria-modal=true], dialog[open]');
}

interface Choose {
  choices: readonly string[];
  submit: (folder: string) => void;
  initial?: string;
  disabled?: boolean;
}

/** Changing the text or choosing a suggestion never starts a Git read. */
export function UntrackedChooser({ choices, submit, initial, disabled }: Choose) {
  const [show, setShow] = useState(false);
  const [folder, setFolder] = useState(initial ?? '');
  const composing = useRef(false);
  const field = useRef<HTMLInputElement>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const valid = untrackedPath(folder);
  const choose = () => {
    const input = field.current;
    if (!valid || disabled || composing.current || blocked() || !input?.isConnected ||
        input.value !== folder || input.closest('[inert],[hidden]')) return;
    setShow(false);
    submit(folder);
  };
  useLayoutEffect(() => {
    if (show && !blocked()) field.current?.focus();
  }, [show]);
  return <>
    <button type="button" className="review-source-tab untracked-toggle" ref={toggle} disabled={disabled}
      aria-expanded={show} onClick={() => setShow(!show)}>
      <FolderSearch size={13} aria-hidden />{initial ? 'Change folder' : 'Untracked folder'}
    </button>
    {show && <div className="untracked-chooser" role="group" aria-label="Choose an untracked folder"
      onKeyDown={event => {
        event.stopPropagation();
        if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return;
        if (event.key === 'Escape' && !event.repeat) {
          event.preventDefault();
          setShow(false);
          toggle.current?.focus();
        }
        if (event.key === 'Enter' && event.target === field.current) {
          event.preventDefault();
          if (!event.repeat && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) choose();
        }
      }}>
      <label className="review-path-field">
        <input type="text" ref={field} aria-label="Workspace folder" placeholder="e.g. src/icons"
          autoComplete="off" spellCheck={false} autoCapitalize="off" maxLength={1024}
          aria-invalid={!!folder && !valid} value={folder} disabled={disabled}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onChange={event => setFolder(event.currentTarget.value)} />
      </label>
      {choices.length > 0 && <select className="review-base-select" aria-label="Folders in loaded changes"
        value="" disabled={disabled} onChange={event => {
          if (!choices.includes(event.currentTarget.value)) return;
          setFolder(event.currentTarget.value);
          field.current?.focus();
        }}>
        <option value="" disabled>Loaded folders</option>
        {choices.map(name => <option key={name} value={name} dir="auto">{name}</option>)}
      </select>}
      <button type="button" className="review-source-tab is-active" disabled={disabled || !valid}
        onClick={choose}>Review folder</button>
      <span className="muted">{folder && !valid ? 'Use a visible project folder with / between names.' :
        'Only untracked files in this folder and its subfolders.'}</span>
    </div>}
  </>;
}

interface Request {
  folder: string;
  revision: number;
}

interface Props {
  workspace: string;
  sessionId: string | null;
  initial: Request;
  choices: string[];
  refreshKey: number;
  reviewWatch?: { current: ReviewFileWatch | null };
  expanded: boolean;
  onExpandedChange: (value: boolean) => void;
  back: () => void;
  readingKeys?: boolean;
  layout?: ReviewWrapControl;
  keymap?: EffectiveKeymap;
}

type Result = { request: Request; review: SessionReview | null; stale?: boolean };

/** Separate from the project review. No ticket, comment/quote anchors,
 * file actions, export, or fallback to a wider comparison on error. */
export function ReviewUntrackedFolder({
  workspace, sessionId, initial, choices, refreshKey, reviewWatch, expanded, onExpandedChange, back, readingKeys, keymap,
  layout,
}: Props) {
  // An initial choice belongs to one open review. Even if React reuses
  // this component, a different owner cannot inherit a pending result.
  const [origin] = useState({ workspace, sessionId, initial });
  const owned = workspace === origin.workspace && sessionId === origin.sessionId && initial === origin.initial;
  const [request, setRequest] = useState(initial);
  const [result, setResult] = useState<Result | null>(null);
  const [selected, setIndex] = useState(0);
  const localPane = useRef<HTMLDivElement>(null);
  const pane = layout?.pane ?? localPane;
  const hunkStep = useRef<HunkStep | null>(null);
  const heading = useRef<HTMLButtonElement>(null);
  const pending = useRef<{ request: Request; promise: Promise<SessionReview | null> } | null>(null);
  const current = result?.request === request ? result : null;
  const stale = !owned || refreshKey !== request.revision || !!current?.stale || !isTauri();
  const loading = !current && !stale;
  const review = stale ? null : current?.review;
  const total = review?.files.length ?? 0;
  const files = useMemo(() => !readingKeys && review?.files.some(row => !row.binary && row.diff)
    ? review.files.slice() : null, [readingKeys, review, request]);
  const find = useReviewFind(files, false, keymap);
  const destination = find.position?.row.file;
  const match = files && destination ? files.indexOf(destination) : -1;
  const index = match >= 0 ? match : selected;
  const file = review?.files[index];
  const canCycle = !!file && total > 1 && !readingKeys && !find.open;
  const searching = useRef(false);

  useLayoutEffect(() => {
    if (!blocked()) heading.current?.focus({ preventScroll: true });
  }, []);
  useLayoutEffect(() => {
    if (stale) {
      pending.current = null;
      if (!current?.stale) setResult({ request, review: null, stale: true });
      return;
    }
    let live = true;
    const changes = watchReviewFiles(workspace);
    const watch: ReviewFileWatch = {
      ...changes,
      record(event) {
        changes.record(event);
        const affects = (path: string) => path === 'opencode.toml' || path.startsWith('.git/') ||
          path.startsWith(request.folder + '/');
        if (!live || (!changes.changed(request.folder, null) && !event.paths.some(
          entry => affects(entry.path) || (entry.kind === 'renamed' && !!entry.from && affects(entry.from))))) return;
        live = false;
        pending.current = null;
        setResult({ request, review: null, stale: true });
      },
    };
    if (reviewWatch) reviewWatch.current = watch;
    // Reuse one read when React replays layout effects. Selection is
    // deliberate, including a second request for the very same path.
    if (pending.current?.request !== request) {
      pending.current = { request, promise: reviewUntrackedFolder(workspace, sessionId, request.folder).catch(() => null) };
    }
    void pending.current.promise.then(response => {
      if (!live || pending.current?.request !== request) return;
      setResult({ request, review: isTauri() && !blocked() ? response : null });
    });
    return () => {
      live = false;
      if (reviewWatch?.current === watch) reviewWatch.current = null;
    };
  }, [request, stale, reviewWatch, sessionId, workspace]);

  useLayoutEffect(() => {
    if (owned && stale && searching.current && !blocked() && document.activeElement === document.body) {
      heading.current?.focus({ preventScroll: true });
    }
    searching.current = find.open;
  }, [owned, stale, find.open]);
  useLayoutEffect(() => {
    if (pane.current) {
      pane.current.scrollTop = 0;
      pane.current.scrollLeft = 0;
    }
  }, [file]);
  useLayoutEffect(() => {
    if (match < 0 || blocked()) return;
    setIndex(match);
    pane.current?.querySelector('[data-review-current]')?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [match, find.position]);
  function browse(index: number) {
    if (!review?.files[index] || blocked()) return;
    find.dismiss();
    setIndex(index);
  }
  function load(folder: string) {
    if (!owned || !untrackedPath(folder) || !isTauri() || blocked()) return;
    find.dismiss();
    setIndex(0);
    setResult(null);
    setRequest({ folder, revision: refreshKey });
    heading.current?.focus({ preventScroll: true });
  }
  function keys(event: KeyboardEvent<HTMLElement>) {
    if (event.defaultPrevented || blocked() || !(event.target instanceof HTMLElement) ||
        !event.currentTarget.contains(event.target) || event.target.closest('[hidden],[inert]')) return;
    if (event.nativeEvent.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) {
      event.stopPropagation();
      return;
    }
    if (!readingKeys && find.handleKey(event, !!event.target.closest('.untracked-files'))) return;
    if (stepReviewHunk(event, pane.current, keymap, hunkStep.current)) return;
    if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
        event.target instanceof HTMLSelectElement || event.target instanceof HTMLInputElement) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) back();
      return;
    }
    if (canCycle) stepReviewFile(event, pane.current, keymap,
      forward => browse((index + total + (forward ? 1 : -1)) % total));
  }
  const widthKey = reviewExpansionShortcut(keymap);
  const widthLabel = expanded ? 'Collapse Review' : 'Expand Review';
  return (
    <section className={'dock-panel review-panel review-untracked' + (expanded ? ' is-expanded' : '')}
      id="dock-panel-review" role="tabpanel" aria-labelledby="dock-tab-review" tabIndex={-1}
      data-dock-panel="review" data-review-expanded={expanded} onKeyDown={keys}>
      <div className="review-toolbar review-sources">
        <button className="review-source-tab untracked-toggle" ref={heading} type="button" onClick={back}>
          <ArrowLeft size={13} aria-hidden />Back to Uncommitted
        </button>
        {owned && <>
          <UntrackedChooser key={request.folder} initial={request.folder}
            choices={stale ? [] : choices} submit={load} disabled={!isTauri()} />
          <button type="button" className="review-source-tab" onClick={() => load(request.folder)} disabled={loading || !isTauri()}>
            Refresh
          </button>
        </>}
        <button type="button" className="icon-button review-action review-expand-action" aria-label={widthLabel}
          aria-keyshortcuts={widthKey?.aria} title={widthKey && shortcutTitle(widthLabel, widthKey.hint)}
          onClick={() => onExpandedChange(!expanded)}>{expanded ? <Minimize2 size={13} /> : <Maximize2 size={13} />}</button>
      </div>
      {owned && <div className="untracked-scope">Untracked only · <bdi className="mono">{request.folder}</bdi></div>}
      {loading && <div className="review-state" role="status">Reading untracked files…</div>}
      {stale && <div className="review-state" role="status">{owned && isTauri() ?
        'Changes may be out of date. Refresh this folder.' : unavailableUntracked}</div>}
      {!stale && current && !review && <div className="review-state" role="alert">{unavailableUntracked}</div>}
      {review && <>
        <div className="untracked-stats muted" role="status">
          {total > 0 ? total + (total === 1 ? ' file shown' : ' files shown') : 'No visible untracked files.'}
          {review.totals.truncated && ' · Partial review. Choose a narrower folder to see more.'}
        </div>
        {file && <>
          <div className="untracked-files">
            <button type="button" className="icon-button review-action" aria-label="Previous untracked file"
              disabled={total < 2} onClick={() => browse((index + total - 1) % total)}><ChevronLeft size={15} /></button>
            <select className="review-base-select" aria-label="Untracked files" value={index}
              onChange={event => browse(event.currentTarget.selectedIndex)}>
              {review.files.map((entry, i) => <option key={entry.path} value={i} dir="auto">
                {i + 1} / {total} · {entry.path.slice(request.folder.length + 1)}
              </option>)}
            </select>
            <button type="button" className="icon-button review-action" aria-label="Next untracked file"
              disabled={total < 2} onClick={() => browse((index + 1) % total)}><ChevronRight size={15} /></button>
            {file.diff && !file.binary && layout && <ReviewWrap layout={layout} />}
            <ReviewFindButton find={find} />
          </div>
          <ReviewFindBar find={find} partial={review.totals.truncated || review.files.some(row => row.binary)} />
          <div className="review-diff-pane" ref={pane} tabIndex={0} role="region" aria-label={'Untracked changes in ' + file.path}
            {...(canCycle && reviewFileKeys)}>
            <div className="review-diff-head">
              <bdi className="review-diff-path mono" title={file.path}>{file.path}</bdi>
              {file.diff && !file.binary && <ReviewHunks pane={pane} step={hunkStep} file={file} diff={file.diff}
                disabled={!!readingKeys || find.open || stale} partial={file.truncated} />}
              {!file.binary && <span className="review-row-stats">+{file.additions}</span>}
            </div>
            {file.truncated && <div className="review-diff-truncated">This file’s preview is incomplete.</div>}
            {file.diff ? <div key={file.path} className="review-diff" data-review-wrap={layout?.wrapped}>
              <DiffView diff={file.diff} hideFileHeader findMarks={match >= 0 ? find.position?.marks : undefined} />
            </div> :
              <div className="review-state">{file.binary ? 'Binary file' : file.truncated ? 'Preview unavailable' : 'Empty file'}</div>}
          </div>
        </>}
      </>}
    </section>
  );
}
