import { useImperativeHandle, useLayoutEffect, useRef, useState, type MouseEvent, type Ref } from 'react';
import { X } from 'lucide-react';
import { asideHandoff, type AsideKey, type AsideTarget, type AsideThread } from '../contract';
import { ACCESS_MODE_STORAGE_KEY } from '../lib/accessMode';
import { DRAFTS_STORAGE_KEY } from '../lib/drafts';
import { FOLLOWUPS_STORAGE_KEY } from '../lib/followups';
import { validSideDraft, type SideDraft, type SideExchange } from '../lib/sideQuestion';
import { reviewAtEnd } from '../lib/reviewScroll';
import { watchVisibility, windowVisible } from '../lib/visibility';
import { SideLiteral } from './SideLiteral';
import { getContextMenuRequest } from './ContextMenu';

export interface DraftView {
  kind: 'handoff';
  source: Extract<AsideThread, { kind: 'follow' }>;
  previous: AsideKey | null;
  pairs: SideExchange[];
  trimmed: boolean;
  saved: boolean;
  draft: SideDraft | string;
}

interface Props {
  view: DraftView;
  target: AsideTarget;
  current: () => boolean;
  back: Ref<() => void>;
  onBack: () => void;
  onClose: () => void;
}

const stale = 'This review is no longer current. Return to the answer and review it again.';
const unavailable = 'Couldn’t verify the complete draft. Return to the answer or write a shorter summary.';

/** The original native conversation stays live when this review is cancelled.
 * Only a second exact native result can enter the reviewed empty editor. */
