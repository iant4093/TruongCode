// Focus-trapped permission alertdialog. Stays mounted (and visible) while a
// decision is in flight until the runtime confirms it by receipt or event.
// The host keys this component by request
// id, so a queued follow-up gets a fresh dialog.
//
// T60: besides the three wire decisions (allow / allow_always / deny), the
// modal offers "Accept all in this chat" — it answers the current request
// allow-once and flips the root chat's access mode to `acceptAll`, so later
// `ask` requests in that chat are auto-approved without another modal. Deny
// rules stay absolute in the Rust permission engine.
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Maximize2, MessageSquare, Minimize2, ShieldAlert, ShieldCheck } from 'lucide-react';
import type { PermissionDecision, PermissionRequest } from '../contract';
import {
  type AccessMode, accessModeLabel, isChatHandoff, mcpSkillReview, requiresOneTimeConsent, sessionReview,
} from '../lib/accessMode';
import {
  ACCEPT_ALL_IN_CHAT_HINT,
  PERMISSION_CHOICES,
  choiceForKey,
  classificationRoute,
  isAcceptAllInChatKey,
  isProjectRulePattern,
  permissionActionLabel,
  type PermissionTone,
} from '../lib/permission';
import { replyStatusMessage, type ReplyStatus } from '../lib/pendingReply';
import type { FeedbackOption } from '../lib/permissionFeedback';
import { guardStopKey } from '../lib/sessionStop';
import { getContextMenuRequest } from './ContextMenu';
import { PermissionFeedback, useFeedbackToken } from './PermissionFeedback';
import { Badge, Spinner } from './ui';

function choiceClass(tone: PermissionTone): string {
  switch (tone) {
    case 'primary':
      return 'button button-primary permission-choice tone-primary';
    case 'secondary':
      return 'button permission-choice tone-secondary';
    case 'danger':
      return 'button button-quiet button-danger-quiet permission-choice tone-danger';
  }
}

function actionKey(event: React.KeyboardEvent<HTMLButtonElement>) {
  guardStopKey(event);
  if ((event.key === 'Enter' || event.key === ' ') &&
      (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)) event.preventDefault();
}

function reviewKey(event: React.KeyboardEvent<HTMLElement>) {
  if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
      event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
  if (event.key !== 'Home' && event.key !== 'End') return;
  event.preventDefault();
  event.stopPropagation();
  event.currentTarget.scrollTop = event.key === 'Home' ? 0 : event.currentTarget.scrollHeight;
}

