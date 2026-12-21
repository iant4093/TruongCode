import { useLayoutEffect, useRef } from 'react';
import type { ComponentProps } from 'react';
import { X } from 'lucide-react';
import { useLocalFeature, localFeature } from '../lib/localFeature';
import { getContextMenuRequest } from './ContextMenu';
import { useDialogKeyboard } from '../lib/dialogKeyboard';

// Keep formatting, history and the scan lifecycle off the first chat's path.
const report = localFeature(async (attempt) => {
  const module: typeof import('./WorkspaceStatsReport') = attempt && import.meta.env.PROD
    ? await import(/* @vite-ignore */ '__packaged_panel__/WorkspaceStatsReport?retry=' + attempt)
    : await import('./WorkspaceStatsReport');
  return module.WorkspaceStatsReport;
});

type Props = ComponentProps<typeof import('./WorkspaceStatsReport').WorkspaceStatsReport> & { onClose: () => void };

export function WorkspaceStatsDialog({ onClose, ...props }: Props) {
  const dialog = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const { Component, failed, retry } = useLocalFeature(report);
  useDialogKeyboard(dialog, { blocked: () => getContextMenuRequest() !== null, onCancel: onClose });
  useLayoutEffect(() => { close.current?.focus({ preventScroll: true }); }, []);
  return <div className="modal-backdrop" onMouseDown={(event) => {
    if (event.target === event.currentTarget) onClose();
  }}>
    <div ref={dialog} className="panel confirm-dialog workspace-stats" role="dialog" aria-modal="true"
      aria-labelledby="workspace-stats-heading" tabIndex={-1}
      onKeyDown={(event) => {
        if (event.key !== 'Tab' || event.defaultPrevented) return;
        const controls = Array.from(event.currentTarget.querySelectorAll<HTMLElement>(
          'button:enabled,select:enabled,input:enabled,[tabindex="0"]'));
        const index = controls.findIndex((control) => control === document.activeElement);
        event.preventDefault();
        controls[(index + controls.length + (event.shiftKey ? -1 : 1)) % controls.length]?.focus();
      }}>
      {Component ? <Component {...props} /> : failed ? (
        <div className="workspace-stats-message" role="alert">
          Unable to open the usage panel.
          <button type="button" className="button" onClick={() => { close.current?.focus(); retry(); }}>Retry</button>
        </div>
      ) : <p className="workspace-stats-message" role="status">Opening workspace usage…</p>}
      {/* A final button keeps the scroll region and chart inside the shared modal tab trap. */}
      <header>
        <h3 id="workspace-stats-heading">Workspace usage</h3>
        <button type="button" ref={close} className="icon-button" onClick={onClose} aria-label="Close workspace usage">
          <X size={16} aria-hidden="true" />
        </button>
      </header>
    </div>
  </div>;
}
