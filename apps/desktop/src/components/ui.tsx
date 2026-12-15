// Small shared primitives matching the TruongTemplate Codex Dark theme
// classes used across TruongSync / TruongPaper / TruongPhoto.
import type { FC, ReactNode } from 'react';
import { Loader2 } from 'lucide-react';

export type BadgeTone = 'muted' | 'ok' | 'warn' | 'danger' | 'info';

const TONE_CLASS: Record<BadgeTone, string> = {
  muted: '',
  ok: 'badge-ok',
  warn: 'badge-warn',
  danger: 'badge-danger',
  info: 'badge-info',
};

export const Badge: FC<{
  children: ReactNode;
  tone?: BadgeTone;
  title?: string;
}> = ({ children, tone = 'muted', title }) => (
  <span className={`badge ${TONE_CLASS[tone]}`.trim()} title={title}>
    {children}
  </span>
);

export const ViewHeader: FC<{
  title: string;
  subtitle?: string;
  actions?: ReactNode;
  titleAttr?: string;
  subtitleAttr?: string;
  badge?: ReactNode;
}> = ({ title, subtitle, actions, titleAttr, subtitleAttr, badge }) => (
  <div className="view-header">
    <div className="view-header-copy">
      <div className="view-title-row">
        <h2 title={titleAttr}>{title}</h2>
        {badge}
      </div>
      {subtitle && (
        <div className="view-subtitle" title={subtitleAttr ?? subtitle}>
          {subtitle}
        </div>
      )}
    </div>
    {actions && <div className="view-actions">{actions}</div>}
  </div>
);

export const SectionTitle: FC<{ children: ReactNode }> = ({ children }) => (
  <div className="section-title">{children}</div>
);

export function SegmentedControl<T extends string>({
  label,
  value,
  options,
  disabled = false,
  onChange,
}: {
  label: string;
  value: T;
  options: ReadonlyArray<readonly [T, string]>;
  disabled?: boolean;
  onChange: (next: T) => void;
}) {
  return (
    <div className="segmented-control" role="group" aria-label={label}>
      {options.map(([key, text]) => (
        <button
          key={key}
          type="button"
          className="button"
          disabled={disabled}
          aria-pressed={value === key}
          onClick={() => onChange(key)}
        >
          {text}
        </button>
      ))}
    </div>
  );
}

export const Spinner: FC<{ size?: number; className?: string }> = ({
  size = 14,
  className = '',
}) => <Loader2 size={size} className={`spin ${className}`.trim()} aria-hidden="true" />;

export const EmptyState: FC<{
  icon?: ReactNode;
  title: string;
  description?: string;
  actions?: ReactNode;
  className?: string;
}> = ({ icon, title, description, actions, className = '' }) => (
  <div className={`empty-state ${className}`.trim()}>
    {icon}
    <div className="empty-state-title">{title}</div>
    {description && <div className="empty-state-description">{description}</div>}
    {actions && <div className="empty-actions">{actions}</div>}
  </div>
);
