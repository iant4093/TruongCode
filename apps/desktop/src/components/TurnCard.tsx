// One transcript turn: the user's request bubble followed by the assistant's
// response, collapsed tool summaries, reasoning disclosure, a collapsed
// Markdown compaction disclosure, abnormal stop notices and a quiet Copy icon.
//
// Clean/OpenCode-like chrome: no avatar, assistant name, timestamp, streaming
// label, default usage footer or "Turn complete" banner. Assistant prose starts
// flush with the content column; only the user bubble is visually framed.
//
// Performance: the component is memoized and only the in-progress streaming
// text tail renders as plain text (no marked + DOMPurify per token). Every
// completed block renders through the sanitized MarkdownView exactly once, and
// the final assistant answer is full Markdown as soon as the turn completes.
// T112: completed assistant prose passes `mermaid="closed"` to MarkdownView, so
// fully closed ```mermaid fences render as live T104 diagrams (final answer and
// earlier settled blocks) while an unfinished fence in a streaming tail — which
// is never run through Markdown at all — or a truncated final answer stays
// plain/code. User text, reasoning, compaction summaries and tool output keep
// their existing rendering (no diagrams).
import { Component, createContext, memo, startTransition, use, useCallback, useEffect, useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent, MouseEvent as ReactMouseEvent, ReactNode, Ref, RefObject } from 'react';
import { flushSync } from 'react-dom';
import { initialMount, canContinue, nextMount, type TranscriptMount } from '../lib/transcriptMount';
import { captureFindPosition, restoreFindPosition, type FindPosition } from '../lib/findPosition';
import {
  Check,
  ChevronRight,
  Code,
  Copy,
  CornerDownRight,
  FileText,
  FileAudio,
  FileVideo,
  GitFork,
  Minimize2,
  MessageCircleQuestion,
  Quote as QuoteIcon,
  RotateCcw,
  Undo2,
  SquareCheckBig,
  SquarePen,
  TextSelect,
  X,
} from 'lucide-react';
import type { McpAppLink } from '../contract';
import type { OfferSideQuestion } from '../lib/asideSelection';
import { reportLabel } from '../lib/backgroundReport';
import { ImageThumbnail } from './ImageThumbnail';
import { formatImageSize } from '../lib/attachments';
import { recordingKind, recordingLabel } from '../lib/recordings';
import { ImageGallery } from './ImageLightbox';
import { ReplyMedia } from './ReplyMedia';
import { ChatRecording } from './ChatRecording';
import { ReplyImages } from './ReplyImages';
import { replyImageIndex } from '../lib/replyImage';
import { replyClipIndex } from '../lib/replyMedia';
import { StoredPrompt } from './AttachmentContext';
import { historyContext } from '../lib/localContextHistory';
import { liveRun } from '../lib/liveText';
import { copyToClipboard } from '../lib/clipboard';
import { useButtonCopy } from '../lib/copyAction';
import { estimateContextMenuHeight, messageMenuSections } from '../lib/contextMenu';
import { composerFallback, findCodeBlockText, pointFromElement, selectElementText } from '../lib/fieldEdit';
import { completePromptLink, oversizedPrompt, promptChunks, promptPreview } from '../lib/promptLayout';
import { displayedPromptSegments, type PromptLink } from '../lib/promptLinks';
import { promptQuotePreview } from '../lib/promptQuotes';
import { useTimelineDisclosure, type DisclosureControls } from '../lib/timelineDisclosure';
import type { PromptFoldControls } from '../lib/promptFold';
import { turnAnchorMessageId, turnAssistantAnchorMessageId } from '../lib/messageHistory';
import {
  messageQuoteDraft,
  turnAssistantQuoteMessageId,
  turnUserQuoteMessageId,
  type QuoteDraft,
} from '../lib/messageQuotes';
import {
  bindTranscriptOwner, currentTranscriptSelection, quoteMessageZone, resolveQuoteSelection,
} from '../lib/messageQuotesDom';
import type { ReasoningBlock as Reasoning, TextBlock, ToolStepView, TurnRequest, TurnView } from '../lib/ledger';
import type { ImageDocument } from '../lib/markdownImage';
import type { DraftAction } from '../lib/requestDraft';
import { turnCopyText, turnFeed } from '../lib/ledger';
import { compactionRef } from '../lib/compactionDisclosure';
import { COMPACT, presentTimeline, type TimelineDetail } from '../lib/timelineDetail';
import {
  mayContainSessionId,
  sessionLinkPresentation,
  type SessionLinkLookup,
  type SiblingSource,
} from '../lib/sessionMentions';
import { emitToast } from '../lib/toastBus';
import {
  captureMenuSelection, getContextMenuRequest, hideContextMenu, showContextMenu, toContextSections, type ContextMenuIcon,
} from './ContextMenu';
import { watchVisibility, windowVisible } from '../lib/visibility';
import { activatedSessionChip, bindSessionChip, sessionChipGestures, sessionChipToken } from '../lib/sessionChip';
import { MarkdownView } from './MarkdownView';
import { StreamingText } from './StreamingText';
import type { FileNavigation } from '../lib/fileNavigation';
import { NoticeBanner } from './Notice';
import { ToolTimeline } from './ToolTimeline';
import { TurnSources } from './TurnSources';
import { TurnTokens } from './TurnTokens';
import { visibleTokens, type TurnTokenMode } from '../lib/turnTokens';
import { TurnChanges } from './TurnChanges';
import type { InspectRecorded } from '../lib/inspectorDiff';

/** How long the Copy action keeps its Copied / Copy failed feedback. */
const COPY_FEEDBACK_MS = 1600;

const MESSAGE_MENU_ICONS: Record<string, ContextMenuIcon> = {
  'copy-message': Copy,
  'copy-selection': TextSelect,
  'copy-code': Code,
  'quote-message': QuoteIcon,
  'quote-selection': QuoteIcon,
  'ask-on-side': MessageCircleQuestion,
  'select-all': SquareCheckBig,
  'use-as-draft': SquarePen,
  'fork-message': GitFork,
  'undo-message': Undo2,
  'undo-message-keep-files': Undo2,
  'rewind-message': RotateCcw,
};

type CopyState = 'idle' | 'copied' | 'failed';

function renderNotice(notice: TurnView['notices'][number]) {
  return <NoticeBanner key={notice.id} kind={notice.kind} text={notice.text} className="turn-notice" />;
}

