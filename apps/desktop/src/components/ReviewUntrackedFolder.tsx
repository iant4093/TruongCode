import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { ArrowLeft, ChevronLeft, ChevronRight, FolderSearch, Maximize2, Minimize2 } from 'lucide-react';
import { reviewUntrackedFolder, type SessionReview } from '../contract';
import { resolveKeymapAction, type EffectiveKeymap } from '../lib/keymap';
import { watchReviewFiles, type ReviewFileWatch } from '../lib/reviewCommentQuotes';
import { unavailableUntracked, untrackedPath } from '../lib/reviewUntracked';
import { isTauri } from '../lib/tauri';
import { getContextMenuRequest } from './ContextMenu';
import { DiffView } from './DiffView';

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
  keymap?: EffectiveKeymap;
}

type Result = { request: Request; review: SessionReview | null; stale?: boolean };

/** Separate from the project review. No ticket, comment/quote anchors,
 * file actions, export, or fallback to a wider comparison on error. */
export function ReviewUntrackedFolder({
  workspace, sessionId, initial, choices, refreshKey, reviewWatch, expanded, onExpandedChange, back, readingKeys, keymap,
}: Props) {
  const [request, setRequest] = useState(initial);
  const [result, setResult] = useState<Result | null>(null);
  const [index, setIndex] = useState(0);
  const pane = useRef<HTMLDivElement>(null);
  const heading = useRef<HTMLButtonElement>(null);
  const pending = useRef<{ request: Request; promise: Promise<SessionReview | null> } | null>(null);
  const current = result?.request === request ? result : null;
  const stale = refreshKey !== request.revision || !!current?.stale || !isTauri();
  const loading = !current && !stale;
  const review = stale ? null : current?.review;
  const file = review?.files[index];
  const total = review?.files.length ?? 0;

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

  useEffect(() => {
    if (pane.current) {
      pane.current.scrollTop = 0;
      pane.current.scrollLeft = 0;
    }
  }, [file]);
  function load(folder: string) {
    if (!untrackedPath(folder) || !isTauri() || blocked()) return;
    setIndex(0);
    setResult(null);
    setRequest({ folder, revision: refreshKey });
    heading.current?.focus({ preventScroll: true });
  }
  function keys(event: KeyboardEvent<HTMLElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
        event.ctrlKey || event.metaKey || event.altKey || event.shiftKey || event.getModifierState('AltGraph') ||
        blocked() || event.target instanceof HTMLSelectElement || event.target instanceof HTMLInputElement) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) back();
      return;
    }
    if (!file || total < 2 || event.target !== pane.current || document.activeElement !== pane.current ||
        readingKeys || (keymap && resolveKeymapAction(event, keymap)) ||
        document.getSelection()?.isCollapsed === false) return;
    const bracket = event.key === '[' || event.key === ']';
    if (bracket || event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
      const view = pane.current;
      if (!view || (!bracket && Array.from(view.querySelectorAll<HTMLElement>('.diff-lines, .diff-hunk-head, .diff-raw'))
        .some(line => line.scrollWidth > line.clientWidth + 1))) return;
      event.preventDefault();
      event.stopPropagation();
      const forward = bracket ? event.key === ']' :
        (event.key === 'ArrowRight') !== (getComputedStyle(view).direction === 'rtl');
      if (!event.repeat || !bracket) setIndex((index + total + (forward ? 1 : -1)) % total);
    }
  }
  return (
    <section className={'dock-panel review-panel review-untracked' + (expanded ? ' is-expanded' : '')}
      id="dock-panel-review" role="tabpanel" aria-labelledby="dock-tab-review" tabIndex={-1}
      data-dock-panel="review" data-review-expanded={expanded} onKeyDown={keys}>
      <div className="review-toolbar review-sources">
        <button className="review-source-tab untracked-toggle" ref={heading} type="button" onClick={back}>
          <ArrowLeft size={13} aria-hidden />Back to Uncommitted
        </button>
        <UntrackedChooser key={request.folder} initial={request.folder}
          choices={stale ? [] : choices} submit={load} disabled={!isTauri()} />
        <button type="button" className="review-source-tab" onClick={() => load(request.folder)} disabled={loading || !isTauri()}>
          Refresh
        </button>
        <button type="button" className="icon-button review-action" aria-label={expanded ? 'Collapse Review' : 'Expand Review'}
          onClick={() => onExpandedChange(!expanded)}>{expanded ? <Minimize2 size={13} /> : <Maximize2 size={13} />}</button>
      </div>
      <div className="untracked-scope">Untracked only · <bdi className="mono">{request.folder}</bdi></div>
      {loading && <div className="review-state" role="status">Reading untracked files…</div>}
      {stale && <div className="review-state" role="status">{isTauri() ?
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
              disabled={total < 2} onClick={() => setIndex((index + total - 1) % total)}><ChevronLeft size={15} /></button>
            <select className="review-base-select" aria-label="Untracked files" value={index}
              onChange={event => setIndex(event.currentTarget.selectedIndex)}>
              {review.files.map((entry, i) => <option key={entry.path} value={i} dir="auto">
                {i + 1} / {total} · {entry.path.slice(request.folder.length + 1)}
              </option>)}
            </select>
            <button type="button" className="icon-button review-action" aria-label="Next untracked file"
              disabled={total < 2} onClick={() => setIndex((index + 1) % total)}><ChevronRight size={15} /></button>
          </div>
          <div className="review-diff-pane" ref={pane} tabIndex={0} role="region" aria-label={'Untracked changes in ' + file.path}
            aria-keyshortcuts={!readingKeys && total > 1 ? '[ ]' : undefined}>
            <div className="review-diff-head">
              <bdi className="review-diff-path mono" title={file.path}>{file.path}</bdi>
              {!file.binary && <span className="review-row-stats">+{file.additions}</span>}
            </div>
            {file.truncated && <div className="review-diff-truncated">This file’s preview is incomplete.</div>}
            {file.diff ? <div key={file.path} className="review-diff"><DiffView diff={file.diff} hideFileHeader /></div> :
              <div className="review-state">{file.binary ? 'Binary file' : file.truncated ? 'Preview unavailable' : 'Empty file'}</div>}
          </div>
        </>}
      </>}
    </section>
  );
}
