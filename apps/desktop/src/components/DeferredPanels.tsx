// Keep optional tools out of the first chat's dependency graph. All modules
// are packaged locally. Loading a panel must never suspend the workbench.
import { useCallback, useLayoutEffect, useState } from 'react';
import type { ComponentProps } from 'react';
import { localFeature, useLocalFeature } from '../lib/localFeature';
import { PanelStatus, TerminalStatus } from './PanelStatus';
import type { ReviewPanelProps } from './ReviewPanel';
import type { TerminalPanelProps } from './TerminalPanel';

function panel<T, K extends keyof T>(load: () => Promise<T>, url: string, key: K) {
  return localFeature(async (attempt) => {
    // Both webviews cache module load errors for the lifetime of a document.
    // A new query gets a fresh module record for the same bundled asset on
    // explicit retry, without reloading the workbench or reading error URLs.
    const module: T = attempt && import.meta.env.PROD
      ? await import(/* @vite-ignore */ url + '?retry=' + attempt)
      : await load();
    return module[key];
  });
}

const settings = panel(() => import('./SettingsView'), '__packaged_panel__/SettingsView', 'SettingsView');
const setup = panel(() => import('./SetupView'), '__packaged_panel__/SetupView', 'SetupView');
const review = panel(() => import('./ReviewPanel'), '__packaged_panel__/ReviewPanel', 'ReviewPanel');
const terminal = panel(() => import('./TerminalPanel'), '__packaged_panel__/TerminalPanel', 'TerminalPanel');

export function SettingsView(props: ComponentProps<typeof import('./SettingsView').SettingsView>) {
  const { Component, ...loading } = useLocalFeature(settings);
  return Component ? <Component {...props} /> : <PanelStatus name="Settings" {...loading} back={props.onBack} />;
}

export function SetupView(props: ComponentProps<typeof import('./SetupView').SetupView>) {
  const { Component, ...loading } = useLocalFeature(setup);
  return Component ? <Component {...props} /> : <PanelStatus name="setup" {...loading} back={props.onCancel} />;
}

export function ReviewPanel(props: ReviewPanelProps) {
  const { Component, ...loading } = useLocalFeature(review, props.open);
  if (Component) return <Component {...props} />;
  return props.open ? <PanelStatus name="Review" {...loading} back={props.onClose} /> : null;
}

export function TerminalPanel({ blocked, ...props }: TerminalPanelProps & { blocked: boolean }) {
  // After first use the live panel must remain mounted so tabs, buffers,
  // terminal listeners and workspace cleanup keep working as before.
  const [attached, setAttached] = useState(false);
  const connected = useCallback(() => setAttached(true), []);
  const [opening, setOpening] = useState<string | null>(null);
  const stale = !attached && opening !== null && opening !== props.workspacePath;
  const requested = props.open && props.visible && !blocked && !stale && !!props.workspacePath.trim();
  const { Component, ...loading } = useLocalFeature(terminal, requested);
  const { open, workspacePath, onClosePanel } = props;
  useLayoutEffect(() => {
    if (attached) return;
    if (!open) setOpening(null);
    else if (stale) onClosePanel();
    else if (opening === null) setOpening(workspacePath);
  }, [attached, open, stale, opening, workspacePath, onClosePanel]);
  if (Component && (attached || requested)) return <Component {...props} onConnected={connected} />;
  return requested ? <TerminalStatus {...loading} onClose={onClosePanel} /> : null;
}
