// Tabbed Settings (T6.3) in an OpenCode-style vertical layout (T8): inside the
// rounded main panel, a quiet left rail holds "← Back to workbench" and the
// vertical General / Permissions / MCP servers / Keyboard shortcuts tabs; the
// right column keeps the Settings heading + version and the existing cards and
// panels. Reachable in loading/setup/ready so updates stay available early.
import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import {
  ArrowLeft,
  FolderOpen,
  KeyRound,
  Keyboard,
  Plug,
  ShieldCheck,
  SlidersHorizontal,
} from 'lucide-react';
import type { PermissionEffect, SettingsOverview } from '../contract';
import type { WorkbenchState } from '../lib/workbench';
import type { UpdateState } from '../lib/update';
import { isUpdateInFlight, versionLabel } from '../lib/update';
import { modeLabel } from '../lib/format';
import { SETTINGS_TABS, type SettingsTabId } from '../lib/settings';
import { modelDisplayLabel, providerLabel } from '../lib/view';
import type { ShellPhase } from './Sidebar';
import {
  McpPanel,
  PermissionsPanel,
  ShortcutsPanel,
} from './SettingsPanels';
import { UpdateSettingsCard } from './UpdateSettingsCard';
import { Badge, SectionTitle } from './ui';

const SETTINGS_TAB_ICONS = {
  general: SlidersHorizontal,
  permissions: ShieldCheck,
  mcp: Plug,
  shortcuts: Keyboard,
} as const;