export function SideHandoff({ view, target, current, back, onBack, onClose }: Props) {
  const draft = typeof view.draft === 'string' ? null : view.draft;
  const [error, setError] = useState(typeof view.draft === 'string' ? view.draft : '');
  const [text, setText] = useState('');
  const [ready, setReady] = useState(false);
  const [checking, setChecking] = useState(false);
  const live = useRef(false);
  const submitted = useRef(false);
  const invalid = useRef(false);
  const preview = useRef<Promise<string> | null>(null);
  const body = useRef<HTMLDivElement>(null);
  const literal = useRef<HTMLPreElement>(null);
  const open = () => live.current && current();
  const owned = (checkDraft = true) => {
    const dialog = body.current?.closest<HTMLElement>('[data-aside="handoff"]');
    return !invalid.current && open() && dialog?.isConnected && !dialog.closest('[hidden],[inert],[aria-hidden="true"]') &&
      windowVisible() && document.hasFocus() && dialog.contains(document.activeElement) &&
      !getContextMenuRequest() && (!checkDraft || draft?.current());
  };
  function leave() {
    if (!open()) return;
    live.current = false;
    onBack();
  }
  useImperativeHandle(back, () => leave);

  function fail(reason: string) {
    if (!open() || invalid.current) return;
    // A late result may resolve in this same task, before React retires
    // the old button or a hidden window becomes visible again.
    invalid.current = true;
    setText('');
    setError(reason);
  }

  useLayoutEffect(() => {
    live.current = true;
    body.current?.focus({ preventScroll: true });
    if (!draft || !owned()) {
      if (draft) fail(stale);
      return () => { live.current = false; };
    }
    const invalidate = () => fail(stale);
    const storage = (event: StorageEvent) => {
      if (event.key === null || [ACCESS_MODE_STORAGE_KEY, DRAFTS_STORAGE_KEY, FOLLOWUPS_STORAGE_KEY].includes(event.key)) {
        invalidate();
      }
    };
    const stop = watchVisibility(invalidate);
    window.addEventListener('blur', invalidate);
    window.addEventListener('storage', storage);
    // StrictMode can mount the review effects twice. Keep one preview
    // promise per explicit opening and ignore the retired subscription.
    let active = true;
    const request = preview.current ??= Promise.resolve().then(() => {
      if (!owned()) throw new Error();
      return asideHandoff(target, view.source);
    });
    void request.then(value => {
      if (!active || !open() || invalid.current) return;
      if (!owned()) fail(stale);
      else if (!validSideDraft(value, view.pairs)) fail(unavailable);
      else setText(value);
    }, () => { if (active) fail(unavailable); });
    return () => {
      active = false;
      live.current = false;
      stop();
      window.removeEventListener('blur', invalidate);
      window.removeEventListener('storage', storage);
    };
  }, []);

  function reviewed() {
    const node = body.current;
    const pre = literal.current;
    return !!node && !!pre && node.contains(pre) && pre.childNodes.length === 1 &&
      pre.firstChild instanceof Text && pre.textContent === text &&
      !pre.closest('[hidden],[inert],[aria-hidden="true"]') &&
      pre.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false &&
      reviewAtEnd(node);
  }

  useLayoutEffect(() => {
    const node = body.current;
    if (!node) return;
    node.scrollTop = 0;
    if (!text) {
      if (error && document.activeElement === document.body && document.hasFocus() && windowVisible()) {
        node.focus({ preventScroll: true });
      }
      return;
    }
    const measure = () => setReady(reviewed());
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [text, error]);

  async function insert(event: MouseEvent<HTMLButtonElement>) {
    if (!draft || !text || !ready || submitted.current || invalid.current || !open() || event.defaultPrevented ||
        event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.detail > 1) return;
    const button = event.currentTarget;
    button.focus({ preventScroll: true });
    const valid = () => owned() && reviewed() && document.activeElement === button;
    if (!valid()) return fail(stale);
    submitted.current = true;
    setChecking(true);
    try {
      const fresh = await asideHandoff(target, view.source);
      if (!valid() || fresh !== text || !validSideDraft(fresh, view.pairs)) return fail(stale);
      const stillReviewed = () => !!owned(false) && reviewed() && document.activeElement === button;
      if (!await draft.insert(fresh, stillReviewed)) fail('Couldn’t verify the saved draft. Check the chat before trying again.');
    } catch {
      fail(unavailable);
    }
  }

  return (
    <>
      <header>
        <h3 id="aside-title">Review chat draft</h3>
        <button type="button" tabIndex={0} className="icon-button" aria-label="Close side question" onClick={onClose}>
          <X size={16} aria-hidden="true" />
        </button>
      </header>
      <div className="aside-body" tabIndex={0} ref={body} role="region" aria-label="Chat draft review"
        onScroll={() => setReady(reviewed())}>
        {error ? <p role="alert" className="aside-error">{error}</p> : !text ?
          <p role="status">Checking the side conversation…</p> : (
          <>
            <p><strong>Save this draft on this device for the current chat.</strong> You can edit it before sending.
              Saving the draft sends nothing.</p>
            <p>This closes the side conversation. {view.saved ? 'Your saved copy stays unchanged.' :
              'Unsaved exchanges will be discarded.'} The draft includes {view.trimmed ? 'the last six questions' :
                view.pairs.length === 1 ? 'your question' : 'your questions'} and only the latest answer.</p>
            <SideLiteral ref={literal} primary dir="ltr" label="Exact chat draft" text={text}
              current={() => open() && !invalid.current && !submitted.current} />
          </>
        )}
      </div>
      <footer>
        <button type="button" tabIndex={0} className="button" onClick={leave}>Back to answer</button>
        {text && <button type="button" tabIndex={0} className="button button-primary" disabled={!ready}
          aria-disabled={checking || !ready} onClick={insert}
          onKeyDown={event => {
            if ((event.key === 'Enter' || event.key === ' ') && (event.repeat || event.nativeEvent.isComposing ||
                event.keyCode === 229 || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey)) event.preventDefault();
          }}>
          {checking ? 'Checking draft…' : ready ? 'Save chat draft' : 'Scroll to review'}
        </button>}
      </footer>
    </>
  );
}