const ReasoningBlock = memo(function ReasoningBlock({ text, block, turn, run, expanded, disclosures }: {
  text: string; block: Reasoning; turn?: TurnView; run?: symbol; expanded: boolean; disclosures?: DisclosureControls;
}) {
  const scope = useMemo(() => Symbol(), [
    disclosures, expanded, block.messageId, turn?.id, turn?.startedAt, turn && disclosures && block,
  ]);
  const item = useMemo(() => disclosures && turn
    ? { kind: 'reasoning' as const, turn, block, placement: expanded ? 'expanded' as const : 'grouped' as const }
    : null, [disclosures, turn, block, expanded]);
  const [choice, change] = useTimelineDisclosure(disclosures, item, scope);
  const open = choice.open ?? expanded;
  const body = useRef<HTMLDivElement>(null);
  const previous = useRef<symbol | undefined>(undefined);
  // React replaces a text child on every change and clears any selection.
  // Append only the new suffix to the same inert node. A correction uses
  // the exact DOM text as a fallback instead of retaining a second copy.
  useLayoutEffect(() => {
    const root = body.current;
    if (!root) return;
    const node = root.firstChild;
    if (node instanceof Text && node.length <= text.length &&
        ((run && run === previous.current) || text.startsWith(node.data))) {
      if (text.length > node.length) node.appendData(text.slice(node.length));
    } else {
      root.textContent = text;
    }
    previous.current = run;
  }, [text, run]);

  return (
    <details className="reasoning" open={open || undefined}>
      <summary onClick={event => {
        // Native details can also be opened by Find. Only a deliberate
        // click or keyboard activation of this summary is a saved choice.
        if (event.defaultPrevented || event.button !== 0) return;
        const details = event.currentTarget.closest('details');
        if (!details) return;
        event.preventDefault();
        details.open = !details.open;
        change({ open: details.open });
      }}>
        <ChevronRight size={13} className="reasoning-chevron" aria-hidden="true" />
        <span className="reasoning-label">Reasoning</span>
        <span className="reasoning-meta">{text.length.toLocaleString()} characters</span>
      </summary>
      <div className="reasoning-body" ref={body}>{typeof document === 'undefined' ? text : null}</div>
    </details>
  );
});

/**
 * T44: clickable `@session:<uuid>` chip inside a user bubble. A real button so
 * Tab/Enter/Space work; the label is the known session title or the short-id
 * fallback, and `data-session-raw` keeps the exact source token available for
 * tests/tooltips. The raw message text stays in the turn data for copy/export.
 */
function SessionChip({
  id,
  raw,
  label,
  title,
  onOpen,
}: {
  id: string;
  raw: string;
  label: string;
  title: string;
  onOpen: (sessionId: string) => void;
}) {
  const bind = useCallback((button: HTMLButtonElement | null) =>
    button ? bindSessionChip(button, { id, raw }, label) : undefined, [id, raw, label, title, onOpen]);
  return (
    <button
      type="button"
      ref={bind}
      aria-keyshortcuts="Shift+F10"
      className={label === id ? 'session-link turn-session-link session-link-id' : 'session-link turn-session-link'}
      data-session-id={id}
      data-session-raw={raw}
      title={title}
      aria-label={title}
      onClick={(event) => { if (activatedSessionChip(event.currentTarget, event)?.id === id) onOpen(id); }}
    >
      <span className="session-link-label">{label}</span>
    </button>
  );
}

function focusPromptToggle(bubble: Element | null) {
  const toggle = bubble?.nextElementSibling;
  if (toggle instanceof HTMLButtonElement && toggle.matches('.turn-fold-toggle') &&
      !toggle.closest('[hidden],[inert],[aria-hidden="true"]') && document.hasFocus()) {
    toggle.focus({ preventScroll: true });
  }
}

// Let only content with an alternate Find presentation subscribe.
// Stable message IDs on ordinary text keep target lookup independent of
// the search UI, so opening it needn't rerender each saved reply.
const Finding = createContext(false);
const PromptMeasurements = createContext<((read: () => void) => void) | null>(null);

interface TranscriptProps {
  children: ReactNode;
  finding: boolean;
  scroller?: RefObject<HTMLElement | null>;
  following?: boolean;
  stage?: readonly TurnView[];
}

type MountState = { pending: TranscriptMount | null };

// A display mounts once. Older rows are only added, never removed as the
// reader scrolls. Slicing the keyed children here reuses every mounted card
// without making App or its panels render on each frame.
export class TranscriptTurns extends Component<TranscriptProps, MountState, FindPosition | null> {
  state: MountState = {
    pending: this.props.finding || !this.props.following || typeof requestAnimationFrame !== 'function'
      ? null : initialMount(this.props.stage),
  };
  private frame?: number;
  private firstPaint = true;
  private preparing?: TranscriptMount;
  private quietFrames = 0;
  private yielded = 0;
  private anchoredHeight?: number;

  // A later reply can still add table and syntax styles during its layout
  // effects. Read all newly mounted prompts after those writes, before
  // restoring the reader's position. A child-only commit measures in place.
  private collecting = true;
  private readonly prompts: (() => void)[] = [];
  private readonly measurePrompt = (read: () => void) => {
    if (this.collecting) this.prompts.push(read);
    else read();
  };

  private measurePrompts() {
    this.collecting = false;
    for (const read of this.prompts) read();
    this.prompts.length = 0;
  }

  // Only the resize already anchored by this prepend is handled. Late
  // changes from a live reply, wrapping or highlighting must still follow.
  takeAnchoredResize(scroller: HTMLElement) {
    const height = this.anchoredHeight;
    this.anchoredHeight = undefined;
    return height !== undefined && scroller === this.props.scroller?.current && scroller.scrollHeight === height;
  }

  // Make room for a burst of typing. Continuous input may delay each
  // batch by at most four frames, so older messages still make progress.
  yieldToInput() {
    if (this.state.pending) this.quietFrames = 2;
  }

  static getDerivedStateFromProps(props: TranscriptProps, { pending }: MountState) {
    return pending && (props.finding || !canContinue(pending, props.stage)) ? { pending: null } : null;
  }

  componentDidMount() {
    this.measurePrompts();
    this.schedule();
  }

  private schedule() {
    const { pending } = this.state;
    if (!pending || this.frame !== undefined || this.preparing === pending) return;
    const frame = requestAnimationFrame(() => {
      if (this.frame !== frame) return;
      this.frame = undefined;
      // Leave the first frame for the tail, composer focus and input.
      if (this.firstPaint) {
        this.firstPaint = false;
        this.schedule();
        return;
      }
      if (this.quietFrames > 0 && this.yielded < 4) {
        this.quietFrames--;
        this.yielded++;
        this.schedule();
        return;
      }
      this.quietFrames = 0;
      this.yielded = 0;
      this.preparing = pending;
      // Let edits and live events interrupt rendering the older cards.
      startTransition(() => {
        this.setState((state, { stage }) => state.pending === pending && canContinue(pending, stage)
          ? { pending: nextMount(pending, stage) } : null);
      });
    });
    this.frame = frame;
  }

  private cancel() {
    if (this.frame !== undefined) cancelAnimationFrame(this.frame);
    this.frame = undefined;
  }

  componentWillUnmount() {
    this.prompts.length = 0;
    this.cancel();
  }

  // Commands that inspect the DOM synchronously need the complete prompt
  // order before choosing a target. Never move focus or start new reads.
  finish() {
    if (this.state.pending) flushSync(() => this.setState({ pending: null }));
  }

  getSnapshotBeforeUpdate(_props: TranscriptProps, previous: MountState) {
    this.collecting = true;
    // Find has its own pre-commit anchor, including prompt folds.
    if (!previous.pending || previous.pending === this.state.pending || this.props.finding) return null;
    // A short wheel movement can stay inside the follow threshold. Older
    // rows aren't new output, so keep that movement even while following.
    const scroller = this.props.scroller?.current;
    if (!scroller) return null;
    const position = captureFindPosition(scroller, false);
    if (position?.pinned) position.pinned = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 1;
    return position;
  }

  componentDidUpdate(_props: TranscriptProps, _state: MountState, position: FindPosition | null) {
    this.measurePrompts();
    if (this.preparing !== this.state.pending) this.preparing = undefined;
    const scroller = this.props.scroller?.current;
    if (position && scroller && restoreFindPosition(scroller, position) && this.props.following) {
      this.anchoredHeight = scroller.scrollHeight;
    }
    if (this.state.pending) this.schedule();
    else this.cancel();
  }

