// Inline notices built on the template banner classes. Used for runtime
// alerts, ledger notices, per-turn stop notices and workspace warnings.
import { AlertTriangle, CheckCircle2, CircleAlert, Info, X } from 'lucide-react';
import type { NoticeKind } from '../lib/ledger';

export function bannerClass(kind: NoticeKind): string {
  switch (kind) {
    case 'error':
      return 'error-banner';
    case 'warning':
      return 'warn-banner';
    case 'success':
      return 'ok-banner';
    case 'info':
      return 'info-banner';
  }
}

function NoticeIcon({ kind }: { kind: NoticeKind }) {
  switch (kind) {
    case 'error':
      return <CircleAlert size={15} aria-hidden="true" />;
    case 'warning':
      return <AlertTriangle size={15} aria-hidden="true" />;
    case 'success':
      return <CheckCircle2 size={15} aria-hidden="true" />;
    case 'info':
      return <Info size={15} aria-hidden="true" />;
  }
}

export function NoticeBanner({
  kind,
  text,
  onDismiss,
  className = '',
  dismissLabel = 'Dismiss notice',
}: {
  kind: NoticeKind;
  text: string;
  onDismiss?: () => void;
  className?: string;
  dismissLabel?: string;
}) {
  return (
    <div
      className={`${bannerClass(kind)} notice-banner ${className}`.trim()}
      role={kind === 'error' ? 'alert' : 'status'}
    >
      <span className="notice-icon">
        <NoticeIcon kind={kind} />
      </span>
      <span className="notice-text">{text}</span>
      {onDismiss && (
        <button
          type="button"
          className="icon-button notice-dismiss"
          aria-label={dismissLabel}
          onClick={onDismiss}
        >
          <X size={14} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}
