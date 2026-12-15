// Focus-trapped permission alertdialog. Stays mounted (and visible) while a
// decision is in flight until the runtime's `permission_resolved` event
// removes the request from the queue. The host keys this component by request
// id, so a queued follow-up gets a fresh dialog.
import { useEffect, useRef, useState } from 'react';
import { ShieldAlert } from 'lucide-react';
import type { PermissionDecision, PermissionRequest } from '../contract';
import {
  PERMISSION_CHOICES,
  choiceForKey,
  permissionActionLabel,
  type PermissionTone,
} from '../lib/permission';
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

export function PermissionModal({
  request,
  onDecide,
}: {
  request: PermissionRequest;
  onDecide: (
    decision: PermissionDecision,
  ) => Promise<{ ok: boolean; message?: string }>;
}) {
  const [submitting, setSubmitting] = useState(false);
  const [awaiting, setAwaiting] = useState(false);
  const [chosen, setChosen] = useState<PermissionDecision | null>(null);
  const [error, setError] = useState<string | null>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const allowRef = useRef<HTMLButtonElement>(null);
  const previousFocus = useRef<HTMLElement | null>(null);
  const destroyed = useRef(false);

  function focusableButtons(): HTMLButtonElement[] {
    const panel = panelRef.current;
    if (!panel) return [];
    return Array.from(panel.querySelectorAll<HTMLButtonElement>('button:not([disabled])'));
  }

  async function decide(decision: PermissionDecision) {
    if (submitting || awaiting) return;
    setSubmitting(true);
    setChosen(decision);
    setError(null);
    try {
      const result = await onDecide(decision);
      if (destroyed.current) return;
      if (result.ok) {
        setSubmitting(false);
        setAwaiting(true);
        return;
      }
      setSubmitting(false);
      setAwaiting(false);
      setChosen(null);
      setError(result.message ?? 'The runtime did not accept that decision.');
    } catch {
      if (destroyed.current) return;
      setSubmitting(false);
      setAwaiting(false);
      setChosen(null);
      setError('Unexpected error while sending the decision.');
    }
  }

  // Capture the previously focused element, focus the primary decision and
  // restore focus when the dialog goes away.
  useEffect(() => {
    destroyed.current = false;
    previousFocus.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    allowRef.current?.focus();
    return () => {
      destroyed.current = true;
      const previous = previousFocus.current;
      if (previous && previous.isConnected) {
        previous.focus();
      }
    };
  }, []);

  // Keyboard shortcuts + tab trap. Re-armed when the pending state changes so
  // Enter/choices cannot race an in-flight decision.
  useEffect(() => {
    const handleWindowKeydown = (event: KeyboardEvent) => {
      if (event.key === 'Tab') {
        const buttons = focusableButtons();
        if (buttons.length === 0) {
          event.preventDefault();
          panelRef.current?.focus();
          return;
        }
        const first = buttons[0] as HTMLButtonElement;
        const last = buttons[buttons.length - 1] as HTMLButtonElement;
        const active = document.activeElement;
        const inside =
          panelRef.current !== null && active instanceof Node && panelRef.current.contains(active);
        if (event.shiftKey) {
          if (!inside || active === first) {
            event.preventDefault();
            last.focus();
          }
        } else if (!inside || active === last) {
          event.preventDefault();
          first.focus();
        }
        return;
      }
      if (event.metaKey || event.ctrlKey || event.altKey || event.repeat) return;
      if (submitting || awaiting) return;
      const choice = choiceForKey(event.key);
      if (!choice) return;
      event.preventDefault();
      event.stopPropagation();
      void decide(choice.decision);
    };
    window.addEventListener('keydown', handleWindowKeydown, true);
    return () => window.removeEventListener('keydown', handleWindowKeydown, true);
    // `decide` closes over the current submitting/awaiting flags.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [submitting, awaiting, onDecide]);

  // Keep focus inside the dialog while every button is disabled awaiting the
  // runtime; land back on Allow once when an error re-enables the choices.
  useEffect(() => {
    if (awaiting && focusableButtons().length === 0) {
      panelRef.current?.focus();
    }
  }, [awaiting]);

  useEffect(() => {
    if (error !== null) {
      allowRef.current?.focus();
    }
  }, [error]);

  return (
    <div className="modal-backdrop">
      <div
        ref={panelRef}
        className="panel confirm-dialog permission-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="permission-title"
        aria-describedby="permission-desc"
        tabIndex={-1}
      >
        <div className="permission-head">
          <span className="permission-shield" aria-hidden="true">
            <ShieldAlert size={18} />
          </span>
          <div>
            <h3 id="permission-title">Permission required</h3>
            <p id="permission-desc">
              TruongCode paused this turn before running the action below. Nothing happens to your
              workspace until you choose.
            </p>
          </div>
        </div>

        <div className="permission-detail">
          <div className="permission-row">
            <span className="permission-label">Action</span>
            <span className="permission-value">
              <Badge tone="warn">{permissionActionLabel(request.action)}</Badge>
            </span>
          </div>
          <div className="permission-row">
            <span className="permission-label">Target</span>
            <code className="permission-target mono">{request.target}</code>
          </div>
          {request.description && (
            <div className="permission-row">
              <span className="permission-label">Details</span>
              <span className="permission-desc">{request.description}</span>
            </div>
          )}
        </div>

        <div className="permission-choices" role="group" aria-label="Permission decision">
          {PERMISSION_CHOICES.map((choice) => {
            const pendingChoice = chosen === choice.decision && (submitting || awaiting);
            return (
              <button
                key={choice.decision}
                ref={choice.decision === 'allow' ? allowRef : undefined}
                type="button"
                className={`${choiceClass(choice.tone)}${pendingChoice ? ' is-chosen' : ''}`}
                data-decision={choice.decision}
                disabled={submitting || awaiting}
                onClick={() => void decide(choice.decision)}
              >
                <kbd className="keycap choice-key">{choice.hint}</kbd>
                <span className="choice-body">
                  <span className="choice-label">{choice.label}</span>
                  <span className="choice-desc">{choice.description}</span>
                </span>
                {pendingChoice && (
                  <span className="choice-state">{awaiting ? 'Confirming…' : 'Sending…'}</span>
                )}
              </button>
            );
          })}
        </div>

        {awaiting && (
          <p className="permission-awaiting" role="status">
            <Spinner size={13} />
            <span>Decision sent — waiting for the runtime to confirm…</span>
          </p>
        )}

        {error && (
          <p className="permission-error error-banner" role="alert">
            {error} Try again or choose another option.
          </p>
        )}

        <div className="permission-foot">
          <span>
            <kbd className="keycap">Y</kbd> allow once
          </span>
          <span>
            <kbd className="keycap">A</kbd> always allow
          </span>
          <span>
            <kbd className="keycap">N</kbd> / <kbd className="keycap">Esc</kbd> deny
          </span>
          <span className="permission-foot-note">
            Focus stays in this dialog until the request resolves.
          </span>
        </div>
      </div>
    </div>
  );
}
