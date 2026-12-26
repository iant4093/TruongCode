import { useLayoutEffect, useRef } from 'react';
import type { McpDiscoveryReview } from '../lib/settings';
import { getContextMenuRequest } from './ContextMenu';
import { Spinner } from './ui';

export function McpSkillsReview({ review, pending, onCancel, onConfirm }: {
  review: McpDiscoveryReview;
  pending: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);
  const { name, enabled, origin } = review;

  useLayoutEffect(() => {
    if (pending) panel.current?.focus();
    else cancel.current?.focus();
  }, [pending]);

  return (
    <div className="modal-backdrop" onMouseDown={(event) => {
      if (event.target !== event.currentTarget) return;
      event.preventDefault();
      if (!pending && !getContextMenuRequest()) onCancel();
    }}>
      <div className="panel confirm-dialog mcp-skills-review" role="alertdialog" ref={panel}
        aria-modal="true" aria-labelledby="mcp-skills-title" aria-describedby="mcp-skills-source mcp-skills-details"
        tabIndex={-1}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.defaultPrevented || getContextMenuRequest()) return;
          if (event.key === 'Tab') {
            event.preventDefault();
            if (pending) panel.current?.focus();
            else if (document.activeElement === cancel.current) confirm.current?.focus();
            else cancel.current?.focus();
          } else if (event.key === 'Escape' && !pending && !event.nativeEvent.isComposing) {
            event.preventDefault();
            onCancel();
          } else if ((event.key === 'Enter' || event.key === ' ') &&
              (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
               event.metaKey || event.ctrlKey || event.altKey || event.shiftKey)) {
            event.preventDefault();
          }
        }}>
        <h3 id="mcp-skills-title">
          {enabled ? 'Discover skills from this server?' : 'Turn off skill discovery?'}
        </h3>
        <p id="mcp-skills-source">
          <strong>{name}</strong><br /><span className="mono">{origin}</span>
        </p>
        <p id="mcp-skills-details">
          {enabled
            ? 'TruongCode will reconnect and request the skill list for all projects. The setting follows this server across sign-ins. Reading instructions or files requires separate approval each time.'
            : 'TruongCode will stop requesting the skill list from this server in all projects. Its tools and sign-in are unchanged.'}
        </p>
        <div className="confirm-actions">
          <button type="button" className="button" ref={cancel} onClick={onCancel} disabled={pending}>
            Cancel
          </button>
          <button type="button" className="button button-primary" ref={confirm} disabled={pending}
            onClick={(event) => {
              if (event.detail < 2 && !getContextMenuRequest()) onConfirm();
            }}>
            {pending && <Spinner size={13} />}
            {enabled ? 'Enable discovery' : 'Turn off discovery'}
          </button>
        </div>
      </div>
    </div>
  );
}
