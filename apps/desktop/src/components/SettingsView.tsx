// Settings (T6.3 + T8 vertical rail + T9 OpenCode-order pages). Inside the
// rounded main panel a quiet left rail holds "← Back to workbench" and the
// ordered OpenCode-style tabs — Preferences, Timeline, Appearance, Shortcuts, Providers,
// Models, Projects, About, then our advanced Permissions and MCP servers pages
// — with vertical tablist/panel accessibility and roving focus. The right
// column keeps the Settings heading + version. All controls are real: UI
// preferences, model visibility, projects, providers, links and updates.
// T18: the active tab is controlled by App so the model picker's Manage models
// / Connect provider footer actions can deep-link to Models / Providers.
import { resolveSetupDestination, type ProviderAction, type SetupDestination } from '../lib/onboarding';
import type { ProjectNames } from '../lib/projectNames';
import { useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState } from 'react';
import { SettingsSearch } from './SettingsSearch';
import type { SettingHit } from '../lib/settingsSearch';
import type { KeptDraftControls } from './KeptDrafts';
import type { GoogleDecisionControls, LocalFeatureControls } from '../lib/localFeatures';
import type { LanguageServerControls } from '../lib/languageServers';
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import {
  ArrowLeft,
  AppWindow,
  Bell,
  Bot,
  Boxes,
  Command,
  Folder,
  GitBranch,
  Info,
  Keyboard,
  KeyRound,
  MessagesSquare,
  Palette,
  Plug,
  RadioTower,
  Server,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
} from 'lucide-react';
import type {
  CustomAgentInput,
  CustomAgentScope,
  CustomCommandInput,
  CustomCommandScope,
  CustomSkillInput,
  CustomSkillScope,
  HomeOverview,
  McpServerInput,
  PermissionEffect,
  SettingsOverview,
  SetupInfo,
  WebsearchProviderId,
  WorktreeList,
  WorktreeSettings,
} from '../contract';
import type { WorktreeStartupReport } from '../lib/worktrees';
import type { ProviderModelControl } from '../lib/providerModels';
import type { DefaultAgentControl, McpDiscoveryReview, ProviderProfileControl } from '../lib/settings';
import type { WorkbenchState } from '../lib/workbench';
import { isUpdateInFlight, versionLabel } from '../lib/update';
import type { UpdateState } from '../lib/update';
import type { RemoteStatus } from '../contract';
import { projectModelOverrides, providerModelLinks, SETTINGS_TABS, type ModelGroupReview, type SettingsTabId } from '../lib/settings';
import { ServerPanel } from './ServerPanel';
import type { SaveShortcuts, UiPreferences } from '../lib/preferences';
import type { EditorPreference } from '../lib/editorPreference';
import type { EffectiveKeymap } from '../lib/keymap';
import type { ContextMenuPoint } from '../lib/contextMenu';
import type { ShellPhase } from './Sidebar';
import { CommandsPanel } from './CommandsPanel';
import { CompactionCard, type CompactionControls } from './CompactionCard';
import { OpenCodeSettings, type OpenCodeSettingsControls } from './OpenCodeSettings';
import { AgentsPanel } from './AgentsPanel';
import { SkillsPanel } from './SkillsPanel';
import type { CompatibleSkillControls } from '../lib/skills';
import type { ProjectApprovalControls } from '../lib/projectApprovals';
import { McpPanel, PermissionsPanel, ShortcutsPanel } from './SettingsPanels';
import { WorktreesPanel, type WorktreesPanelProps } from './WorktreesPanel';
import { SecretsPanel } from './SecretsPanel';
import {
  AboutPanel,
  AppearancePanel,
  ModelsPanel,
  NotificationsPanel,
  PreferencesPanel,
  ProjectsPanel,
  ProvidersPanel,
  TimelinePanel,
} from './SettingsPages';
import { Spinner } from './ui';

const SETTINGS_TAB_ICONS = {
  preferences: SlidersHorizontal,
  timeline: MessagesSquare,
  appearance: Palette,
  notifications: Bell,
  shortcuts: Keyboard,
  providers: Plug,
  models: Boxes,
  commands: Command,
  agents: Bot,
  skills: Sparkles,
  projects: Folder,
  worktrees: GitBranch,
  about: Info,
  server: RadioTower,
  permissions: ShieldCheck,
  mcp: Server,
  secrets: KeyRound,
} as const;

interface ProviderVisit {
  tab: 'models' | 'providers';
  workspace: string;
  provider: string;
  ids: readonly string[];
  hiddenModel?: string;
  search: string;
  focus: boolean;
}