export function PermissionModal({
  request,
  originLabel,
  restoreFocus = true,
  progress,
  onDecide,
  previewRule,
  reviewedDecline,
  onStop,
  stopping = false,
  onceOnly: explicitOnceOnly = false,
  approvalBlocked,
  manualAfterAuto = false,
  feedback,
  accessMode,
  onAcceptAllInChat: acceptAll,
}: {
  request: PermissionRequest;
  /** Display only. The host verifies the request's chat and project again at decision time. */
  originLabel?: string;
  /** The workbench can own a guarded return to a specific panel control. */
  restoreFocus?: boolean;
  progress?: ReplyStatus;
  /** Cancels the exact requesting turn without publishing a decision. */
  onStop?: () => Promise<boolean>;
  stopping?: boolean;
  onceOnly?: boolean;
  /** A live desktop constraint, such as unsent work in the proposed move. */
  approvalBlocked?: string;
  /** An automatic reply failed and the host verified this request is still open. */
  manualAfterAuto?: boolean;
  feedback?: FeedbackOption;
  onDecide: (
    decision: PermissionDecision,
  ) => Promise<{ ok: boolean; message?: string }>;
  /** Main window only. Reads the pattern without sending a decision. */
  previewRule?: () => Promise<string | null>;
  reviewedDecline?: {
    check: () => Promise<boolean>;
    deny: () => Promise<{ ok: boolean; message?: string }>;
    denyStepReads: () => Promise<{ ok: boolean; message?: string }>;
  };
  /** T60: effective access mode of the request's root chat, shown for context. */
  accessMode?: AccessMode;
  /**
   * T60: allow the current request once AND set the root chat's access mode to
   * `acceptAll`. Returns the same result shape as `onDecide`.
   */
  onAcceptAllInChat?: () => Promise<{ ok: boolean; message?: string }>;
}) {
  const handoff = isChatHandoff(request);
  const skill = mcpSkillReview(request);
  const manualReview = handoff || !!skill;
  const mcp = request.action === 'mcp';
  const classification = classificationRoute(request.action, request.target);
  const proposal = request.action === 'edit' && request.description?.startsWith('Proposed file change · ')
    ? request.description.split('\n') : null;
  const reviewFile = proposal !== null;
  const review = skill ?? sessionReview(request);
  const approvalDisabled = !!approvalBlocked || !!review?.missingPreview;
  const onceOnly = explicitOnceOnly || requiresOneTimeConsent(request);
  const onAcceptAllInChat = onceOnly || classification ? undefined : acceptAll;
  const [sending, setSubmitting] = useState(false);
  const submitting = sending || !!progress || stopping;
  const claimed = useRef(false);
  const stopTrigger = useRef<HTMLButtonElement>(null);
  const stopFailed = useRef(false);
  const [awaiting, setAwaiting] = useState(false);
  const stepFailed = useRef(false);
  const [chosen, setChosen] = useState<PermissionDecision | 'accept-all' | 'step-reads' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const token = useFeedbackToken(request, feedback);
  const batch = useFeedbackToken(request, reviewedDecline);
  const [usedBatch, setUsedBatch] = useState<symbol | null>(null);
  const reviewedDeny = batch && batch !== usedBatch && !onceOnly ? reviewedDecline?.deny : undefined;
  const [editing, setEditing] = useState<symbol | null>(null);
  const opening = useRef(false);
  const noteTrigger = useRef<HTMLButtonElement>(null);
  const returnToChoice = useRef(false);
  const composing = useRef(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const allowRef = useRef<HTMLButtonElement>(null);
  const targetRef = useRef<HTMLElement>(null);
  const proposalRef = useRef<HTMLPreElement>(null);
  const [reading, setReading] = useState<PermissionRequest | null>(null);
  const expanded = reviewFile && reading === request && !editing;
  // Moving between review sizes is never a permission decision. Block
  // both surfaces until the new layout and its focus target are in place.
  const resizing = useRef(false);
  const anchor = useRef<{ line: Element; offset: number } | null>(null);
  const ruleTrigger = useRef<HTMLButtonElement>(null);
  const patternRef = useRef<HTMLPreElement>(null);
  const returnKey = useRef<string | null>(null);
  const eligible = !onceOnly && !approvalDisabled && !submitting && !awaiting &&
    !expanded && !editing && token && previewRule;
  const ruleKey = useMemo(() => eligible ? Symbol() : null, [eligible, token]);
  const [rule, setRule] = useState<{ key: symbol | null; pattern?: string | null } | null>(null);
  const previewing = rule !== null;
  const pattern = ruleKey && rule?.key === ruleKey ? rule.pattern : null;

  async function inspectRule() {
    const button = ruleTrigger.current;
    if (!ruleKey || !previewRule || previewing || returnKey.current || opening.current || composing.current || claimed.current ||
        resizing.current || document.hidden || !button?.isConnected || button.disabled ||
        button.closest('[hidden], [inert], [aria-hidden="true"]') || !document.getSelection()?.isCollapsed) return;
    opening.current = true;
    setError(null);
    const visit = { key: ruleKey };
    setRule(visit);
    let value: string | null = null;
    try {
      const response = await previewRule();
      if (isProjectRulePattern(response)) value = response;
    } catch {
      // A host error can include a target. Keep this review read-only.
    }
    if (!destroyed.current) setRule(previous => previous === visit ? { key: ruleKey, pattern: value } : previous);
  }

  function leaveRule(key?: string) {
    if (!previewing || opening.current || composing.current || document.hidden) return;
    opening.current = true;
    returnKey.current = key ?? null;
    setRule(null);
  }

  useLayoutEffect(() => {
    if (!previewing) return;
    const expire = () => setRule(current => current?.key ? { key: null, pattern: null } : current);
    if (rule.key !== ruleKey) expire();
    window.addEventListener('blur', expire);
    return () => window.removeEventListener('blur', expire);
  }, [previewing, rule?.key, ruleKey]);

  useLayoutEffect(() => {
    // A held Escape or P must not commit a choice as focus returns.
    const release = (event: KeyboardEvent) => {
      if (event.key.toLowerCase() === returnKey.current) returnKey.current = null;
    };
    const reset = () => { returnKey.current = null; };
    window.addEventListener('keyup', release, true);
    window.addEventListener('blur', reset);
    return () => {
      window.removeEventListener('keyup', release, true);
      window.removeEventListener('blur', reset);
    };
  }, []);

  // Wrapped commands and paths can grow or shrink with the viewport.
  // Update the tab order without moving focus away from a choice or note.
  useLayoutEffect(() => {
    const target = targetRef.current;
    if (!target) return;
    const measure = () => {
      if (target.scrollHeight > target.clientHeight) target.tabIndex = 0;
      // Removing tabindex from the focused reader moves focus to the page.
      else if (target === document.activeElement) target.tabIndex = -1;
      else target.removeAttribute('tabindex');
    };
    measure();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    observer?.observe(target);
    if (!observer) window.addEventListener('resize', measure);
    return () => {
      observer?.disconnect();
      if (!observer) window.removeEventListener('resize', measure);
    };
  }, [request.id, request.target, previewing]);

  function toggleReview() {
    const body = proposalRef.current;
    if (!body?.isConnected || !reviewFile || resizing.current || document.hidden || previewing ||
        composing.current || editing || opening.current || claimed.current || awaiting || submitting) return;
    const top = body.getBoundingClientRect().top;
    if (body.scrollTop > 0) {
      // Preserve the visible line when changing the wrap width.
      let low = 0;
      let high = body.children.length;
      while (low < high) {
        const middle = (low + high) >>> 1;
        if (body.children[middle].getBoundingClientRect().bottom <= top) low = middle + 1;
        else high = middle;
      }
      const line = body.children.item(low);
      if (line) anchor.current = { line, offset: line.getBoundingClientRect().top - top };
    }
    resizing.current = true;
    setReading(expanded ? null : request);
  }

  useLayoutEffect(() => {
    const body = proposalRef.current;
    const saved = anchor.current;
    anchor.current = null;
    const changed = resizing.current;
    resizing.current = false;
    if (reading && reading !== request) setReading(null);
    if (!changed || !body || (reading && reading !== request)) return;
    if (saved && body.contains(saved.line)) {
      body.scrollTop += saved.line.getBoundingClientRect().top - body.getBoundingClientRect().top - saved.offset;
    }
    body.focus({ preventScroll: true });
    if (panelRef.current) panelRef.current.scrollTop = 0;
  }, [reading, request]);
  const previousFocus = useRef<HTMLElement | null>(null);
  const destroyed = useRef(false);

  function focusableItems(): HTMLElement[] {
    const panel = panelRef.current;
    if (!panel) return [];
    return Array.from(panel.querySelectorAll<HTMLElement>(
      '.permission-target[tabindex="0"], pre[tabindex="0"], textarea:not([disabled]), button:not([disabled])'));
  }

  function back() {
    if (claimed.current || submitting || awaiting || !editing || composing.current) return;
    returnToChoice.current = true;
    setEditing(null);
    setError(null);
  }

  useLayoutEffect(() => {
    const transition = opening.current;
    opening.current = false;
    if (transition && !editing) {
      if (previewing) patternRef.current?.focus();
      else (ruleTrigger.current ?? panelRef.current)?.focus();
    }
    if (editing || !returnToChoice.current) return;
    returnToChoice.current = false;
    (noteTrigger.current ?? panelRef.current?.querySelector<HTMLButtonElement>('[data-decision="deny"]'))?.focus();
  }, [editing, previewing]);

  useLayoutEffect(() => {
    if (editing !== token) composing.current = false;
  }, [editing, token]);

  async function decide(decision: PermissionDecision | 'accept-all' | 'step-reads', note?: string) {
    // Both keyboard and pointer events can arrive before React re-renders.
    if (previewing || returnKey.current || expanded || resizing.current || opening.current || claimed.current || submitting || awaiting ||
        (note === undefined ? !!editing : (!editing || editing !== token || !feedback ||
          composing.current || document.hidden || decision !== 'deny')) ||
        (approvalDisabled && decision !== 'deny' && decision !== 'step-reads') ||
        (decision === 'accept-all' && !onAcceptAllInChat)) return;
    const batchDeny = (decision === 'deny' || decision === 'step-reads') && note === undefined &&
      reviewedDeny && !document.hidden && panelRef.current?.isConnected &&
      !panelRef.current.closest('[inert], [hidden], [aria-hidden="true"]');
    if (decision === 'step-reads' && (!batchDeny || composing.current)) return;
    claimed.current = true;
    setSubmitting(true);
    setChosen(decision);
    setError(null);
    try {
      // A rejected or uncertain write never retries itself. Require a
      // separate user choice and drop this review's expanded scope.
      if (batchDeny) setUsedBatch(batch);
      const result = note !== undefined ? await feedback?.deny(note)
        : decision === 'accept-all' ? await onAcceptAllInChat?.()
        : decision === 'step-reads' ? await reviewedDecline?.denyStepReads()
        : batchDeny && reviewedDeny ? await reviewedDeny() : await onDecide(decision);
      if (destroyed.current) return;
      if (result?.ok) {
        setSubmitting(false);
        setAwaiting(true);
        return;
      }
      setError(result?.message ?? 'The runtime did not accept that decision.');
    } catch {
      if (destroyed.current) return;
      setError('Unexpected error while sending the decision.');
    }
    stepFailed.current = decision === 'step-reads';
    claimed.current = false;
    setSubmitting(false);
    setChosen(null);
  }

  async function stop() {
    if (!onStop || editing || previewing || opening.current || resizing.current || claimed.current || composing.current ||
        submitting || awaiting || document.hidden || !stopTrigger.current?.isConnected ||
        stopTrigger.current.closest('[inert], [hidden], [aria-hidden="true"]')) return;
    claimed.current = true;
    setSubmitting(true);
    setError(null);
    const accepted = await onStop().catch(() => false);
    if (destroyed.current) return;
    claimed.current = false;
    setSubmitting(false);
    if (!accepted) {
      stopFailed.current = true;
      setError('Could not stop the requesting turn.');
    }
  }

  // Review sensitive requests before focusing a choice. Restore focus on dismissal.
  useEffect(() => {
    destroyed.current = false;
    previousFocus.current =
      restoreFocus && document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (targetRef.current?.tabIndex === 0) targetRef.current.focus();
    else (reviewFile ? proposalRef : manualReview ? panelRef : allowRef).current?.focus();
    return () => {
      destroyed.current = true;
      const previous = previousFocus.current;
      if (previous && previous.isConnected) {
        previous.focus();
      }
    };
  }, [request.id, reviewFile, manualReview, restoreFocus]);

  // Keyboard shortcuts + tab trap. Re-armed when the pending state changes so
  // Enter/choices cannot race an in-flight decision.
  useLayoutEffect(() => {
    const handleWindowKeydown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || composing.current || opening.current) return;
      if (event.key === 'Tab' && !event.altKey && !event.ctrlKey && !event.metaKey) {
        // The field menu handles Tab in its own portal. Cycling from a
        // menu item here would put Shift+Tab on Deny and send note.
        const menu = editing && getContextMenuRequest();
        if (menu?.menuId === 'edit-context-menu' && menu.anchor && panelRef.current?.contains(menu.anchor)) return;
        // WebKit can skip buttons entirely on macOS. Move through each
        // visible choice explicitly, including from the review panel itself.
        event.preventDefault();
        const buttons = focusableItems();
        if (buttons.length === 0) {
          panelRef.current?.focus();
          return;
        }
        const active = buttons.findIndex((item) => item === document.activeElement);
        const next = event.shiftKey
          ? (active <= 0 ? buttons.length - 1 : active - 1)
          : (active + 1) % buttons.length;
        buttons[next].focus();
        return;
      }
      const panel = panelRef.current;
      if (!panel?.contains(document.activeElement) ||
          (event.target instanceof Node && !panel.contains(event.target))) return;
      // While writing a note, no key can trigger a permission shortcut.
      // Enter confirms only a focused button, never the text itself.
      if (editing) {
        if (event.key === 'Escape' || event.key === 'Esc') {
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat && !event.shiftKey && !event.ctrlKey && !event.metaKey && !event.altKey) back();
        } else if ((event.key === 'Enter' && (document.activeElement instanceof HTMLTextAreaElement || event.repeat)) ||
                   (event.repeat && event.key === ' ' && document.activeElement instanceof HTMLButtonElement)) {
          event.preventDefault();
          event.stopPropagation();
        }
        return;
      }
      const plain = !event.altKey && !event.metaKey && !event.shiftKey && !event.getModifierState?.('AltGraph');
      const toggleRule = plain && !event.ctrlKey && event.key.toLowerCase() === 'p';
      if (previewing) {
        if (toggleRule || (plain && !event.ctrlKey && (event.key === 'Escape' || event.key === 'Esc'))) {
          event.preventDefault();
          event.stopPropagation();
          if (!event.repeat) leaveRule(event.key.toLowerCase());
        } else if ((event.key === 'Enter' || event.key === ' ') && (event.repeat || !plain || event.ctrlKey)) {
          event.preventDefault();
        }
        return;
      }
      if (toggleRule && ruleKey) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat && !returnKey.current) void inspectRule();
        return;
      }
      if (reviewFile && plain && ((event.ctrlKey && event.key.toLowerCase() === 'f') ||
          (expanded && !event.ctrlKey && (event.key === 'Escape' || event.key === 'Esc')))) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) toggleReview();
        return;
      }
      if (onStop && event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey &&
          !event.getModifierState?.('AltGraph') && event.key.toLowerCase() === 'g') {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) void stop();
        return;
      }
      // Holding Enter to send a message must not activate a newly focused
      // button, including the next request waiting behind this one.
      if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
      if (expanded || resizing.current || event.metaKey || event.ctrlKey || event.altKey || event.repeat) return;
      if (submitting || awaiting) return;
      const choice = choiceForKey(event.key);
      if (choice) {
        event.preventDefault();
        event.stopPropagation();
        if ((onceOnly && choice.decision === 'allow_always') ||
            (manualReview && choice.decision === 'allow')) return;
        void decide(choice.decision);
        return;
      }
      if (onAcceptAllInChat !== undefined && isAcceptAllInChatKey(event.key)) {
        event.preventDefault();
        event.stopPropagation();
        void decide('accept-all');
      }
    };
    window.addEventListener('keydown', handleWindowKeydown, true);
    return () => window.removeEventListener('keydown', handleWindowKeydown, true);
    // `decide` closes over the current
    // submitting/awaiting flags and the host callbacks.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [submitting, awaiting, onDecide, onAcceptAllInChat, batch, reviewedDeny, onStop, onceOnly, manualReview,
    approvalDisabled, editing, token, request, reviewFile, expanded, ruleKey, previewRule, previewing]);

  // Keep focus inside the dialog while every button is disabled awaiting the
  // runtime. Failed handoffs need another explicit decision.
  useEffect(() => {
    if (!(awaiting || submitting)) return;
    const panel = panelRef.current;
    if (panel && !panel.contains(document.activeElement)) panel.focus();
  }, [awaiting, submitting, progress?.phase]);

  useEffect(() => {
    if (error !== null && !editing) {
      if (stepFailed.current) {
        stepFailed.current = false;
        panelRef.current?.querySelector<HTMLButtonElement>('[data-decision="deny"]')?.focus();
      } else if (stopFailed.current) {
        stopFailed.current = false;
        (stopTrigger.current ?? panelRef.current)?.focus();
      } else {
        (reviewFile ? proposalRef : manualReview ? panelRef : allowRef).current?.focus();
      }
    }
  }, [error, reviewFile, manualReview, editing]);

  if (previewing) return (
    <div key="rule" className="modal-backdrop">
      <div ref={panelRef} className="panel confirm-dialog permission-dialog permission-rule"
        role="alertdialog" aria-modal="true" aria-labelledby="permission-title"
        aria-describedby="permission-desc" tabIndex={-1}>
        <div className="permission-head">
          <span className="permission-shield" aria-hidden><ShieldAlert size={18} /></span>
          <div>
            <h3 id="permission-title">Project rule · {permissionActionLabel(request.action)}</h3>
            <p id="permission-desc">
              {originLabel && <><strong>{originLabel}</strong><br /></>}
              Always allow would apply to this action across chats in this project.
            </p>
          </div>
        </div>
        <div id="permission-rule-status" role="status">
          {pattern === undefined ? 'Checking the current rule…' : pattern === null
            ? 'Rule preview unavailable.' : 'Pattern (escaped)'}
        </div>
        <pre className="permission-rule-pattern permission-file-body" ref={patternRef} dir="ltr"
          tabIndex={0} role="region" aria-labelledby="permission-rule-status" onKeyDown={reviewKey}>
          {pattern ?? 'Go back to review the current request.'}
        </pre>
        <button type="button" className="button permission-rule-back" aria-keyshortcuts="Escape P" onKeyDown={guardStopKey}
          onClick={event => {
            if (event.detail < 2 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) leaveRule();
          }}>Back to request <kbd className="keycap" aria-hidden>Esc</kbd></button>
      </div>
    </div>
  );

  return (
    <div className="modal-backdrop">
      <div
        ref={panelRef}
        className={'panel confirm-dialog permission-dialog' +
          (reviewFile ? ' permission-file' : classification ? ' permission-classification' : '') +
          (expanded ? ' permission-reading' : '')}
        role="alertdialog"
        onCompositionStart={() => { composing.current = true; }}
        onCompositionEnd={() => { composing.current = false; }}
        aria-modal="true"
        aria-labelledby="permission-title"
        aria-describedby={(manualReview || mcp || reviewFile) && request.description?.trim() ? 'permission-desc permission-preview' : 'permission-desc'}
        tabIndex={-1}
      >
        <div className="permission-head">
          <span className="permission-shield" aria-hidden="true">
            <ShieldAlert size={18} />
          </span>
          <div>
            <h3 id="permission-title">
              {review?.title ?? (classification ? 'Allow a paid classification?' :
                reviewFile ? 'Review file change' : mcp ? 'Allow this MCP action?' : 'Permission required')}
            </h3>
            <p id="permission-desc">
              {originLabel && <><strong id="permission-origin">{originLabel}</strong><br /></>}
              {manualAfterAuto && 'Automatic approval failed. '}
              {approvalBlocked ?? review?.description ?? (classification ?
                `${classification.provider} will receive the agent’s text or JSON for ${classification.model} and may bill separately.` :
                reviewFile ? 'The proposal shows submitted text before matching and formatting.' :
                mcp ? 'MCP tools can read data or make changes using the server’s permissions.' :
                handoff ? 'Review the destination and action before allowing this handoff.' :
                manualAfterAuto ? 'Review this request and choose how to continue.' :
                'Paused before the action below. Choose how to continue.')}
            </p>
          </div>
        </div>

        <div className="permission-detail">
          <div className="permission-row permission-action">
            <span className="permission-label">Action</span>
            <span className="permission-value">
              <Badge tone="warn">{review?.label ?? (handoff ? 'Chat handoff' : permissionActionLabel(request.action))}</Badge>
            </span>
            {ruleKey && (
              <button type="button" ref={ruleTrigger} className="button button-quiet permission-rule-trigger"
                aria-keyshortcuts="P" onKeyDown={guardStopKey} onClick={event => {
                  if (event.detail < 2 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) void inspectRule();
                }}>Preview rule <kbd className="keycap" aria-hidden>P</kbd></button>
            )}
          </div>
          <div className="permission-row">
            <span className="permission-label">Target<span className="permission-scroll-hint" aria-hidden>Scroll</span></span>
            <code key={request.id} ref={targetRef} className="permission-target mono"
              role="region" aria-label="Permission target" onKeyDown={reviewKey}>{request.target}</code>
          </div>
          {proposal && (
            <div className="permission-file-preview">
              <div className="permission-file-summary" id="permission-preview">{proposal[0]}</div>
              <pre id="permission-file-body" aria-labelledby="permission-preview" ref={proposalRef} tabIndex={0}
                className="permission-file-body diff-view" dir="ltr" role="region"
                onKeyDown={reviewKey}>
                {proposal.length === 1 ? 'Empty file' : proposal.slice(1).map((line, index) => (
                  <span key={index} className={line.startsWith('+ ') ? 'diff-line-add'
                    : line.startsWith('- ') ? 'diff-line-remove'
                    : line.startsWith('@@') ? 'permission-hunk' : undefined}>{line}</span>
                ))}
              </pre>
              {!editing && (
                <button type="button" className="button button-quiet permission-review-size"
                  aria-controls="permission-file-body" aria-expanded={expanded}
                  aria-keyshortcuts={expanded ? 'Control+F Escape' : 'Control+F'}
                  title={expanded ? 'Return to choices (Esc)' : 'Expand file review (Ctrl+F)'}
                  disabled={submitting || awaiting}
                  onClick={event => {
                    if (event.detail > 1 || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
                    toggleReview();
                  }}>
                  {expanded ? <Minimize2 size={14} aria-hidden /> : <Maximize2 size={14} aria-hidden />}
                  {expanded ? 'Back to choices' : 'Expand'}
                  <kbd className="keycap" aria-hidden>{expanded ? 'Esc' : 'Ctrl+F'}</kbd>
                </button>
              )}
            </div>
          )}
          {!proposal && !classification && request.description && (
            <div className="permission-row">
              <span className="permission-label">Details</span>
              <span className="permission-desc" id="permission-preview">{request.description}</span>
            </div>
          )}
          {!onceOnly && !classification && accessMode !== undefined && (
            <div className="permission-row">
              <span className="permission-label">Access</span>
              <span className="permission-value" data-testid="permission-chat-access">
                <Badge tone={accessMode === 'acceptAll' ? 'warn' : 'muted'}>
                  {accessModeLabel(accessMode)}
                </Badge>
              </span>
            </div>
          )}
        </div>

        {editing ? (
          <PermissionFeedback pending={submitting || awaiting} available={editing === token}
            onBack={back} onDeny={value => void decide('deny', value)} />
        ) : <div className="permission-choices" role="group"
          aria-label={expanded ? 'File review actions' : 'Permission decision'}>
          {!expanded && PERMISSION_CHOICES.map((choice) => {
            if (onceOnly && choice.decision === 'allow_always') return null;
            const pendingChoice = chosen === choice.decision && (submitting || awaiting);
            return (
              <Fragment key={choice.decision}>
                {choice.decision === 'deny' && onAcceptAllInChat !== undefined && (
                  <button
                    type="button"
                    className={`button permission-choice tone-secondary permission-choice-all${
                      chosen === 'accept-all' && (submitting || awaiting) ? ' is-chosen' : ''
                    }`}
                    data-decision="accept-all"
                    disabled={submitting || awaiting}
                    onClick={(event) => {
                      if (event.detail > 1) return;
                      void decide('accept-all');
                    }}
                  >
                    <kbd className="keycap choice-key">{ACCEPT_ALL_IN_CHAT_HINT}</kbd>
                    <span className="choice-body">
                      <span className="choice-label">
                        <ShieldCheck size={13} aria-hidden="true" />
                        Accept all in this chat
                      </span>
                      <span className="choice-desc">
                        Allow once and auto-approve eligible actions in the requesting chat. Paid classifications and
                        one-time requests still ask. Deny rules still apply.
                      </span>
                    </span>
                    {chosen === 'accept-all' && (submitting || awaiting) && (
                      <span className="choice-state">{awaiting ? 'Confirming…' : 'Sending…'}</span>
                    )}
                  </button>
                )}
                <button
                  ref={choice.decision === 'allow' ? allowRef : undefined}
                  type="button"
                  className={`${choiceClass(choice.tone)}${pendingChoice ? ' is-chosen' : ''}`}
                  data-decision={choice.decision}
                  disabled={submitting || awaiting || (approvalDisabled && choice.decision === 'allow')}
                  onClick={(event) => {
                    if (event.detail > 1) return;
                    void decide(choice.decision);
                  }}
                >
                  {!(manualReview && choice.decision === 'allow') &&
                    <kbd className="keycap choice-key">{choice.hint}</kbd>}
                  <span className="choice-body">
                    <span className="choice-label">{choice.label}</span>
                    <span className="choice-desc">
                      {choice.decision === 'deny' && reviewedDeny ? 'Also deny any identical checks waiting in this batch.' :
                        skill && choice.decision === 'allow' ? 'Read once. Future requests still ask.' :
                        classification && choice.decision === 'allow_always'
                        ? 'Save approval for future paid classifications with this model in this project.'
                        : choice.description}
                    </span>
                  </span>
                  {pendingChoice && (
                    <span className="choice-state">{awaiting ? 'Confirming…' : 'Sending…'}</span>
                  )}
                </button>
              </Fragment>
            );
          })}
          {((!expanded && (token || reviewedDeny || chosen === 'step-reads')) || onStop) && <div className="permission-actions">
            {!expanded && token && (
              <button ref={noteTrigger} type="button" className="button button-quiet permission-note-trigger"
                disabled={submitting || awaiting}
                onClick={event => {
                  if (event.detail > 1 || resizing.current || claimed.current || submitting || awaiting || document.hidden) return;
                  opening.current = true;
                  setError(null);
                  setEditing(token);
                }}>
                <MessageSquare size={14} aria-hidden /> Deny with note
              </button>
            )}
            {!expanded && (reviewedDeny || chosen === 'step-reads') && (
              <button type="button" className="button button-quiet button-danger-quiet permission-step-reads"
                disabled={submitting || awaiting}
                title="Deny this request and queued file reads and searches in the same step. Later requests still ask."
                onKeyDown={actionKey}
                onClick={event => {
                  if (event.detail < 2 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
                      event.currentTarget.isConnected && !event.currentTarget.closest('[hidden], [inert], [aria-hidden="true"]')) {
                    void decide('step-reads');
                  }
                }}>
                Deny reads in this step
              </button>
            )}
            {onStop && (
              <button type="button" ref={stopTrigger}
                className="button button-quiet button-danger-quiet permission-stop"
                disabled={submitting || awaiting}
                aria-label="Stop the requesting turn" aria-keyshortcuts="Control+G"
                title="Stop the requesting turn without answering this request"
                onKeyDown={actionKey}
                onClick={event => {
                  if (event.detail < 2 && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) void stop();
                }}>
                {stopping ? 'Stopping…' : 'Stop turn'}
                <kbd className="keycap" aria-hidden>Ctrl+G</kbd>
              </button>
            )}
          </div>}
        </div>}

        {awaiting && (
          <p className="permission-awaiting" role="status">
            <Spinner size={13} />
            <span>Decision sent — waiting for the runtime to confirm…</span>
          </p>
        )}

        {progress?.phase === 'sending' && chosen === null && (
          <p className="permission-awaiting" role="status">
            <Spinner size={13} /> Sending your decision…
          </p>
        )}
        {progress && progress.phase !== 'sending' && (
          <p className="permission-awaiting" role="status">
            <span>{replyStatusMessage(progress.phase)}</span>
            <button type="button" className="button button-quiet"
              disabled={progress.phase === 'checking'} onClick={progress.check}>
              Check status
            </button>
          </p>
        )}

        {error && (
          <p className="permission-error error-banner" role="alert">
            {error} Try again or choose another option.
          </p>
        )}

        {!editing && !expanded && <div className="permission-foot">
          {!manualReview && (
            <span>
              <kbd className="keycap">Y</kbd> allow once
            </span>
          )}
          {!onceOnly && (
            <span>
              <kbd className="keycap">A</kbd> always allow
            </span>
          )}
          {onAcceptAllInChat !== undefined && (
            <span>
              <kbd className="keycap">{ACCEPT_ALL_IN_CHAT_HINT}</kbd> accept all in chat
            </span>
          )}
          <span>
            <kbd className="keycap">N</kbd> / <kbd className="keycap">Esc</kbd> deny
          </span>
          <span className="permission-foot-note">
            Focus stays in this dialog until the request resolves.
          </span>
        </div>}
      </div>
    </div>
  );
}
