// Keep optional tools out of the first chat's dependency graph. All modules
// are packaged locally. Loading a panel must never suspend the workbench.
import { memo, useCallback, useLayoutEffect, useRef, useState } from 'react';
import type { ComponentProps } from 'react';
import { panel } from '../lib/deferredPanel';
import { useLocalFeature } from '../lib/localFeature';
import { PanelStatus, TerminalStatus } from './PanelStatus';
import { FileTabsBar } from './FileTabsBar';
import { useFileViewerKeys } from '../lib/fileViewerKeys';
import type { ReviewPanelProps } from './ReviewPanel';
import type { TerminalPanelProps } from './TerminalPanel';
import { terminalContextKey } from '../lib/terminal';

const settings = panel(() => import('./SettingsView'), '__packaged_panel__/SettingsView', 'SettingsView');
const setup = panel(() => import('./SetupView'), '__packaged_panel__/SetupView', 'SetupView');
const readers = panel(() => import('./WorkspaceReaders'), '__packaged_panel__/WorkspaceReaders', 'WorkspaceReaders');
const files = panel(() => import('./FilesPanel'), '__packaged_panel__/FilesPanel', 'FilesPanel');
const inspector = panel(() => import('./Inspector'), '__packaged_panel__/Inspector', 'Inspector');
const terminal = panel(() => import('./TerminalPanel'), '__packaged_panel__/TerminalPanel', 'TerminalPanel');

/** A verified comment jump is consumed in the viewer's first layout.
 * Wait for that viewer, not the temporary loading panel, on a cold open. */
export async function prepareCommentViewer() {
  await readers.load();
}

export function SettingsView(props: ComponentProps<typeof import('./SettingsView').SettingsView>) {
  const { Component, ...loading } = useLocalFeature(settings);
  return Component ? <Component {...props} /> : <PanelStatus name="Settings" {...loading} back={props.onBack} />;
}

export function SetupView(props: ComponentProps<typeof import('./SetupView').SetupView>) {
  const { Component, ...loading } = useLocalFeature(setup);
  return Component ? <Component {...props} /> : <PanelStatus name="setup" {...loading} back={props.onCancel} />;
}

type ViewerProps = ComponentProps<typeof import('./FileViewer').FileViewer>;

function ViewerStatus({ tabs, suspended, onClose, failed, retry }: Pick<ViewerProps, 'tabs' | 'suspended' | 'onClose'> & {
  failed: boolean;
  retry: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  useFileViewerKeys({ panel, tabs, suspended, onClose });
  useLayoutEffect(() => {
    if (suspended) return;
    const target = failed ? '.deferred-panel-status button' : '.file-tabs [aria-selected=true]';
    (panel.current?.querySelector<HTMLElement>(target) ?? panel.current)?.focus({ preventScroll: true });
  }, [suspended, failed]);
  return <div className="file-viewer-layer" role="presentation" inert={suspended}>
    <div ref={panel} className="file-viewer-panel has-tabs" role="dialog"
      aria-modal="true" aria-label="File viewer" tabIndex={-1}>
      {tabs && <FileTabsBar {...tabs} />}
      <div className="file-viewer-body">
        <PanelStatus name="the file viewer" failed={failed} retry={retry} back={onClose} />
      </div>
    </div>
  </div>;
}

export function FileViewer(props: ViewerProps) {
  // App owns file reads, request cancellation, tabs and the document key.
  // Loading the reader never delays a read or starts a second one on retry.
  const [initialWatchSeq] = useState(props.watchEvent?.seq ?? 0);
  const { Component: Readers, ...loading } = useLocalFeature(readers);
  return Readers ? <Readers.FileViewer {...props} initialWatchSeq={initialWatchSeq} />
    : <ViewerStatus tabs={props.tabs} suspended={props.suspended} onClose={props.onClose} {...loading} />;
}

type FilesProps = ComponentProps<typeof import('./FilesPanel').FilesPanel>;

// Reuse the viewer entry without loading the tree or starting another read.
export function SourceSnapshot(props: import('./SourceSnapshot').SnapshotProps) {
  const { Component: Readers, ...loading } = useLocalFeature(readers);
  return Readers ? <Readers.SourceSnapshot {...props} /> :
    <section className="dock-panel" id="dock-panel-files" role="tabpanel" aria-labelledby="dock-tab-files"
      data-dock-panel="files"><PanelStatus name="the source snapshot" {...loading} back={props.showTree} /></section>;
}

// Even a hidden tree can contain thousands of rows. A composer or transcript
// update should neither rebuild those rows nor detach every tree item ref.
export const FilesPanel = memo(function FilesPanel(props: FilesProps) {
  const { Component, ...loading } = useLocalFeature(files, props.open);
  if (Component) return <Component {...props} />;
  return <section className="dock-panel files-panel" id="dock-panel-files" role="tabpanel"
    aria-labelledby="dock-tab-files" hidden={!props.open} inert={!props.open} data-dock-panel="files">
    {props.open && <PanelStatus name="Files" {...loading} back={props.onClose} />}
  </section>;
});

export function Inspector(props: ComponentProps<typeof import('./Inspector').Inspector>) {
  const { Component, ...loading } = useLocalFeature(inspector, props.open);
  // Keep Escape in the dock while loading, including during a running turn.
  const pending = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    if (props.open && pending.current) props.revealPlan?.(pending.current);
  }, [props.open, props.revealPlan]);
  if (Component) return <Component {...props} />;
  return <section ref={pending} tabIndex={-1} className="dock-panel inspector-panel"
    id="dock-panel-inspector" role={props.below ? 'region' : 'tabpanel'}
    aria-labelledby="dock-tab-inspector" hidden={!props.open} inert={!props.open} data-dock-panel="inspector">
    {props.open && <PanelStatus name="Inspector" {...loading} />}
  </section>;
}

export function ReviewPanel(props: ReviewPanelProps) {
  const { Component: Readers, ...loading } = useLocalFeature(readers, props.open);
  if (Readers) return <Readers.ReviewPanel {...props} />;
  return props.open ? <PanelStatus name="Review" {...loading} back={props.onClose} /> : null;
}

export function TerminalPanel({ blocked, ...props }: TerminalPanelProps & { blocked: boolean }) {
  // After first use the live panel must remain mounted so tabs, buffers,
  // terminal listeners and workspace cleanup keep working as before.
  const [attached, setAttached] = useState(false);
  const connected = useCallback(() => setAttached(true), []);
  const [opening, setOpening] = useState<string | null>(null);
  const owner = terminalContextKey(props.workspacePath, props.chat);
  const stale = !attached && opening !== null && opening !== owner;
  const requested = props.open && props.visible && !blocked && !stale && !!props.workspacePath.trim();
  const { Component, ...loading } = useLocalFeature(terminal, requested);
  const { open, onClosePanel } = props;
  useLayoutEffect(() => {
    if (attached) return;
    if (!open) setOpening(null);
    else if (stale) onClosePanel();
    else if (opening === null) setOpening(owner);
  }, [attached, open, stale, opening, owner, onClosePanel]);
  if (Component && (attached || requested)) return <Component {...props} onConnected={connected} />;
  return requested ? <TerminalStatus {...loading} onClose={onClosePanel} /> : null;
}