export function SettingsView({
  pickerKeymap,
  appVersion,
  phase,
  activeTab,
  reveal,
  onSelectTab,
  board,
  update,
  overview,
  overviewWorkspace,
  overviewLoading,
  overviewError,
  permissionLocked,
  requirePermissionRevision,
  projectApprovals,
  permissionPending,
  permissionError,
  compaction,
  openCode,
  titleModelPending,
  titleModelError,
  autoResumePending,
  formatPending,
  onSetFormatOnEdit,
  artifactsPending,
  artifactsError,
  decisionsPending,
  openaiDecisionsCurrent,
  decisionsError,
  onSetOpenaiDecisions,
  googleDecisions,
  localFeatures,
  languageServers,
  sessionControlPending,
  sessionControlError,
  onSetSessionControl,
  keptDrafts,
  onSetLocalArtifacts,
  autoResumeError,
  websearchProviderPending,
  websearchProviderError,
  subagentModelPending,
  subagentModelError,
  generalModelPending,
  generalModelError,
  preferences,
  sidebarShortcut,
  externalEditor,
  onChangePreferences,
  onSaveShortcuts,
  notificationsPermission,
  onRequestNotificationPermission,
  onToggleModelVisibility,
  onShowAllModels,
  onSetProviderVisibility,
  onSetTitleModel,
  onSetAutoResume,
  onSetWebsearchProvider,
  onSetSubagentModel,
  onSetGeneralModel,
  onSaveCustomCommand,
  onDeleteCustomCommand,
  onSaveCustomAgent,
  defaultAgent,
  profiles,
  publicModels,
  switchingProfile,
  onDeleteCustomAgent,
  compatibleSkills,
  onSaveCustomSkill,
  onDeleteCustomSkill,
  setupInfo,
  setupBlocked = false,
  setupReturn,
  setupLoading,
  setupError,
  onRefreshSetup,
  homeOverview,
  homeProjectsLoading,
  homeProjectsError,
  onRefreshProjects,
  onOpenProject,
  onProjectMenu,
  projectNames,
  onAddProject,
  addingProject,
  projectError,
  onCheckUpdates,
  onInspectDiagnostics,
  onRequestInstall,
  onCancelInstall,
  onConfirmInstall,
  onOpenWorkspace,
  onOpenSetup,
  onBack,
  onPopOut,
  popOutBlocked,
  onRefreshOverview,
  onSetPermission,
  onAddPermissionRule,
  onRemovePermissionRule,
  onUpsertMcpServer,
  onDeleteMcpServer,
  onSetMcpServerEnabled,
  onSetMcpServerSkills,
  onApplyOpencodeMcpImport,
  onStartMcpOAuth,
  onSignOutMcp,
  onRetryMcpAuth,
  remoteStatus,
  remoteLoading,
  remoteError,
  remoteBusy,
  onRefreshRemote,
  onStartRemote,
  onRemoteScreen,
  onStopRemote,
  onRegenerateRemotePin,
  onRemoteTailscaleEnable,
  onRemoteTailscaleDisable,
  worktrees,
  checkoutPreference,
  worktreesLoading,
  worktreesError,
  worktreeBusy,
  worktreeCreateError,
  worktreeActionError,
  worktreeConfirmPath,
  worktreeSwitchLocked,
  worktreeMutateLocked,
  worktreeSettings,
  worktreeSettingsLoading,
  worktreeSettingsError,
  worktreeSettingsSaving,
  worktreeSettingsSaveError,
  worktreeStartupReport,
  onRefreshWorktrees,
  onOpenWorktree,
  onCreateWorktree,
  onRequestRemoveWorktree,
  onCancelRemoveWorktree,
  onConfirmRemoveWorktree,
  onSaveWorktreeStartup,
  onDismissWorktreeStartupReport,
}: {
  appVersion: string | null;
  phase: ShellPhase;
  /** Selected Settings tab (App-owned; picker footer deep links to models/providers). */
  activeTab: SettingsTabId;
  reveal?: SettingHit;
  onSelectTab: (tab: SettingsTabId) => void;
  board: WorkbenchState;
  pickerKeymap?: EffectiveKeymap;
  update: UpdateState;
  overview: SettingsOverview | null;
  overviewWorkspace?: string | null;
  overviewLoading: boolean;
  overviewError: string | null;
  permissionLocked?: boolean;
  requirePermissionRevision?: boolean;
  projectApprovals?: ProjectApprovalControls;
  permissionPending: string | null;
  permissionError: string | null;
  compaction?: CompactionControls;
  openCode?: OpenCodeSettingsControls;
  titleModelPending: boolean;
  titleModelError: string | null;
  autoResumePending: boolean;
  formatPending?: boolean;
  onSetFormatOnEdit?: (enabled: boolean) => void;
  artifactsPending?: boolean;
  artifactsError?: string | null;
  decisionsPending?: boolean;
  openaiDecisionsCurrent?: boolean;
  decisionsError?: string | null;
  onSetOpenaiDecisions?: (enabled: boolean) => void;
  googleDecisions?: GoogleDecisionControls;
  languageServers?: LanguageServerControls;
  localFeatures?: Omit<LocalFeatureControls, 'overview'>;
  sessionControlPending?: boolean;
  sessionControlError?: string | null;
  onSetSessionControl?: (enabled: boolean) => void;
  keptDrafts?: KeptDraftControls;
  onSetLocalArtifacts?: (enabled: boolean) => void;
  autoResumeError: string | null;
  websearchProviderPending: boolean;
  websearchProviderError: string | null;
  subagentModelPending: boolean;
  subagentModelError: string | null;
  generalModelPending: boolean;
  generalModelError: string | null;
  preferences: UiPreferences;
  externalEditor?: EditorPreference;
  /** T50: effective toggle-sidebar hint (`''` when unbound). */
  sidebarShortcut?: string;
  onChangePreferences: (patch: Partial<UiPreferences>) => void;
  onSaveShortcuts: SaveShortcuts;
  notificationsPermission: 'unknown' | 'granted' | 'denied' | 'unsupported';
  onRequestNotificationPermission: () => void;
  onToggleModelVisibility: (modelId: string, providerId: string, visible: boolean) => void;
  onShowAllModels: () => void;
  onSetProviderVisibility: (providerId: string, visible: boolean, review: ModelGroupReview) => void;
  onSetTitleModel: (model: string | null) => void;
  onSetAutoResume: (enabled: boolean) => void;
  onSetWebsearchProvider: (provider: WebsearchProviderId) => void;
  onSetSubagentModel: (model: string | null) => void;
  onSetGeneralModel: (model: string | null) => void;
  /** T79: save (create/edit) one custom command; resolves with the host error or null. */
  onSaveCustomCommand: (input: CustomCommandInput) => Promise<string | null>;
  /** T79: delete one project/global custom command; resolves with the host error or null. */
  onDeleteCustomCommand: (
    name: string,
    scope: CustomCommandScope,
  ) => Promise<string | null>;
  /** T82: save (create/edit) one custom agent; resolves with the host error or null. */
  onSaveCustomAgent: (input: CustomAgentInput) => Promise<string | null>;
  defaultAgent?: DefaultAgentControl;
  profiles?: ProviderProfileControl;
  publicModels?: ProviderModelControl;
  switchingProfile?: boolean;
  /** T82: delete one project/global custom agent; resolves with the host error or null. */
  onDeleteCustomAgent: (name: string, scope: CustomAgentScope) => Promise<string | null>;
  compatibleSkills?: CompatibleSkillControls;
  /** T86: save (create/edit) one custom skill; resolves with the host error or null. */
  onSaveCustomSkill: (input: CustomSkillInput) => Promise<string | null>;
  /** T86: delete one project/global custom skill; resolves with the host error or null. */
  onDeleteCustomSkill: (id: string, scope: CustomSkillScope) => Promise<string | null>;
  setupInfo: SetupInfo | null;
  setupBlocked?: boolean;
  setupReturn?: { target: SetupDestination; interrupted: boolean };
  setupLoading: boolean;
  setupError: string | null;
  onRefreshSetup: () => void;
  homeOverview: HomeOverview | null;
  homeProjectsLoading: boolean;
  homeProjectsError: string | null;
  onRefreshProjects: () => void;
  onOpenProject: (path: string) => void;
  /** T27: right-click a Settings → Projects row for Open project + Copy path. */
  projectNames?: ProjectNames;
  onProjectMenu?: (
    project: { name: string; path: string },
    anchor: HTMLElement,
    point: ContextMenuPoint,
  ) => void;
  onAddProject: () => void;
  addingProject: boolean;
  projectError: string | null;
  onCheckUpdates: () => void;
  onInspectDiagnostics: (anchor: HTMLElement) => void;
  onRequestInstall: () => void;
  onCancelInstall: () => void;
  onConfirmInstall: (acknowledged: boolean) => void;
  onOpenWorkspace: () => void;
  onOpenSetup: (action?: ProviderAction, search?: string) => void;
  onBack: () => void;
  onPopOut?: () => void;
  popOutBlocked?: boolean;
  onRefreshOverview: () => void;
  onSetPermission: (action: string, effect: PermissionEffect, replaceRevision?: string) => void;
  onAddPermissionRule: (
    action: string,
    pattern: string,
    effect: PermissionEffect,
  ) => Promise<boolean>;
  onRemovePermissionRule: (
    action: string,
    pattern: string,
    effect: PermissionEffect,
  ) => Promise<boolean>;
  onUpsertMcpServer: (input: McpServerInput) => Promise<string | null>;
  onDeleteMcpServer: (name: string) => Promise<string | null>;
  onSetMcpServerEnabled: (name: string, enabled: boolean) => Promise<string | null>;
  onSetMcpServerSkills?: (review: McpDiscoveryReview) => Promise<boolean>;
  onApplyOpencodeMcpImport: (reviewId: string, names: string[]) => Promise<string | null>;
  /** T67: MCP OAuth sign-in / sign-out / retry actions; each resolves with the host error or null. */
  onStartMcpOAuth: (server: string) => Promise<string | null>;
  onSignOutMcp: (server: string) => Promise<string | null>;
  onRetryMcpAuth: (server: string) => Promise<string | null>;
  remoteStatus: RemoteStatus | null;
  remoteLoading: boolean;
  remoteError: string | null;
  remoteBusy: boolean;
  onRefreshRemote: () => void;
  onStartRemote: (port: number) => void;
  onRemoteScreen: (revision: string, enable: boolean) => void;
  onStopRemote: () => void;
  onRegenerateRemotePin: () => void;
  onRemoteTailscaleEnable: () => void;
  onRemoteTailscaleDisable: () => void;
  /** T37 worktrees: inventory, load/action state and handlers for the page. */
  worktrees: WorktreeList | null;
  checkoutPreference?: WorktreesPanelProps['checkoutPreference'];
  worktreesLoading: boolean;
  worktreesError: string | null;
  worktreeBusy: string | null;
  worktreeCreateError: string | null;
  worktreeActionError: string | null;
  worktreeConfirmPath: string | null;
  worktreeSwitchLocked: boolean;
  worktreeMutateLocked: boolean;
  onRefreshWorktrees: () => void;
  onOpenWorktree: (path: string) => void;
  onCreateWorktree: (name: string, base: string) => Promise<boolean>;
  onRequestRemoveWorktree: (path: string) => void;
  onCancelRemoveWorktree: () => void;
  onConfirmRemoveWorktree: (path: string) => void;
  /** T48: project-level worktree settings (startup script) + last run report. */
  worktreeSettings: WorktreeSettings | null;
  worktreeSettingsLoading: boolean;
  worktreeSettingsError: string | null;
  worktreeSettingsSaving: boolean;
  worktreeSettingsSaveError: string | null;
  worktreeStartupReport: WorktreeStartupReport | null;
  onSaveWorktreeStartup: (script: string) => Promise<boolean>;
  onDismissWorktreeStartupReport: () => void;
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);
  // Use the actual pane width after the project rail and UI zoom. Keep
  // the same tab nodes mounted so a resize cannot drop keyboard focus.
  const [compact, setCompact] = useState(false);
  useLayoutEffect(() => {
    const view = rootRef.current;
    if (!view) return;
    const measure = () => setCompact(view.clientWidth > 0 && view.clientWidth < 560);
    measure();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(measure);
    observer?.observe(view);
    window.addEventListener('resize', measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, []);

  useLayoutEffect(() => {
    if (!compact) return;
    const selected = tabRefs.current[SETTINGS_TABS.findIndex((tab) => tab.id === activeTab)];
    const rail = selected?.parentElement;
    if (!selected || !rail) return;
    // Only scroll the tablist. A Settings search may already have revealed
    // a field much farther down the page.
    const revealTab = () => {
      if (selected.offsetLeft < rail.scrollLeft) rail.scrollLeft = selected.offsetLeft - 4;
      const right = selected.offsetLeft + selected.offsetWidth + 4;
      if (right > rail.scrollLeft + rail.clientWidth) rail.scrollLeft = right - rail.clientWidth;
    };
    revealTab();
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(revealTab);
    observer?.observe(rail);
    return () => observer?.disconnect();
  }, [activeTab, compact]);

  const current = versionLabel(appVersion);
  const inFlight = isUpdateInFlight(update.phase);
  const canChangeSetup = phase === 'ready' && !board.busy && !inFlight && !setupBlocked;

  const [visit, setVisit] = useState<ProviderVisit>();
  const focusedVisit = useRef<ProviderVisit | undefined>(undefined);
  const sourcePanel = useRef<Element | null>(null);
  const providerPage = activeTab === 'providers' || !!visit;
  const links = useMemo(
    () => providerModelLinks(providerPage ? setupInfo : null, board.workspacePath, board.models),
    [providerPage, setupInfo, board.workspacePath, board.models],
  );
  const ids = visit && links.get(visit.provider);
  const destination = visit && visit.tab === activeTab && visit.workspace === board.workspacePath &&
    ids && ids.length === visit.ids.length && ids.every((id, i) => id === visit.ids[i]) ? visit : undefined;
  const canVisit = canChangeSetup && !setupLoading && !setupError;

  function followVisit(next: ProviderVisit) {
    // A WebKit pointer click can focus the tab panel instead of its button.
    // React keeps that panel mounted when the content changes.
    const panel = rootRef.current?.querySelector('.settings-tab-panel');
    sourcePanel.current = panel === document.activeElement ? panel : null;
    setVisit(next);
    onSelectTab(next.tab);
  }

  function openProviderModels(provider: string, search: string, hiddenModel?: string) {
    if (activeTab !== 'providers' || !canVisit) return;
    const current = providerModelLinks(setupInfo, board.workspacePath, board.models).get(provider);
    const shown = links.get(provider);
    if (!current || current.length !== shown?.length || !current.every((id, i) => id === shown[i])) return;
    if (hiddenModel !== undefined && (!publicModels || !current.includes(hiddenModel) ||
        !preferences.hiddenModels.includes(hiddenModel))) return;
    followVisit({ provider, tab: 'models', workspace: board.workspacePath, ids: current, search, hiddenModel, focus: true });
  }

  // Resolve once, in the tab commit. A later catalog refresh must never
  // move focus from a new control or resurrect a cancelled destination.
  useLayoutEffect(() => {
    const scroller = rootRef.current?.closest('.content-viewport');
    if (scroller instanceof HTMLElement) scroller.scrollTop = 0;
  }, [activeTab]);
  useLayoutEffect(() => {
    const from = sourcePanel.current;
    sourcePanel.current = null;
    if (!destination) {
      focusedVisit.current = undefined;
      if (visit) setVisit(undefined);
      return;
    }
    if (!visit || focusedVisit.current === visit) return;
    focusedVisit.current = visit;
    const root = rootRef.current;
    const active = document.activeElement;
    if (!root || !canVisit || !visit.focus || document.querySelector('[aria-modal="true"]') ||
        (active && active !== document.body && active !== from)) return;
    const attribute = visit.tab === 'models' ? 'data-model-provider' : 'data-provider-models';
    const button = Array.from(root.querySelectorAll<HTMLButtonElement>('button[' + attribute + ']'))
      .find((button) => button.getAttribute(attribute) === visit.provider);
    if (button && !button.disabled) {
      button.focus({ preventScroll: true });
      button.scrollIntoView?.({ block: 'center' });
    }
  }, [visit, destination, canVisit]);

  // Wait for the refreshed rows after cancellation. Only focus the same
  // provider or the general setup action, and never steal focus from a user.
  const restoredSetup = useRef<typeof setupReturn>(undefined);
  const returnAction = useMemo(() => setupInfo && setupReturn && !setupLoading && !setupError &&
    setupReturn.target.workspace === board.workspacePath ? resolveSetupDestination(setupInfo, setupReturn.target) : null,
  [setupReturn, setupInfo, setupLoading, setupError, board.workspacePath]);
  const returnSearch = returnAction && returnAction !== 'custom' && !setupReturn?.interrupted && canVisit
    ? setupReturn?.target.search : undefined;
  useEffect(() => {
    if (!setupReturn || setupLoading || activeTab !== 'providers' || restoredSetup.current === setupReturn) return;
    restoredSetup.current = setupReturn;
    if (document.activeElement && document.activeElement !== document.body) return;
    const root = rootRef.current;
    if (!root) return;
    const action = returnAction;
    const specific = action === 'custom'
      ? root.querySelector<HTMLButtonElement>('[data-setup-start="custom"]')
      : action && [...root.querySelectorAll<HTMLElement>('.settings-provider-row')]
        .find((row) => row.dataset.provider === action.id)?.querySelector('button');
    const fallback = root.querySelector<HTMLButtonElement>('[data-setup-start="browse"]:enabled') ??
      root.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
    (specific && !specific.disabled ? specific : fallback)?.focus();
  }, [activeTab, returnAction, setupLoading, setupReturn]);

  // A jump on the already-open page must reveal even a filtered-out row.
  const [shortcutVisit, resetShortcutsView] = useReducer((visit: number) => visit + 1, 0);
  useEffect(() => {
    if (reveal?.tab === 'shortcuts') resetShortcutsView();
  }, [reveal]);

  function selectTab(next: SettingsTabId) {
    if (publicModels?.pending) return;
    // A regular tab or arrow action keeps focus on the tab strip.
    setVisit(destination?.tab === 'models' && next === 'providers'
      ? { ...destination, tab: 'providers', focus: false } : undefined);
    if (next === 'shortcuts' && activeTab === next) resetShortcutsView();
    onSelectTab(next);
  }

  function handleTabKeyDown(event: ReactKeyboardEvent<HTMLButtonElement>, index: number) {
    let next = -1;
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      next = (index + 1) % SETTINGS_TABS.length;
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      next = (index - 1 + SETTINGS_TABS.length) % SETTINGS_TABS.length;
    } else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = SETTINGS_TABS.length - 1;
    if (next < 0) return;
    event.preventDefault();
    selectTab(SETTINGS_TABS[next]!.id);
    // The buttons are stable. Move focus before the next key event, even
    // when several navigation keys arrive in one animation frame.
    tabRefs.current[next]?.focus();
  }

  return (
    <div className={compact ? 'settings-view settings-layout is-compact' : 'settings-view settings-layout'} ref={rootRef}>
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
        {onPopOut && ['preferences', 'timeline', 'appearance'].includes(activeTab) && (
          <button type="button" className="settings-back-link" onClick={onPopOut}
            aria-label="Open display settings in a new window" title="Open display settings in a new window"
            disabled={inFlight || popOutBlocked}>
            <AppWindow size={14} aria-hidden="true" />
            Open in new window
          </button>
        )}
        <div
          className="settings-tabs"
          role="tablist"
          aria-label="Settings sections"
          aria-orientation={compact ? 'horizontal' : 'vertical'}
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
                disabled={!!publicModels?.pending}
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
        <header className="settings-heading" inert={!!publicModels?.pending}>
          <SettingsSearch activeTab={activeTab} onSelectTab={selectTab} reveal={reveal}
            showLanguageServers={!!languageServers} />
          <h2>Settings</h2>
          <p className="settings-subtitle">
            {current ? `TruongCode ${current}` : 'TruongCode desktop'}
          </p>
        </header>

        {publicModels?.pending && activeTab !== 'providers' && (
          <p className="settings-loading" role="status"><Spinner size={13} /> Adding model…</p>
        )}
        {switchingProfile && activeTab !== 'providers' && (
          <p className="settings-loading" role="status"><Spinner size={13} /> Switching saved account…</p>
        )}
        <div
          className="settings-tab-panel"
          inert={(switchingProfile || !!publicModels?.pending) && activeTab !== 'providers'}
          role="tabpanel"
          id={`settings-panel-${activeTab}`}
          aria-labelledby={`settings-tab-${activeTab}`}
          tabIndex={-1}
        >
          {activeTab === 'preferences' && (
            <PreferencesPanel
              phase={phase}
              board={board}
              locked={inFlight}
              preferences={preferences}
              sidebarShortcut={sidebarShortcut}
              externalEditor={externalEditor}
              onChangePreferences={onChangePreferences}
              autoResume={overview?.auto_resume ?? true}
              autoResumeReady={overview !== null}
              autoResumePending={autoResumePending}
              autoResumeError={
                autoResumeError ??
                (overview === null && overviewError !== null
                  ? `Could not load the saved auto-resume setting: ${overviewError}`
                  : null)
              }
              onSetAutoResume={onSetAutoResume}
              formatOnEdit={overview?.format_on_edit}
              formatterCount={overview?.formatter_count}
              formatPending={formatPending}
              onSetFormatOnEdit={onSetFormatOnEdit}
              openaiDecisions={openaiDecisionsCurrent === false ? undefined : overview?.openai_decisions}
              decisionsBlocked={overview?.decisions_blocked}
              decisionsPending={decisionsPending || overviewLoading}
              decisionsError={decisionsError}
              onSetOpenaiDecisions={onSetOpenaiDecisions}
              googleDecisions={googleDecisions}
              languageServers={languageServers}
              localFeatures={localFeatures && {
                ...localFeatures, overview, pending: localFeatures.pending || overviewLoading,
              }}
              sessionControl={overview?.session_control}
              sessionControlBlocked={overview?.session_control_blocked}
              sessionControlPending={sessionControlPending || overviewLoading}
              sessionControlError={sessionControlError}
              onSetSessionControl={onSetSessionControl}
              localArtifacts={overview?.local_artifacts}
              artifactsPending={artifactsPending || overviewLoading}
              artifactsError={artifactsError}
              keptDrafts={inFlight || switchingProfile || publicModels?.pending ? undefined : keptDrafts}
              onSetLocalArtifacts={onSetLocalArtifacts}
              websearchProvider={overview?.websearch_provider ?? 'auto'}
              websearchProviderReady={overview !== null}
              websearchProviderPending={websearchProviderPending}
              websearchProviderError={
                websearchProviderError ??
                (overview === null && overviewError !== null
                  ? `Could not load the saved web search provider: ${overviewError}`
                  : null)
              }
              tavilyKeySet={overview?.tavily_key_set ?? false}
              exaKeySet={overview?.exa_key_set ?? false}
              onSetWebsearchProvider={onSetWebsearchProvider}
              onOpenWorkspace={onOpenWorkspace}
              onOpenSetup={() => onOpenSetup()}
              canChangeSetup={canChangeSetup}
            />
          )}

          {activeTab === 'timeline' && (
            <TimelinePanel
              preferences={preferences}
              onChangePreferences={onChangePreferences}
            />
          )}

          {activeTab === 'appearance' && (
            <AppearancePanel
              pickerKeymap={pickerKeymap}
              previewOwner={JSON.stringify([preferences.activeTabId, board.workspacePath,
                board.activeSessionId, board.activeSession?.created_at])}
              preferences={preferences}
              onChangePreferences={onChangePreferences}
            />
          )}

          {activeTab === 'notifications' && (
            <NotificationsPanel
              preferences={preferences}
              onChangePreferences={onChangePreferences}
              permission={notificationsPermission}
              onRequestPermission={onRequestNotificationPermission}
            />
          )}

          {activeTab === 'shortcuts' && (
            <ShortcutsPanel
              key={shortcutVisit}
              preferences={preferences}
              onChangePreferences={onSaveShortcuts}
            />
          )}

          {activeTab === 'providers' && setupReturn?.interrupted && (
            <p className="muted" role="status">Setup closed. Choose a provider again when the workspace is idle.</p>
          )}
          {activeTab === 'providers' && (
            <ProvidersPanel
              key={board.workspacePath}
              profiles={profiles}
              publicModels={publicModels}
              modelLinks={links}
              onViewModels={openProviderModels}
              initialSearch={destination?.search ?? returnSearch}
              phase={phase}
              info={setupInfo}
              loading={setupLoading}
              error={setupError}
              onRetry={onRefreshSetup}
              onOpenSetup={onOpenSetup}
              canChangeSetup={canChangeSetup}
            />
          )}

          {activeTab === 'models' && (
            <ModelsPanel
              key={board.workspacePath}
              providerOrigin={destination && {
                id: destination.provider,
                hiddenModel: destination.hiddenModel,
                disabled: !canVisit,
                onBack: () => {
                  if (!canVisit) return;
                  followVisit({ ...destination, tab: 'providers', focus: true });
                },
              }}
              models={board.models}
              preferences={preferences}
              onToggleModel={onToggleModelVisibility}
              onShowAllModels={onShowAllModels}
              importSettings={openCode && <OpenCodeSettings key={board.workspacePath} controls={openCode} />}
              onSetProviderVisibility={onSetProviderVisibility}
              summaries={compaction && (
                <CompactionCard key={board.workspacePath} controls={compaction} models={board.models} />
              )}
              summaryPending={compaction?.pending}
              projectOverrides={phase === 'ready' && !overviewLoading && overviewError === null &&
                overviewWorkspace === board.workspacePath
                ? projectModelOverrides(overview?.project_model_overrides, board.workspacePath) : null}
              titleModel={overview?.title_model ?? null}
              titleModelReady={overview !== null}
              titleModelPending={titleModelPending}
              titleModelError={
                titleModelError ??
                (overview === null && overviewError !== null
                  ? `Could not load the saved title-generation setting: ${overviewError}`
                  : null)
              }
              subagentModel={overview?.subagent_model ?? null}
              subagentModelReady={overview !== null}
              subagentModelPending={subagentModelPending}
              subagentModelError={
                subagentModelError ??
                (overview === null && overviewError !== null
                  ? `Could not load the saved Explore subagent setting: ${overviewError}`
                  : null)
              }
              generalModel={overview?.general_model ?? null}
              generalModelReady={overview !== null}
              generalModelPending={generalModelPending}
              generalModelError={
                generalModelError ??
                (overview === null && overviewError !== null
                  ? `Could not load the saved General subagent setting: ${overviewError}`
                  : null)
              }
              modelBusy={board.busy}
              locked={inFlight}
              onSetTitleModel={onSetTitleModel}
              onSetSubagentModel={onSetSubagentModel}
              onSetGeneralModel={onSetGeneralModel}
              customAgents={overview?.custom_agents ?? []}
              customAgentNotices={overview?.custom_agent_notices ?? []}
              onManageAgents={() => selectTab('agents')}
            />
          )}

          {activeTab === 'commands' && (
            <CommandsPanel
              phase={phase}
              locked={inFlight}
              overview={overview}
              models={board.models}
              loading={overviewLoading}
              error={overviewError}
              onRetry={onRefreshOverview}
              onSave={onSaveCustomCommand}
              onDelete={onDeleteCustomCommand}
            />
          )}

          {activeTab === 'agents' && (
            <AgentsPanel
              defaultAgent={defaultAgent}
              phase={phase}
              locked={inFlight}
              overview={overview}
              loading={overviewLoading}
              error={overviewError}
              models={board.models}
              onRetry={onRefreshOverview}
              onSave={onSaveCustomAgent}
              onDelete={onDeleteCustomAgent}
            />
          )}

          {activeTab === 'skills' && (
            <SkillsPanel
              key={board.workspacePath}
              phase={phase}
              locked={inFlight}
              compatibility={compatibleSkills}
              overview={compatibleSkills?.current === false ? null : overview}
              loading={overviewLoading}
              error={overviewError}
              onRetry={onRefreshOverview}
              onSave={onSaveCustomSkill}
              onDelete={onDeleteCustomSkill}
            />
          )}

          {activeTab === 'projects' && (
            <ProjectsPanel
              overview={homeOverview}
              loading={homeProjectsLoading}
              error={homeProjectsError}
              currentWorkspacePath={board.workspacePath}
              adding={addingProject}
              addError={projectError}
              disabled={
                homeProjectsLoading ||
                board.busy ||
                inFlight ||
                phase !== 'ready'
              }
              onOpenProject={onOpenProject}
              onProjectMenu={onProjectMenu}
              projectNames={projectNames}
              onAddProject={onAddProject}
              onRetry={onRefreshProjects}
            />
          )}

          {activeTab === 'about' && (
            <AboutPanel
              appVersion={appVersion}
              update={update}
              busy={board.busy || !!board.runningSessionIds?.length || !!board.runningSessionId}
              locked={inFlight}
              onCheckUpdates={onCheckUpdates}
              onInspectDiagnostics={onInspectDiagnostics}
              onRequestInstall={onRequestInstall}
              onCancelInstall={onCancelInstall}
              onConfirmInstall={onConfirmInstall}
            />
          )}

          {activeTab === 'worktrees' && (
            <WorktreesPanel
              key={board.workspacePath}
              worktrees={worktrees}
              checkoutPreference={checkoutPreference}
              loading={worktreesLoading}
              error={worktreesError}
              busy={worktreeBusy}
              createError={worktreeCreateError}
              actionError={worktreeActionError}
              confirmPath={worktreeConfirmPath}
              switchLocked={worktreeSwitchLocked}
              mutateLocked={worktreeMutateLocked}
              startup={worktreeSettings}
              startupLoading={worktreeSettingsLoading}
              startupError={worktreeSettingsError}
              startupSaving={worktreeSettingsSaving}
              startupSaveError={worktreeSettingsSaveError}
              startupReport={
                worktreeStartupReport !== null &&
                worktrees !== null &&
                (worktreeStartupReport.repoRoot === '' ||
                  worktreeStartupReport.repoRoot === worktrees.repo_root)
                  ? worktreeStartupReport
                  : null
              }
              onRefresh={onRefreshWorktrees}
              onOpen={onOpenWorktree}
              onCreate={onCreateWorktree}
              onRequestRemove={onRequestRemoveWorktree}
              onCancelRemove={onCancelRemoveWorktree}
              onConfirmRemove={onConfirmRemoveWorktree}
              onSaveStartup={onSaveWorktreeStartup}
              onDismissStartupReport={onDismissWorktreeStartupReport}
            />
          )}

          {activeTab === 'server' && (
            <ServerPanel
              phase={phase}
              status={remoteStatus}
              loading={remoteLoading}
              error={remoteError}
              busy={remoteBusy}
              onRefresh={onRefreshRemote}
              onStart={onStartRemote}
              onScreen={onRemoteScreen}
              onStop={onStopRemote}
              onRegeneratePin={onRegenerateRemotePin}
              onTailscaleEnable={onRemoteTailscaleEnable}
              onTailscaleDisable={onRemoteTailscaleDisable}
            />
          )}

          {activeTab === 'permissions' && (
            <PermissionsPanel
              key={projectApprovals?.owner}
              permissionLocked={permissionLocked}
              requirePermissionRevision={requirePermissionRevision}
              phase={phase}
              busy={board.busy}
              locked={inFlight}
              overview={overview}
              loading={overviewLoading}
              error={overviewError}
              projectApprovals={projectApprovals}
              pendingAction={permissionPending}
              actionError={permissionError}
              onRetry={onRefreshOverview}
              onSetPermission={onSetPermission}
              onAddPermissionRule={onAddPermissionRule}
              onRemovePermissionRule={onRemovePermissionRule}
            />
          )}

          {activeTab === 'mcp' && (
            <McpPanel
              key={JSON.stringify([preferences.activeTabId, board.workspacePath,
                board.activeSessionId, board.activeSession?.created_at])}
              workspacePath={board.workspacePath}
              sessionId={board.activeSessionId}
              phase={phase}
              busy={board.busy}
              locked={inFlight}
              overview={overview}
              loading={overviewLoading}
              error={overviewError}
              onRetry={onRefreshOverview}
              onUpsertServer={onUpsertMcpServer}
              onDeleteServer={onDeleteMcpServer}
              onSetServerEnabled={onSetMcpServerEnabled}
              onSetServerSkills={onSetMcpServerSkills}
              onApplyImport={onApplyOpencodeMcpImport}
              onStartMcpOAuth={onStartMcpOAuth}
              onSignOutMcp={onSignOutMcp}
              onRetryMcpAuth={onRetryMcpAuth}
            />
          )}

          {activeTab === 'secrets' && <SecretsPanel phase={phase} locked={inFlight} />}
        </div>

        {inFlight && activeTab !== 'about' && (
          <p className="muted settings-footnote" role="status">
            <Spinner size={12} /> An update is installing — settings changes are locked until the
            app relaunches.
          </p>
        )}
      </div>
    </div>
  );
}