  render() {
    const { finding, children } = this.props;
    const { pending } = this.state;
    return (
      <PromptMeasurements value={this.measurePrompt}>
        <Finding value={finding}>
          <div className="turns" data-turn-start={pending?.start} aria-busy={pending ? true : undefined}
            onWheelCapture={pending ? event => {
              if (event.isTrusted && event.deltaY) this.yieldToInput();
            } : undefined}
          >
            {pending && Array.isArray(children) ? children.slice(pending.start) : children}
          </div>
        </Finding>
      </PromptMeasurements>
    );
  }
}

/**
 * User prompts remain literal text. A web link has no href, alternate
 * label or browser navigation. Copy/export read the raw request.
 */
function UserMessageText({
  text,
  original,
  folded,
  finding,
  sessionLinks,
  onOpenSessionLink,
  onOpenLink,
}: {
  text: string;
  original: string;
  folded: boolean;
  finding: boolean;
  sessionLinks: SessionLinkLookup;
  onOpenSessionLink: (sessionId: string) => void;
  onOpenLink?: (link: PromptLink, anchor: HTMLElement) => void;
}) {
  const chunks = useMemo(() => finding ? null : promptChunks(text), [finding, text]);
  const linked = !!onOpenLink && (original === text || (folded && promptPreview(original) === text));
  // The first chunk always includes the complete preview. Keep later
  // chunks as literal text without scanning them for links.
  const first = chunks?.[0]?.text ?? text;
  const segments = useMemo(() => displayedPromptSegments(first, linked ? original : undefined),
    [first, original, linked]);
  const measure = folded || oversizedPrompt(original);
  const candidates = useRef<Map<PromptLink, HTMLSpanElement> | null>(null);
  const [visible, setVisible] = useState<ReadonlySet<PromptLink> | null>(null);
  useLayoutEffect(() => {
    const nodes = candidates.current;
    const bubble = nodes?.values().next().value?.closest<HTMLElement>('.turn-bubble-text');
    const root = bubble?.closest('.workbench-scroll');
    if (!measure || !nodes || !bubble || !root) {
      setVisible(null);
      return;
    }
    let retired = false;
    const check = () => {
      if (retired || !bubble.isConnected) return;
      const next = new Set<PromptLink>();
      for (const [item, node] of nodes) {
        if (completePromptLink(node)) next.add(item);
        else if (document.activeElement === node) focusPromptToggle(bubble);
      }
      setVisible(before => before?.size === next.size && [...next].every(link => before.has(link)) ? before : next);
    };
    check();
    const resize = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(check) : null;
    resize?.observe(bubble);
    resize?.observe(root);
    const observer = typeof IntersectionObserver !== 'undefined'
      ? new IntersectionObserver(check, { root, threshold: [0, 1] }) : null;
    for (const node of nodes.values()) observer?.observe(node);
    return () => { retired = true; resize?.disconnect(); observer?.disconnect(); };
  }, [segments, folded, measure]);

  function render(segment: (typeof segments)[number], index: number) {
    if (segment.kind === 'text') {
      return <span key={`text:${index}`}>{segment.text}</span>;
    }
    if (segment.kind === 'web') {
      const enabled = !measure || visible?.has(segment);
      return (
        <span key={`url:${segment.start}:${segment.url}`} dir="ltr"
          ref={measure ? node => {
            if (node) (candidates.current ??= new Map()).set(segment, node);
            else candidates.current?.delete(segment);
          } : undefined}
          className={enabled ? 'turn-prompt-link' : undefined}
          role={enabled ? 'link' : undefined} tabIndex={enabled ? 0 : undefined}
          onBlur={event => {
            // The browser can evict focus before either observer runs. Preserve a
            // keyboard destination only if focus fell back to the document.
            const node = event.currentTarget;
            if (!enabled || !measure || event.relatedTarget !== null || !node.closest('[hidden],[inert]')) return;
            queueMicrotask(() => {
              if (node.isConnected && document.activeElement === document.body && node.closest('[hidden],[inert]')) {
                focusPromptToggle(node.closest('.turn-bubble-text'));
              }
            });
          }}
          onAuxClick={event => { if (enabled) event.preventDefault(); }}
          onClick={event => {
            if (!enabled || event.defaultPrevented || event.button !== 0 || event.detail > 1 || event.ctrlKey ||
                event.altKey || event.metaKey || event.shiftKey || window.getSelection()?.isCollapsed === false) return;
            event.preventDefault();
            event.stopPropagation();
            onOpenLink?.(segment, event.currentTarget);
          }}
          onKeyDown={event => {
            if (!enabled || event.defaultPrevented || event.key !== 'Enter' || event.nativeEvent.isComposing ||
                event.nativeEvent.keyCode === 229 || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
            event.preventDefault();
            event.stopPropagation();
            if (!event.repeat && document.activeElement === event.currentTarget) onOpenLink?.(segment, event.currentTarget);
          }}
        >{segment.raw}</span>
      );
    }
    const { label, title } = sessionLinkPresentation(segment.id, sessionLinks);
    return (
      <SessionChip
        key={`session:${segment.id}:${index}`}
        id={segment.id}
        raw={segment.raw}
        label={label}
        title={title}
        onOpen={onOpenSessionLink}
      />
    );
  }
  const content = segments.every(segment => segment.kind === 'text') ? first : segments.map(render);
  if (!chunks) return <>{content}</>;
  return <>{chunks.map((chunk, index) => (
    <span key={chunk.offset} className="prompt-chunk"
      style={{ containIntrinsicBlockSize: 'auto ' + chunk.lines + 'lh' }}>{index === 0 ? content : chunk.text}</span>
  ))}</>;
}

/** Keep ordinary prompts intact for selection. Render oversized folded
 * prompts from a short prefix until expanded or searched. Whole-message
 * actions always use the original request. */
function FoldablePrompt({ text, reveal, onResize, children, selectAll, request, folds }: {
  request: TurnRequest | null;
  folds?: PromptFoldControls;
  selectAll: Ref<() => void>;
  text: string;
  reveal: boolean;
  onResize?: () => void;
  children: (visible: string, folded: boolean) => ReactNode;
}) {
  const id = useId();
  const body = useRef<HTMLDivElement>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const measurePrompt = use(PromptMeasurements);
  const pending = useRef<{ previousTop?: number; select?: boolean } | null>(null);
  const scope = useMemo(() => Symbol(), [folds, text, request?.id, request?.createdAt,
    request?.attachments, request?.images, request?.steered]);
  const [opened, setOpened] = useState<symbol | null>(null);
  const expanded = opened === scope;
  const [wrapped, setWrapped] = useState(false);
  const quotes = useMemo(() => promptQuotePreview(text), [text]);
  const long = useMemo(() => oversizedPrompt(text) || text.trimEnd().split(/\r\n?|\n/, 13).length > 12, [text]);
  const foldable = !reveal && (!!quotes || long || wrapped) && !use(Finding);
  const folded = foldable && !expanded;

  // Only replay a verified manual expansion. Never change the layout
  // under a reader who interacted while that check was in flight.
  const checking = useRef<AbortController | null>(null);
  useLayoutEffect(() => {
    const proof = request && folds?.restore(request);
    if (!proof) return;
    const stop = new AbortController();
    checking.current = stop;
    const cancel = () => stop.abort();
    const timer = window.setTimeout(cancel, 750);
    stop.signal.addEventListener('abort', () => {
      window.clearTimeout(timer);
      if (checking.current === stop) checking.current = null;
    });
    for (const event of ['pointerdown', 'wheel', 'touchstart', 'keydown']) {
      window.addEventListener(event, cancel, { capture: true, passive: true, signal: stop.signal });
    }
    void proof.then(verified => {
      if (verified && !stop.signal.aborted) setOpened(scope);
      cancel();
    }, cancel);
    return cancel;
  }, [folds, request, scope]);

  // A context-menu Select all must never silently select just the preview.
  useImperativeHandle(selectAll, () => () => {
    if (!body.current?.isConnected) return;
    if (folded && (quotes || oversizedPrompt(text))) {
      pending.current = { select: true };
      checking.current?.abort();
      setOpened(scope);
    } else {
      selectElementText(body.current, 'text');
    }
  }, [folded, text, scope, quotes]);

  useLayoutEffect(() => {
    const node = body.current;
    if (!node || long || quotes) return;
    let active = true;
    function measure() {
      if (!active || !node || body.current !== node) return;
      const line = Number.parseFloat(getComputedStyle(node).lineHeight);
      setWrapped(line > 0 && node.offsetHeight > 12 * line + 1);
    }
    if (typeof ResizeObserver === 'undefined') return measure();
    if (measurePrompt) measurePrompt(measure);
    else measure();
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => {
      active = false;
      observer.disconnect();
    };
  }, [long, text, quotes, measurePrompt]);

  useLayoutEffect(() => {
    const intent = pending.current;
    if (!intent) return;
    pending.current = null;
    if (intent.select && !folded && body.current) selectElementText(body.current, 'text');
    // Closing a prompt from below should keep the toggle near the pointer.
    const button = toggle.current;
    const scroller = button?.closest<HTMLElement>('.workbench-scroll');
    if (folded && button && scroller && intent.previousTop !== undefined) {
      const scale = scroller.clientWidth ? scroller.getBoundingClientRect().width / scroller.clientWidth : 1;
      scroller.scrollTop += (button.getBoundingClientRect().top - intent.previousTop) / (scale || 1);
    }
    onResize?.();
  }, [expanded, folded, onResize]);

  function change(next: boolean, manual = false) {
    checking.current?.abort();
    if (manual && request) folds?.change(request, next);
    const scroller = body.current?.closest<HTMLElement>('.workbench-scroll');
    const above = body.current && scroller && body.current.getBoundingClientRect().top < scroller.getBoundingClientRect().top;
    pending.current = { previousTop: !next && above ? toggle.current?.getBoundingClientRect().top : undefined };
    setOpened(next ? scope : null);
  }

  return (
    <>
      <div id={id} data-find-message-id={request?.id ?? undefined}
        className={`turn-bubble-text${folded ? ' is-folded' : ''}${folded && quotes ? ' has-quoted-preview' : ''}`}
        onFocusCapture={event => {
          if (folded && !(event.target instanceof Element && event.target.matches('.turn-prompt-link'))) change(true);
        }}>
        <div ref={body}>
          {folded && quotes ? quotes.map((part, index) => (
            part.kind === 'quote' || part.kind === 'excerpt' ? (
              <span key={index} className="turn-prompt-quote" data-excerpt={part.kind === 'excerpt' || undefined}>
                {part.text}
              </span>
            ) : (
              <span key={index} className={part.kind === 'plain' ? 'turn-prompt-prose' : 'turn-prompt-gap'}>
                {promptPreview(part.text)}
              </span>
            )
          )) : children(folded ? promptPreview(text) : text, folded)}
        </div>
      </div>
      {foldable && (
        <button type="button" ref={toggle} className="turn-fold-toggle" data-quote-ignore="true"
          title={folded && quotes ? 'Show the full quoted context and message' : undefined}
          aria-controls={id} aria-expanded={expanded} onClick={() => change(!expanded, true)}>
          {expanded ? 'Show less' : 'Read more'}
        </button>
      )}
    </>
  );
}

export interface SessionChipMenu {
  id: string;
  anchor: HTMLButtonElement;
  point: { x: number; y: number };
  turn: TurnView;
  current: () => boolean;
}

// Only distinct assistant messages can be collapsed as progress.
// Multiple parts of a single message remain visible together.
function hasMultipleReplies(turn: TurnView) {
  let first: string | undefined;
  for (const block of turn.blocks) {
    if (block.kind !== 'text' || !block.messageId) continue;
    if (first && first !== block.messageId) return true;
    first = block.messageId;
  }
  return false;
}

function TurnCardImpl({
  turn,
  appViews,
  activeLaunches,
  selectedCallId = null,
  selectedTool,
  onSelectTool,
  onInspectRecorded,
  onForkHere,
  onUndoHere,
  onKeepFiles,
  onRewindHere,
  onReviewDraft,
  sessionLinks,
  onOpenSessionLink,
  onSessionChipMenu,
  navigation,
  foldUserMessages = false,
  promptFolds,
  disclosures,
  detail = COMPACT,
  showSources = false,
  turnTokens = 'off',
  revealPrompts: forceReveal = false,
  onPromptResize,
  onQuote,
  offerSideQuestion,
  sendingImage = false,
  navigationTarget = false,
  loadedPosition,
}: {
  turn: TurnView;
  appViews?: readonly McpAppLink[];
  activeLaunches?: ReadonlySet<ToolStepView>;
  selectedCallId?: string | null;
  selectedTool?: ToolStepView;
  onSelectTool: (callId: string, tool: ToolStepView) => void;
  onInspectRecorded?: InspectRecorded;
  /** T36: fork the conversation through the end of this turn into a new session. */
  onForkHere: (messageId: string) => void;
  onUndoHere?: (messageId: string) => void;
  onKeepFiles?: (request: TurnRequest) => (() => void) | undefined;
  /** T36: ask to rewind to the start of this turn (opens the confirm modal). */
  onRewindHere: (messageId: string) => void;
  onReviewDraft?: (request: TurnRequest) => DraftAction | undefined;
  /** T44: known session titles/workspaces for `@session:` chip labels. */
  sessionLinks: SessionLinkLookup;
  /** T44: open a session from a chip (stable; App switches cross-workspace). */
  onOpenSessionLink: (sessionId: string) => void;
  onSessionChipMenu?: (menu: SessionChipMenu) => void;
  navigation?: FileNavigation;
  foldUserMessages?: boolean;
  promptFolds?: PromptFoldControls;
  disclosures?: DisclosureControls;
  detail?: TimelineDetail;
  showSources?: boolean;
  turnTokens?: TurnTokenMode;
  revealPrompts?: boolean;
  onPromptResize?: () => void;
  /** T46: add a selected passage or whole message to the composer's quote cards. */
  onQuote: (draft: QuoteDraft) => void;
  offerSideQuestion?: OfferSideQuestion;
  /**
   * T63: this turn's `send_prompt` request (carrying image attachments) is
   * still in flight. While the optimistic bubble is already on screen, show
   * `Sending image…` instead of `Waiting for the first token…` so the host/IPC
   * + validation phase is not mistaken for a stuck provider.
   */
  sendingImage?: boolean;
  navigationTarget?: boolean;
  loadedPosition?: string;
}) {
  const feed = useMemo(() => turnFeed(turn), [turn]);
  const [reveal, setReveal] = useState(false);
  const history = turn.request && historyContext(turn.request);
  const progress = turn.status === 'completed' && detail.timelineCommentary !== 'separate' &&
    turn.blocks.length > 1 && hasMultipleReplies(turn);
  const changesForFind = progress || !!history || (!!turn.request && oversizedPrompt(turn.request.text));
  const revealPrompts = forceReveal || (changesForFind && use(Finding));
  const activity = useMemo(() => presentTimeline(
    turn, feed, detail, selectedTool ?? selectedCallId, appViews, reveal, revealPrompts || navigationTarget, activeLaunches,
  ), [turn, feed, detail, selectedTool, selectedCallId, appViews, reveal, revealPrompts, navigationTarget, activeLaunches]);
  const selectPrompt = useRef<(() => void) | null>(null);
  // T46 source anchors recorded with a quote: the request message for user
  // quotes, the last visible assistant message for assistant quotes (never the
  // user request id — see turnAssistantQuoteMessageId).
  const userQuoteMessageId = turnUserQuoteMessageId(turn);
  const assistantQuoteMessageId = turnAssistantQuoteMessageId(turn);
  const streaming = turn.status === 'streaming';
  const tokens = useMemo(() => turnTokens !== 'off' && !streaming && turn.request &&
    !turn.request.report && !turn.steerPending ? visibleTokens(turn, activity.items) : undefined,
    [turnTokens, streaming, turn, activity.items]);
  // T55: an accepted steer that has not been injected at a step boundary yet.
  // It shows a quiet "applies at the next step" note instead of the normal
  // waiting-for-token / empty-response placeholders.
  const steeringPending =
    streaming && turn.steerPending === true && turn.blocks.length === 0 && turn.tools.length === 0;
  const waiting =
    streaming &&
    !steeringPending &&
    !turn.request?.report &&
    turn.blocks.length === 0 &&
    turn.tools.length === 0 &&
    turn.notices.length === 0;
  const attachments = turn.request?.attachments ?? turn.request?.images ?? [];
  const hasFiles = attachments.some((file) => 'kind' in file);
  const sendingImages = sendingImage && attachments.length > 0;
  // Only the trailing text block of a still-streaming turn is in progress;
  // earlier text blocks (before a tool/compaction/another message) are final
  // and keep their MarkdownView while the turn streams on.
  const lastFeedItem = feed[feed.length - 1];
  const streamingTailId =
    streaming && lastFeedItem?.kind === 'block' && lastFeedItem.block.kind === 'text'
      ? lastFeedItem.block.id
      : null;
  // The same primary transcript guard used by inline media checks the
  // displayed turn and block identities again at the moment of activation.
  const siblings = useMemo(() => {
    const lookup = sessionLinks.sibling;
    const scope = navigation?.pictures;
    const source = navigation?.sessionId;
    const workspace = navigation?.workspace;
    if (!lookup || !scope || !source || !workspace || turn.status !== 'completed' ||
        !turn.request?.id || turn.request.report) return;
    const sources = new Map<TextBlock, SiblingSource>();
    for (const block of turn.blocks) {
      if (block.kind !== 'text' || !block.messageId || !mayContainSessionId(block.text)) continue;
      const { text, messageId } = block;
      sources.set(block, {
        owner: id => lookup(id, source, workspace),
        current: anchor => block.text === text && block.messageId === messageId &&
          scope.current(turn, block, anchor),
      });
    }
    return sources;
  }, [turn, navigation, sessionLinks]);
  // Reply paths, including those in imported history, are untrusted hints
  // relative to the currently displayed workspace. Never infer an origin
  // from the contents of the prompt, a tool result or a local file URL.
  const pictures = useMemo(() => {
    const scope = navigation?.pictures;
    if (!scope || !navigation?.sessionId || !navigation.workspace || !turn.request || turn.status !== 'completed') return;
    const documents = new Map<TextBlock, ImageDocument>();
    const images = turn.blocks.some(block => block.kind === 'text' && block.messageId &&
      /\.(?:png|jpe?g|webp) *`/i.test(block.text)) ? replyImageIndex() : undefined;
    let clips: ReturnType<typeof replyClipIndex> | undefined;
    for (const block of turn.blocks) {
      if (block.kind !== 'text' || !block.messageId) continue;
      const media = scope.clips && /[`\[]/.test(block.text);
      const folders = navigation.openFolder && /[`\[]/.test(block.text) && block.text.includes('/');
      if (!media && !folders && !block.text.includes('![') && !(images && block.text.includes('`'))) continue;
      documents.set(block, {
        workspace: navigation.workspace, path: null, budget: scope.budget,
        clips: media ? { index: clips ??= replyClipIndex(), order: documents.size } : undefined,
        imageMentions: images ? { index: images, order: documents.size } : undefined,
        current: anchor => !!anchor && scope.current(turn, block, anchor),
        open(path, anchor) {
          if (scope.current(turn, block, anchor)) navigation.open({ kind: 'file', path }, anchor);
        },
      });
    }
    return { documents, clips, images };
  }, [turn, navigation]);
  // Response-level copy: assistant prose only (reasoning, compaction summaries
  // and tool output stay out). No text → the action is not rendered.
  // Join potentially large blocks only on a user action.
  const canCopy = turn.blocks.some((block) => block.kind === 'text' && block.text.length > 0);
  const [copyState, setCopyState] = useState<CopyState>('idle');
  const copyTimer = useRef<number | null>(null);
  const galleryOwner = JSON.stringify([navigation?.workspace, navigation?.sessionId, turn.id, turn.request?.id]);
  const copyResponse = useButtonCopy(turn, galleryOwner);
  const article = useRef<HTMLElement>(null);
  const messageMenu = useRef<{ id: number; owner: string; source: TurnRequest | TurnView } | null>(null);

  function retireMessageMenu() {
    const previous = messageMenu.current;
    messageMenu.current = null;
    if (previous && getContextMenuRequest()?.id === previous.id) hideContextMenu();
  }

  // A streaming response can advance without replacing the prompt above
  // it. Retire only the menu belonging to the replaced row or conversation.
  useLayoutEffect(() => {
    if (article.current) bindTranscriptOwner(article.current, galleryOwner, turn);
    const previous = messageMenu.current;
    if (previous && (previous.owner !== galleryOwner ||
        (previous.source !== turn.request && previous.source !== turn))) retireMessageMenu();
  }, [turn, galleryOwner]);

  useEffect(() => () => retireMessageMenu(), []);

  useLayoutEffect(() => {
    if (copyTimer.current !== null) {
      copyTimer.current = null;
      setCopyState('idle');
    }
    return () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    };
  }, [turn, galleryOwner]);

  function handleCopy(button: HTMLButtonElement) {
    if (copyTimer.current !== null) {
      window.clearTimeout(copyTimer.current);
      copyTimer.current = null;
      setCopyState('idle');
    }
    void copyResponse(button, turnCopyText(turn), () => !!article.current?.contains(button), ok => {
      setCopyState(ok ? 'copied' : 'failed');
      copyTimer.current = window.setTimeout(() => {
        copyTimer.current = null;
        setCopyState('idle');
      }, COPY_FEEDBACK_MS);
    });
  }

  function chipMenu(event: ReactKeyboardEvent<HTMLElement> | ReactMouseEvent<HTMLElement>) {
    const target = event.target instanceof Element ? event.target : null;
    const anchor = target?.closest<HTMLButtonElement>('button.session-link');
    const article = event.currentTarget;
    if (!anchor || !onSessionChipMenu || !article.contains(anchor)) return false;
    event.preventDefault();
    event.stopPropagation();
    const token = sessionChipToken(anchor);
    if (!token || ('key' in event && (event.repeat || document.activeElement !== anchor))) return true;
    const point = 'clientX' in event && (event.clientX || event.clientY)
      ? { x: event.clientX, y: event.clientY } : pointFromElement(anchor);
    onSessionChipMenu({
      id: token.id, anchor, turn, point,
      current: () => article.contains(anchor) && sessionChipToken(anchor) === token,
    });
    return true;
  }

  function handleChipKey(event: ReactKeyboardEvent<HTMLElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
        event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) chipMenu(event);
  }

  // T27: right-click on the user bubble or assistant response opens a compact
  // copy menu for this message (Copy message / Copy selection / Copy code /
  // Select all). Buttons, links and inputs keep their own handling: the
  // document fallback shows link/edit/generic menus for those targets.
  function handleTurnContextMenu(event: ReactMouseEvent<HTMLElement>) {
    if (event.defaultPrevented || chipMenu(event)) return;
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    if (target.closest('.turn-background-report')) {
      event.preventDefault();
      return;
    }
    if (
      target.closest('button, a[href], input, textarea, select, [contenteditable="true"]') &&
      !target.closest('.turn-request-row .turn-attachments button')
    ) {
      return;
    }
    const isRequest = Boolean(target.closest('.turn-request-row'));
    const card = event.currentTarget;
    const region = target.closest<HTMLElement>(isRequest ? '.turn-bubble' : '.turn-feed');
    const visible = region?.textContent;
    const selection = captureMenuSelection(region);
    const messageText = isRequest ? (turn.request?.text ?? '') : turnCopyText(turn);
    const selectionText = selection?.text ?? '';
    const codeText = findCodeBlockText(target);
    const hasContent = !!visible?.trim();
    // T36: the history anchor is the selected message itself. The backend
    // resolves either the user request or an assistant row to the same turn
    // boundary (the whole turn), so Fork from here / Rewind to here… agree no
    // matter which bubble was right-clicked. Unsaved optimistic turns have no
    // anchor and keep the entries disabled.
    const anchorMessageId = isRequest
      ? turnAnchorMessageId(turn)
      : turnAssistantAnchorMessageId(turn);
    // T46: Quote message only for a real user request or assistant prose
    // (tool output, reasoning and compaction only allow selection quotes).
    // Quote selection only when the live selection resolves to one message;
    // the draft carries that message's role/turn/message anchor, not the
    // right-clicked one, so a selection quoted from another turn is labelled
    // honestly.
    const quoteZone = quoteMessageZone(target);
    const messageQuote =
      quoteZone === 'none'
        ? null
        : messageQuoteDraft(turn, quoteZone, messageText);
    const selectedQuote = resolveQuoteSelection(window.getSelection());
    const ask = selection && selectedQuote ? offerSideQuestion?.(selectedQuote) : undefined;
    const selectionQuote: QuoteDraft | null =
      selectedQuote === null
        ? null
        : {
            role: selectedQuote.role,
            text: selectedQuote.text,
            ...(selectedQuote.layout && { layout: selectedQuote.layout }),
            turnId: selectedQuote.turnId,
            messageId: selectedQuote.messageId,
          };
    const reuse = isRequest && turn.request ? onReviewDraft?.(turn.request) : undefined;
    const keep = isRequest && turn.request ? onKeepFiles?.(turn.request) : undefined;
    const specs = messageMenuSections({
      reuse,
      messageText,
      selectionText,
      codeText,
      hasContent,
      history: { messageId: anchorMessageId, undo: !!onUndoHere, keepFiles: !!keep },
      quote: {
        askOnSide: !!ask,
        messageText: messageQuote?.text ?? '',
        selectionText: selectionQuote?.text ?? '',
      },
    });
    if (specs.length === 0) return;
    event.preventDefault();
    event.stopPropagation();
    const doc = card.ownerDocument;
    const originalFocus = doc.activeElement;
    const transcript = selection && card.closest<HTMLElement>('.workbench-scroll');
    const composer = composerFallback();
    let quoting = false;
    let menuRoot: HTMLElement | null = null;
    const current = () => messageMenu.current?.id === id && card.isConnected && card.contains(target) &&
      windowVisible() && !getContextMenuRequest() && !target.closest('[hidden], [inert], [aria-hidden="true"]') &&
      target.checkVisibility?.({ checkOpacity: true, checkVisibilityCSS: true }) !== false &&
      (!region || (region.contains(target) && region.textContent === visible));
    const dispatch = () => current() && (menuRoot ? menuRoot.contains(doc.activeElement) && doc.hasFocus()
      : doc.activeElement === originalFocus);
    const selected = () => dispatch() && selection?.current() ? selection.text : undefined;
    const copyWithToast = async (text: string, success: string, failure: string, passage = false) => {
      if (!dispatch() || (passage && !selection?.current())) return;
      // A denied clipboard write can reach the WebView fallback after a
      // different editor has taken focus and then returned it to BODY.
      const pending = new AbortController();
      const cancel = () => pending.abort();
      const options = { capture: true, signal: pending.signal };
      let moved: EventTarget | null = null;
      doc.addEventListener('focusin', event => { moved ??= event.target; }, options);
      doc.addEventListener('keydown', cancel, options);
      doc.addEventListener('pointerdown', cancel, options);
      window.addEventListener('blur', cancel, { signal: pending.signal });
      pending.signal.addEventListener('abort', watchVisibility(cancel), { once: true });
      const permitted = (fallback?: HTMLTextAreaElement) => {
        if (pending.signal.aborted || !current() || (moved && moved !== fallback)) return false;
        if (fallback) {
          // The copy helper owns just this temporary selection.
          moved = null;
          return doc.activeElement === fallback;
        }
        return doc.activeElement === doc.body || !!menuRoot?.contains(doc.activeElement) ||
          (!menuRoot && doc.activeElement === originalFocus);
      };
      const valid = (fallback?: HTMLTextAreaElement) =>
        permitted(fallback) && (!!fallback || !passage || !!selection?.current());
      try {
        const ok = await copyToClipboard(text, valid, card, { exact: true });
        if (!permitted()) return;
        emitToast(ok ? 'success' : 'error', ok ? success : failure);
        if (!passage && menuRoot) composerFallback()?.focus({ preventScroll: true });
      } finally {
        cancel();
      }
    };
    const sections = toContextSections(specs, MESSAGE_MENU_ICONS, {
      'copy-message': {
        onSelect: () => copyWithToast(messageText, 'Message copied.', 'Could not copy the message.'),
      },
      'copy-selection': {
        onSelect: () => copyWithToast(selectionText, 'Selection copied.', 'Could not copy the selection.', true),
      },
      'copy-code': {
        onSelect: () => copyWithToast(codeText, 'Code copied.', 'Could not copy the code.'),
      },
      'quote-message': {
        restoreFocusOnSelect: true,
        onSelect: () => {
          quoting = true;
          if (messageQuote !== null) onQuote(messageQuote);
        },
      },
      'quote-selection': {
        restoreFocusOnSelect: true,
        onSelect: () => {
          quoting = true;
          if (selectionQuote && selectedQuote && dispatch() && currentTranscriptSelection(selectedQuote)) {
            onQuote(selectionQuote);
          }
        },
      },
      'ask-on-side': {
        onSelect: () => { if (dispatch() && selection?.current()) ask?.(); },
      },
      'select-all': {
        onSelect: () => {
          if (!region || !dispatch()) return;
          if (isRequest && (history || region.querySelector('.turn-fold-toggle')) && selectPrompt.current) {
            selectPrompt.current();
            return;
          }
          const scope = isRequest ? region.querySelector('.turn-bubble-text') ?? region : region;
          selectElementText(scope, isRequest ? 'text' : 'contents');
        },
      },
      'use-as-draft': { onSelect: () => reuse?.onSelect() },
      'fork-message': {
        onSelect: () => {
          if (anchorMessageId !== null) onForkHere(anchorMessageId);
        },
      },
      'undo-message': {
        onSelect: () => {
          if (anchorMessageId !== null) onUndoHere?.(anchorMessageId);
        },
      },
      'undo-message-keep-files': { onSelect: () => keep?.() },
      'rewind-message': {
        onSelect: () => {
          if (anchorMessageId !== null) onRewindHere(anchorMessageId);
        },
      },
    });
    const id = showContextMenu({
      x: Math.round(event.clientX),
      y: Math.round(event.clientY),
      label: isRequest ? 'User message actions' : 'Assistant message actions',
      menuId: 'message-context-menu',
      testId: 'context-menu-message',
      width: 244,
      estimatedHeight: estimateContextMenuHeight(specs),
      anchor: card,
      textActions: { selectAll: 'select-all', copy: 'copy-selection', nativeCopy: selected },
      focusItem(item, options) {
        menuRoot = item.closest('[data-context-menu]');
        if (selection) selection.focusItem(item, options);
        else item.focus(options);
      },
      fallbackFocus: composer,
      // A selected passage belongs to the reader. Focusing the editor
      // on cancellation would replace it with the draft's own selection.
      restoreFocus: selection && transcript && originalFocus === transcript ? () => {
        if (!current() || !doc.hasFocus() || !transcript.contains(card)) return;
        if (quoting) {
          // A deliberate Quote still returns to the original composer.
          if (composer?.isConnected && (doc.activeElement === doc.body || menuRoot?.contains(doc.activeElement))) {
            composer.focus({ preventScroll: true });
          }
        } else if (menuRoot?.contains(doc.activeElement) && selection.current()) {
          selection.focusItem(transcript, { preventScroll: true });
        }
      } : undefined,
      sections,
    });
    messageMenu.current = { id, owner: galleryOwner, source: isRequest && turn.request ? turn.request : turn };
  }

  const copyLabel =
    copyState === 'copied'
      ? 'Response copied to clipboard'
      : copyState === 'failed'
        ? 'Copy failed — try again'
        : 'Copy response';
  const copyTitle =
    copyState === 'copied' ? 'Copied' : copyState === 'failed' ? 'Copy failed' : 'Copy response';
  const request = turn.request;
  const report = request?.report;
  const prompt = (text: string, folded = false) => (
    <UserMessageText text={text} original={request?.text ?? text} folded={folded}
      finding={revealPrompts} sessionLinks={sessionLinks}
      onOpenLink={!history && request?.id && !turn.steerPending && navigation?.openPromptLink
        ? (link, anchor) => navigation.openPromptLink?.(link, request, anchor) : undefined}
      onOpenSessionLink={onOpenSessionLink} />
  );

  const visibleText = history?.prompt ?? turn.request?.text;
  const content = visibleText && (foldUserMessages ? (
    <FoldablePrompt text={visibleText} reveal={revealPrompts} onResize={onPromptResize}
      selectAll={history ? null : selectPrompt} request={turn.request} folds={promptFolds}>
      {prompt}
    </FoldablePrompt>
  ) : (
    <div className="turn-bubble-text" data-find-message-id={turn.request?.id}>
      {prompt(visibleText)}
    </div>
  ));

  return (
    <article
      ref={article}
      className={`turn${streaming ? ' is-streaming' : ''}`}
      data-turn-id={turn.id}
      aria-label={loadedPosition}
      data-prompt-turn={turn.request && !report && !turn.steerPending ? '' : undefined}
      aria-current={navigationTarget ? 'true' : undefined}
      onContextMenu={handleTurnContextMenu}
      onKeyDown={handleChipKey}
      {...sessionChipGestures}
    >
      {navigationTarget && turn.request && !report && (
        <span role="heading" aria-level={3} aria-label={loadedPosition}
          className="sr-only" data-prompt-focus="" tabIndex={-1} />
      )}
      {report ? (
        <div className="turn-background-report" data-quote-ignore="true">
          <span className="sr-only">Background report. </span>
          {reportLabel(report, detail.timelineNotices === 'hidden' || detail.timelineShell === 'hidden')}
        </div>
      ) : turn.request && (
        <div className="turn-request-row">
          <div
            className={`turn-bubble${
              attachments.length > 0 ? ' has-images' : ''
            }${turn.request.text.length === 0 ? ' is-image-only' : ''}`}
            data-quote-role="user"
            data-quote-message-id={userQuoteMessageId ?? undefined}
          >
            {turn.request.steered && (
              <span
                className="turn-steered-tag"
                data-testid="steer-tag"
                title="Steered into the running turn at the next step boundary"
              >
                <CornerDownRight size={11} strokeWidth={2} aria-hidden="true" />
                Steered
              </span>
            )}
            {attachments.length > 0 && (
              <ImageGallery owner={galleryOwner} fallback={composerFallback}>
                <div
                  className="turn-attachments"
                  role="group"
                  aria-label={`Attached ${hasFiles ? 'files' : 'images'} (${attachments.length})`}
                >
                  {attachments.map((image, index) => 'kind' in image && image.kind === 'recording' ? (
                    <ChatRecording key={index} index={index} turn={turn} onResize={onPromptResize}>
                      <span className="turn-document turn-recording" data-testid="turn-recording" title={image.name}>
                        {recordingKind(image.media_type) === 'audio' ?
                          <FileAudio size={16} aria-hidden="true" /> : <FileVideo size={16} aria-hidden="true" />}
                        <span>{image.name}</span>
                        <strong>{recordingLabel(image.media_type)}{image.size ? ' · ' + formatImageSize(image.size) : ''}</strong>
                      </span>
                    </ChatRecording>
                  ) : 'kind' in image ? (
                    <span key={index} className="turn-document" data-testid="turn-document" title={image.name}>
                      <FileText size={16} aria-hidden="true" />
                      <span>{image.name}</span>
                      <strong>{image.kind === 'pdf' ? 'PDF' : image.kind === 'text' ? 'Text' : 'Folder'}</strong>
                    </span>
                  ) : (
                    <ImageThumbnail
                      key={`${index}:${image.name ?? ''}:${image.data.slice(0, 16)}`}
                      image={image}
                    />
                  ))}
                </div>
              </ImageGallery>
            )}
            {history ? (
              <StoredPrompt request={turn.request} history={history} finding={revealPrompts}
                onResize={onPromptResize} selectAll={selectPrompt}>{content}</StoredPrompt>
            ) : content}
          </div>
        </div>
      )}
      <div className="turn-response">
        {steeringPending ? (
          <div className="steer-pending-row" role="status" data-testid="steer-pending">
            <CornerDownRight size={12} strokeWidth={1.8} aria-hidden="true" />
            <span>Applies at the next step…</span>
          </div>
        ) : waiting && sendingImages ? (
          <div className="thinking-row image-sending-row" role="status" data-testid="image-sending">
            <span className="thinking-dots" aria-hidden="true">
              <span />
              <span />
              <span />
            </span>
            <span className="muted">{hasFiles ? 'Sending attachments…' : 'Sending image…'}</span>
          </div>
        ) : waiting ? (
          <div className="thinking-row" role="status" aria-live="off">
            <span className="thinking-dots" aria-hidden="true">
              <span />
              <span />
              <span />
            </span>
            <span className="muted">Waiting for the first token…</span>
          </div>
        ) : (
          <ImageGallery owner={galleryOwner} fallback={composerFallback}>
            {!report && turn.blocks.length === 0 && turn.tools.length === 0 && (
              <p className="muted turn-empty">No response content was recorded for this turn.</p>
            )}
            <div
              className="turn-feed"
              data-quote-role="assistant"
              data-quote-message-id={assistantQuoteMessageId ?? undefined}
            >
              {activity.hidden > 0 && (
                <button type="button" className="turn-activity-toggle" data-quote-ignore="true"
                  aria-expanded={reveal} onClick={() => setReveal(value => !value)}>
                  <ChevronRight size={13} aria-hidden="true" />
                  {reveal ? 'Hide activity' : 'Show hidden activity'} ({activity.hidden})
                </button>
              )}
              {activity.items.map((item, itemIndex) =>
                item.kind === 'block' ? (
                  item.block.kind === 'reasoning' ? (
                    <ReasoningBlock key={item.block.id} text={item.block.text} run={liveRun(item.block)}
                      block={item.block}
                      turn={disclosures && turn.status === 'completed' ? turn : undefined}
                      disclosures={detail.timelineReasoning === 'hidden' ? undefined : disclosures}
                      expanded={detail.timelineReasoning === 'expanded'} />
                  ) : item.block.kind === 'compaction' ? (
                    <details className="compaction-block" key={item.block.id} ref={compactionRef(turn, item.block)}>
                      <summary className="compaction-summary-row">
                        <Minimize2 size={13} className="compaction-icon" aria-hidden="true" />
                        <span className="compaction-label">Context compacted</span>
                        <span className="compaction-hint compaction-hint-closed">
                          View summary
                        </span>
                        <span className="compaction-hint compaction-hint-open">
                          Hide summary
                        </span>
                        <ChevronRight
                          size={13}
                          className="compaction-chevron"
                          aria-hidden="true"
                        />
                      </summary>
                      <div className="compaction-body">
                        <MarkdownView
                          text={item.block.summary}
                          navigation={navigation}
                          sessionLinks={sessionLinks}
                          onOpenSessionLink={onOpenSessionLink}
                        />
                      </div>
                    </details>
                  ) : item.collapsed ? (
                    <details key={item.block.id} className="turn-progress-message">
                      <summary data-quote-ignore="true">Progress message</summary>
                      <StreamingText
                        streaming={false}
                        completeTables={turn.status === 'completed'}
                        math={turn.status === 'completed'}
                        text={item.block.text}
                        sessionLinks={sessionLinks}
                        navigation={navigation}
                        onOpenSessionLink={onOpenSessionLink}
                        mermaid="closed" uiPreviews
                      />
                    </details>
                  ) : (
                    <StreamingText
                      key={item.block.id}
                      streaming={item.block.id === streamingTailId}
                      siblingSource={siblings?.get(item.block)}
                      imageDocument={pictures?.documents.get(item.block)}
                      completeTables={turn.status === 'completed'}
                      math={turn.status === 'completed'}
                      run={liveRun(item.block)}
                      findMessageId={item.block.messageId}
                      text={item.block.text}
                      sessionLinks={sessionLinks}
                      navigation={navigation}
                      onOpenSessionLink={onOpenSessionLink}
                      mermaid="closed" uiPreviews
                    />
                  )
                ) : (
                  <ToolTimeline
                    key={JSON.stringify(['tools', item.tools[0]?.messageId, item.tools[0]?.callId ?? itemIndex])}
                    tools={item.tools}
                    allTools={turn.tools}
                    turn={turn}
                    disclosures={disclosures}
                    activeLaunches={activeLaunches}
                    placement={item.placement}
                    appViews={appViews}
                    navigation={navigation}
                    selectedCallId={selectedCallId}
                    selectedTool={selectedTool}
                    onSelectTool={onSelectTool}
                  />
                ),
              )}
              {pictures?.clips && navigation?.pictures?.clips &&
                <ReplyMedia index={pictures.clips} slot={navigation.pictures.clips} onResize={onPromptResize} />}
              {pictures?.images && <ReplyImages index={pictures.images} />}
            </div>
          </ImageGallery>
        )}

        {turn.notices.length > 0 && activity.notices !== 'hidden' && (
          <div className="turn-notices" aria-label="Turn notices">
            {activity.notices === 'grouped' ? (
              <details className="turn-progress-message">
                <summary>{turn.notices.length === 1 ? '1 notice' : turn.notices.length + ' notices'}</summary>
                {turn.notices.map(renderNotice)}
              </details>
            ) : turn.notices.map(renderNotice)}
          </div>
        )}

        {navigation?.currentTurn && detail.timelineEdits !== 'hidden' && turn.status === 'completed' && turn.request &&
          turn.tools.length > 0 && <TurnChanges turn={turn} navigation={navigation} onSelectTool={onSelectTool}
            onInspectRecorded={onInspectRecorded} onResize={onPromptResize} />}

        {showSources && navigation && turn.status === 'completed' && turn.request && turn.tools.length > 0 && (
          <TurnSources turn={turn} navigation={navigation} />
        )}

        {tokens && (
          <TurnTokens key={turnTokens} report={tokens} detailed={turnTokens === 'detailed'} onResize={onPromptResize} />
        )}

        {canCopy && (
          <div className="turn-actions" data-quote-ignore="true">
            <button
              type="button"
              className={`icon-button turn-copy-button${copyState === 'copied' ? ' is-copied' : ''}${
                copyState === 'failed' ? ' is-failed' : ''
              }`}
              onClick={event => handleCopy(event.currentTarget)}
              aria-label={copyLabel}
              title={copyTitle}
            >
              {copyState === 'copied' ? (
                <Check size={14} aria-hidden="true" />
              ) : copyState === 'failed' ? (
                <X size={14} aria-hidden="true" />
              ) : (
                <Copy size={14} aria-hidden="true" />
              )}
            </button>
            <span className="sr-only" role="status" aria-live="polite">
              {copyState === 'copied'
                ? 'Response copied to clipboard'
                : copyState === 'failed'
                  ? 'Copy failed'
                  : ''}
            </span>
          </div>
        )}
      </div>
    </article>
  );
}

/** Memoized: completed turns keep their identity across streaming deltas. */
export const TurnCard = memo(TurnCardImpl);
TurnCard.displayName = 'TurnCard';