export function SettingsView({
  appVersion,
  phase,
  board,
  update,
  overview,
  overviewLoading,
  overviewError,
  permissionPending,
  permissionError,
  onCheckUpdates,
  onRequestInstall,
  onCancelInstall,
  onConfirmInstall,
  onOpenWorkspace,
  onOpenSetup,
  onBack,
  onRefreshOverview,
  onSetPermission,
}: {
  appVersion: string | null;
  phase: ShellPhase;
  board: WorkbenchState;
  update: UpdateState;
  overview: SettingsOverview | null;
  overviewLoading: boolean;
  overviewError: string | null;
  permissionPending: string | null;
  permissionError: string | null;
  onCheckUpdates: () => void;
  onRequestInstall: () => void;
  onCancelInstall: () => void;
  onConfirmInstall: () => void;
  onOpenWorkspace: () => void;
  onOpenSetup: () => void;
  onBack: () => void;
  onRefreshOverview: () => void;
  onSetPermission: (action: string, effect: PermissionEffect) => void;
}) {
  const [activeTab, setActiveTab] = useState<SettingsTabId>('general');
  const rootRef = useRef<HTMLDivElement>(null);
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const current = versionLabel(appVersion);
  const inFlight = isUpdateInFlight(update.phase);
  const runtimeTone = phase === 'ready' ? 'ok' : phase === 'setup' ? 'warn' : 'muted';
  const runtimeLabel =
    phase === 'ready' ? 'Connected' : phase === 'setup' ? 'Get started' : 'Starting…';
  const activeModel = board.models.find((model) => model.id === board.modelId) ?? null;
  const activeProvider = activeModel === null ? null : providerLabel(activeModel.provider);
  const modelLabel = board.modelId ? modelDisplayLabel(board.models, board.modelId) : null;
  const canChangeSetup = phase === 'ready' && !board.busy && !inFlight;

  // Switching tabs starts the new panel at the top of the settings scroller;
  // focus stays on the tab (or moves to the newly activated tab for arrows).
  useEffect(() => {
    const scroller = rootRef.current?.closest('.content-viewport');
    if (scroller instanceof HTMLElement) scroller.scrollTop = 0;
  }, [activeTab]);

  function selectTab(next: SettingsTabId) {
    setActiveTab(next);
  }

  function handleTabKeyDown(event: ReactKeyboardEvent<HTMLButtonElement>, index: number) {
    let next = -1;
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      next = (index + 1) % SETTINGS_TABS.length;
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      next = (index - 1 + SETTINGS_TABS.length) % SETTINGS_TABS.length;
    }
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = SETTINGS_TABS.length - 1;
    if (next < 0) return;
    event.preventDefault();
    selectTab(SETTINGS_TABS[next]!.id);
    requestAnimationFrame(() => tabRefs.current[next]?.focus());
  }

  return (
    <div className="settings-view settings-layout" ref={rootRef}>
      <aside className="settings-nav" aria-label="Settings navigation">
        <button
          type="button"
          className="settings-back-link"
          onClick={onBack}
          disabled={inFlight}
          title={
            inFlight
              ? 'An update is installing — the app will relaunch when it finishes'
              : 'Back to the workbench'
          }
        >
          <ArrowLeft size={14} aria-hidden="true" />
          Back to workbench
        </button>
        <div
          className="settings-tabs"
          role="tablist"
          aria-label="Settings sections"
          aria-orientation="vertical"
        >
          {SETTINGS_TABS.map((tab, index) => {
            const selected = tab.id === activeTab;
            const Icon = SETTINGS_TAB_ICONS[tab.id];
            return (
              <button
                key={tab.id}
                ref={(node) => {
                  tabRefs.current[index] = node;
                }}
                type="button"
                role="tab"
                id={`settings-tab-${tab.id}`}
                aria-selected={selected}
                aria-controls={`settings-panel-${tab.id}`}
                tabIndex={selected ? 0 : -1}
                className={`settings-tab${selected ? ' is-active' : ''}`}
                onClick={() => selectTab(tab.id)}
                onKeyDown={(event) => handleTabKeyDown(event, index)}
              >
                <Icon size={15} strokeWidth={1.7} aria-hidden="true" />
                <span>{tab.label}</span>
              </button>
            );
          })}
        </div>
      </aside>

      <div className="settings-main">
        <header className="settings-heading">
          <h2>Settings</h2>
          <p className="settings-subtitle">
            {current ? `TruongCode ${current}` : 'TruongCode desktop'}
          </p>
        </header>

      <div
        className="settings-tab-panel"
        role="tabpanel"
        id={`settings-panel-${activeTab}`}
        aria-labelledby={`settings-tab-${activeTab}`}
        tabIndex={-1}
      >
        {activeTab === 'general' && (
          <>
            <SectionTitle>Updates</SectionTitle>
            <UpdateSettingsCard
              appVersion={appVersion}
              update={update}
              busy={board.busy}
              onCheck={onCheckUpdates}
              onRequestInstall={onRequestInstall}
              onCancelInstall={onCancelInstall}
              onConfirmInstall={onConfirmInstall}
            />

            <SectionTitle>Workspace</SectionTitle>
            <div className="card">
              <div className="card-body stack-md">
                <div className="row-between">
                  <div>
                    <div className="settings-card-title">Current workspace</div>
                    <div className="muted settings-card-description">
                      Sessions, snapshots and agent files stay local to this folder.
                    </div>
                  </div>
                  <button
                    type="button"
                    className="button"
                    onClick={onOpenWorkspace}
                    disabled={inFlight || phase === 'loading'}
                    title={
                      inFlight
                        ? 'An update is installing — the app will relaunch when it finishes'
                        : phase === 'loading'
                          ? 'The runtime is still starting'
                          : 'Open another workspace'
                    }
                  >
                    <FolderOpen size={14} aria-hidden="true" />
                    Open workspace
                  </button>
                </div>
                <div
                  className="workspace-path-box mono"
                  title={board.workspacePath || 'No workspace selected'}
                >
                  {board.workspacePath || 'No workspace selected'}
                </div>
                <div className="row row-wrap settings-meta">
                  <Badge tone={runtimeTone}>{runtimeLabel}</Badge>
                  {phase === 'ready' && <Badge>{modeLabel(board.mode)} mode</Badge>}
                  {board.modelId && (
                    <Badge title={board.modelId}>{modelLabel ?? board.modelId}</Badge>
                  )}
                  {phase === 'ready' && (
                    <Badge>
                      {board.sessions.length}{' '}
                      {board.sessions.length === 1 ? 'session' : 'sessions'}
                    </Badge>
                  )}
                  {phase === 'setup' && (
                    <span className="muted">
                      Connect a provider in the workbench to start a session; updates stay
                      available here.
                    </span>
                  )}
                </div>
              </div>
            </div>

            <SectionTitle>Model &amp; provider</SectionTitle>
            <div className="card">
              <div className="card-body stack-md">
                <div className="row-between">
                  <div>
                    <div className="settings-card-title">Provider, API key and default model</div>
                    <div className="muted settings-card-description">
                      Connect a different provider, rotate your API key, or choose another default
                      model.
                    </div>
                  </div>
                  <button
                    type="button"
                    className="button"
                    onClick={onOpenSetup}
                    disabled={!canChangeSetup}
                    title={
                      phase !== 'ready'
                        ? 'Finish first-run setup before changing the provider'
                        : board.busy
                          ? 'Cancel or finish the active turn before changing setup'
                          : inFlight
                            ? 'An update is installing — the app will relaunch when it finishes'
                            : 'Open guided setup to change provider, API key or default model'
                    }
                  >
                    <KeyRound size={14} aria-hidden="true" />
                    Change setup
                  </button>
                </div>
                <div className="row row-wrap settings-meta">
                  {activeProvider !== null && <Badge>{activeProvider}</Badge>}
                  {modelLabel !== null ? (
                    <Badge title={board.modelId}>{modelLabel}</Badge>
                  ) : (
                    <Badge tone="warn">No model configured</Badge>
                  )}
                  {board.reasoningEffort !== null && (
                    <Badge title="Reasoning variant for the active model">
                      Variant:{' '}
                      {board.reasoningVariants.find(
                        (variant) => variant.id === board.reasoningEffort,
                      )?.label ?? board.reasoningEffort}
                    </Badge>
                  )}
                  {canChangeSetup && (
                    <span className="muted">
                      The same guided flow can switch provider, key, model and workspace at any
                      time.
                    </span>
                  )}
                </div>
              </div>
            </div>
          </>
        )}

        {activeTab === 'permissions' && (
          <PermissionsPanel
            phase={phase}
            busy={board.busy}
            locked={inFlight}
            overview={overview}
            loading={overviewLoading}
            error={overviewError}
            pendingAction={permissionPending}
            actionError={permissionError}
            onRetry={onRefreshOverview}
            onSetPermission={onSetPermission}
          />
        )}

        {activeTab === 'mcp' && (
          <McpPanel
            phase={phase}
            overview={overview}
            loading={overviewLoading}
            error={overviewError}
            onRetry={onRefreshOverview}
          />
        )}

        {activeTab === 'shortcuts' && <ShortcutsPanel />}
        </div>
      </div>
    </div>
  );
}
